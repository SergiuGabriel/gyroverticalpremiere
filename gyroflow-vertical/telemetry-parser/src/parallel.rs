// SPDX-License-Identifier: MIT OR Apache-2.0
// afterwedd

//! Reading a file's metadata from several threads. The metadata of a camera's video is a few kilobytes per frame between
//! the picture's megabytes: one thread that walks the file waits for the drive at every frame, and parses in between.
//! A parser that can (Sony's, `sony::mxf::parse_parallel` and `sony::Sony::parse_mp4_parallel`) reads the parts of the file
//! it needs with a [`ReadAt`], when the caller gives one with [`with_reader`]. What comes out is the same.

use std::cell::RefCell;
use std::io::{ Error, ErrorKind, Read, Result, Seek, SeekFrom };
use std::sync::Arc;

/// Reads at an offset, from any thread, without a position of its own
pub trait ReadAt: Send + Sync {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize>;

    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => { buf = &mut buf[n..]; offset += n as u64; }
                Err(e) if e.kind() == ErrorKind::Interrupted => { }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
#[cfg(unix)]
impl ReadAt for std::fs::File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> { std::os::unix::fs::FileExt::read_at(self, buf, offset) }
}
#[cfg(windows)]
impl ReadAt for std::fs::File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> { std::os::windows::fs::FileExt::seek_read(self, buf, offset) }
}

thread_local! {
    static READER: RefCell<Option<Arc<dyn ReadAt>>> = const { RefCell::new(None) };
}

/// Runs `f`, in which the parsers may read the file being parsed with `reader`: it has to be of the same file
pub fn with_reader<R>(reader: Option<Arc<dyn ReadAt>>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<dyn ReadAt>>);
    impl Drop for Restore {
        fn drop(&mut self) { READER.with(|r| *r.borrow_mut() = self.0.take()); }
    }
    let _restore = Restore(READER.with(|r| r.replace(reader)));
    f()
}
/// The reader of the `with_reader` this runs in
pub fn reader() -> Option<Arc<dyn ReadAt>> { READER.with(|r| r.borrow().clone()) }

thread_local! {
    static LIMIT: std::cell::Cell<Option<(usize, fn())>> = const { std::cell::Cell::new(None) };
}
/// Runs `f`, in which the parsers use `threads` threads at most, each of them after a call of `start`
pub fn with_threads<R>(threads: usize, start: fn(), f: impl FnOnce() -> R) -> R {
    struct Restore(Option<(usize, fn())>);
    impl Drop for Restore { fn drop(&mut self) { LIMIT.with(|x| x.set(self.0)); } }
    let _restore = Restore(LIMIT.with(|x| x.replace(Some((threads, start)))));
    f()
}

/// How many threads read and parse at once: more than the cores there are for the parsing alone, as they wait for the
/// drive most of the time, which serves several reads at once
pub(crate) fn threads() -> usize {
    if let Some((n, _)) = LIMIT.with(|x| x.get()) { return n.clamp(1, 16); }
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16)
}

/// Runs `work` for the numbers `0..count` on several threads, and returns what it gave for each, in order. `None` as soon
/// as one of them gives `None`
pub(crate) fn run<T: Send>(count: usize, work: impl Fn(usize) -> Option<T> + Sync) -> Option<Vec<T>> {
    use std::sync::atomic::{ AtomicBool, AtomicUsize, Ordering };
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let start = LIMIT.with(|x| x.get()).map(|x| x.1);
    let (next, failed) = (&next, &failed);
    let work = &work;
    let results: Vec<Vec<(usize, T)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads().min(count)).map(|_| s.spawn(move || {
            if let Some(start) = start { start(); }
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= count || failed.load(Ordering::Relaxed) { return out; }
                match work(i) {
                    Some(x) => out.push((i, x)),
                    None => failed.store(true, Ordering::Relaxed),
                }
            }
        })).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| { failed.store(true, Ordering::Relaxed); Vec::new() })).collect()
    });
    if failed.load(Ordering::Relaxed) { return None; }
    let mut all: Vec<(usize, T)> = results.into_iter().flatten().collect();
    all.sort_unstable_by_key(|x| x.0);
    (all.len() == count).then(|| all.into_iter().map(|x| x.1).collect())
}

/// A stream over a [`ReadAt`], with a position of its own
pub(crate) struct Cursor { reader: Arc<dyn ReadAt>, position: u64, size: u64 }
impl Cursor {
    pub fn new(reader: Arc<dyn ReadAt>, position: u64, size: u64) -> Self { Self { reader, position, size } }
}
impl Read for Cursor {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = self.reader.read_at(buf, self.position)?;
        self.position += n as u64;
        Ok(n)
    }
}
impl Seek for Cursor {
    fn seek(&mut self, to: SeekFrom) -> Result<u64> {
        let position = match to {
            SeekFrom::Start(x) => Some(x),
            SeekFrom::End(x) => self.size.checked_add_signed(x),
            SeekFrom::Current(x) => self.position.checked_add_signed(x),
        };
        self.position = position.ok_or_else(|| Error::new(ErrorKind::InvalidInput, "a seek before the start"))?;
        Ok(self.position)
    }
}
