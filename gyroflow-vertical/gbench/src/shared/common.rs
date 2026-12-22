use std::io::{ Read, Seek, SeekFrom };
use std::sync::{ Arc, atomic::{ AtomicU64, Ordering::Relaxed } };

/// The clip's frames (content packages) repeated `n` times: a long recording without needing the disk space
pub struct Repeat { pub data: Vec<u8>, pub body: usize, pub footer: usize, pub n: u64, pub read_bytes: AtomicU64, pub reads: AtomicU64 }
impl Repeat {
    pub fn open(path: &str, n: u64) -> (Arc<Self>, usize) {
        let data = std::fs::read(path).unwrap();
        let (body, footer, frames) = klvs(&data);
        if body == 0 { let l = data.len(); return (Arc::new(Self { data, body: 0, footer: l, n: 1, read_bytes: Default::default(), reads: Default::default() }), 0); }
        (Arc::new(Self { data, body, footer, n, read_bytes: Default::default(), reads: Default::default() }), frames)
    }
    pub fn len(&self) -> u64 { self.body as u64 + (self.footer - self.body) as u64 * self.n + (self.data.len() - self.footer) as u64 }
    pub fn at(&self, buf: &mut [u8], pos: u64) -> usize {
        let (body, blen) = (self.body as u64, (self.footer - self.body) as u64);
        let end_body = body + blen * self.n;
        let src: &[u8] = if pos < body { &self.data[pos as usize..self.body] }
            else if pos < end_body { let o = (pos - body) % blen; &self.data[(body + o) as usize..self.footer] }
            else if pos < self.len() { &self.data[self.footer + (pos - end_body) as usize..] }
            else { &[] };
        let n = src.len().min(buf.len());
        buf[..n].copy_from_slice(&src[..n]);
        self.read_bytes.fetch_add(n as u64, Relaxed);
        self.reads.fetch_add(1, Relaxed);
        n
    }
}
pub struct RepeatStream { pub r: Arc<Repeat>, pub pos: u64 }
impl Read for RepeatStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> { let n = self.r.at(buf, self.pos); self.pos += n as u64; Ok(n) }
}
impl Seek for RepeatStream {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.pos = match p { SeekFrom::Start(x) => x, SeekFrom::End(x) => (self.r.len() as i64 + x) as u64, SeekFrom::Current(x) => (self.pos as i64 + x) as u64 };
        Ok(self.pos)
    }
}
#[cfg(feature = "new")]
impl gyroflow_core::telemetry_parser::parallel::ReadAt for Repeat {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<usize> { Ok(self.at(buf, offset)) }
}
fn klvs(data: &[u8]) -> (usize, usize, usize) {
    // first content package, footer partition, number of frames
    let (mut pos, mut body, mut footer, mut frames) = (0usize, 0usize, 0usize, 0usize);
    if data.len() < 32 || data[..4] != [6, 0x0e, 0x2b, 0x34] { return (0, 0, 0); }
    while pos + 25 < data.len() {
        let k = &data[pos..pos + 16];
        let b = data[pos + 16];
        let (l, h) = if b & 0x80 != 0 { let nb = (b & 0x7f) as usize; (data[pos + 17..pos + 17 + nb].iter().fold(0usize, |a, x| a << 8 | *x as usize), 17 + nb) } else { (b as usize, 17) };
        if k[..13] == [0x06, 0x0e, 0x2b, 0x34, 0x02, 0x05, 0x01, 0x01, 0x0d, 0x01, 0x03, 0x01, 0x04] { if body == 0 { body = pos; } frames += 1; }
        if k[..13] == [0x06, 0x0e, 0x2b, 0x34, 0x02, 0x05, 0x01, 0x01, 0x0d, 0x01, 0x02, 0x01, 0x01] && k[13] == 4 { footer = pos; }
        pos += h + l;
    }
    (body, footer, frames)
}
/// Runs `f` with the clip read from several threads, where the parser can (SERIAL=1: not)
pub fn with_reader<R>(_r: &Arc<Repeat>, f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "new")]
    if std::env::var("SERIAL").is_err() { return gyroflow_core::telemetry_parser::parallel::with_reader(Some(_r.clone() as _), f); }
    f()
}
pub fn peak_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with("VmHWM")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).unwrap_or(0) / 1024
}

// ---- live and peak memory, and a log with both and the time
pub struct Counting;
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
fn add(n: u64) { let v = LIVE.fetch_add(n, Relaxed) + n; PEAK.fetch_max(v, Relaxed); }
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 { add(l.size() as u64); unsafe { std::alloc::System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) { LIVE.fetch_sub(l.size() as u64, Relaxed); unsafe { std::alloc::System.dealloc(p, l) } }
    unsafe fn alloc_zeroed(&self, l: std::alloc::Layout) -> *mut u8 { add(l.size() as u64); unsafe { std::alloc::System.alloc_zeroed(l) } }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 { LIVE.fetch_sub(l.size() as u64, Relaxed); add(n as u64); unsafe { std::alloc::System.realloc(p, l, n) } }
}
pub fn live_mb() -> u64 { LIVE.load(Relaxed) >> 20 }
struct Log(std::time::Instant);
impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata) -> bool { true }
    fn log(&self, r: &log::Record) {
        if !r.target().starts_with("gyroflow") && !r.target().starts_with("telemetry") { return; }
        let m = r.args().to_string(); let m: String = m.chars().take(150).collect();
        println!("  [{:7.1} ms, {:5} MB, peak {:5} MB] {}", self.0.elapsed().as_secs_f64() * 1000.0, live_mb(), PEAK.load(Relaxed) >> 20, m.replace('\n', " "));
    }
    fn flush(&self) {}
}
pub fn start_log() { log::set_boxed_logger(Box::new(Log(std::time::Instant::now()))).unwrap(); log::set_max_level(log::LevelFilter::Debug); }
