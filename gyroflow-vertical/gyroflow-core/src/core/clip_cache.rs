// SPDX-License-Identifier: GPL-3.0-or-later
// afterwedd

//! What takes long the first time a clip is used, kept on the disk: its motion data as read from the video, the orientations
//! integrated from it, and the stabilization computed with the clip's settings. In an editor the first frame of a clip waits
//! for all of them, and playback stops there; read back, they take a few milliseconds, also after the editor is restarted.
//!
//! What's read back is what was computed, bit for bit. Each file is kept under everything it was made from, as text: the
//! video (its path, size and time of modification), the settings, and the build that made it, so a video changed or replaced,
//! another setting or another version of the program is another file, and an old one is never taken for it. A file that isn't
//! whole (its length, its checksum) is like one that isn't there: the clip is computed as it always was.
//!
//! Only used once `enable` is called. The files used last are kept, up to a size.

use std::collections::{ BTreeMap, HashMap };
use std::io::{ Read, Write };
use std::path::{ Path, PathBuf };
use std::sync::{ Arc, mpsc };
use std::sync::atomic::{ AtomicU64, Ordering::Relaxed };
use parking_lot::RwLock;
use rayon::prelude::*;

use crate::gyro_source::{ BreathingFrame, CameraStabData, FileMetadata, IMUTransforms, LensParams, LensVariation, MeshCorrections, MeshFrame, MeshTable, Quat64, TimeIMU, TimeMap, TimeQuat, TimeVec, splines };
use crate::stabilization_params::ReadoutDirection;

const MAGIC: &[u8; 8] = b"GFCLIP02";
/// As many readings as one thread copies at a time
const PIECE: usize = 32 * 1024;

struct Store {
    dir: PathBuf,
    build: String,
    limit: u64,
    used: AtomicU64,
    writer: mpsc::SyncSender<Box<dyn FnOnce(&Store) + Send>>,
}
static NO_ROOM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the last clip couldn't be kept, as the disk is almost full
pub fn no_room() -> bool { NO_ROOM.load(Relaxed) }
static STORE: RwLock<Option<Arc<Store>>> = RwLock::new(None);

/// Keeps what's computed in `dir` from now on, up to `limit` bytes of it. `build` is the program's build: what another one
/// computed isn't used
pub fn enable(dir: PathBuf, build: &str, limit: u64) {
    if std::fs::create_dir_all(&dir).is_err() { return; }
    // Written one at a time in the background, a few waiting at most: they hold the motion data in memory
    let (writer, jobs) = mpsc::sync_channel::<Box<dyn FnOnce(&Store) + Send>>(64);
    let store = Arc::new(Store { dir, build: format!("{build} {}", std::env::consts::ARCH), limit, used: AtomicU64::new(0), writer });
    let of_thread = Arc::downgrade(&store);
    let started = std::thread::Builder::new().name("gyroflow-clip-cache".into()).spawn(move || {
        if let Some(store) = of_thread.upgrade() { store.tidy(); }
        while let Ok(job) = jobs.recv() {
            let Some(store) = of_thread.upgrade() else { return };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&store))).is_err() { log::error!("Failed to keep a clip on the disk"); }
        }
    });
    if started.is_ok() { *STORE.write() = Some(store); }
}
pub fn disable() { *STORE.write() = None; }
pub fn is_enabled() -> bool { STORE.read().is_some() }
/// Waits until everything there is to write is written (for the tests)
pub fn flush() {
    let Some(store) = STORE.read().clone() else { return };
    let (tx, rx) = mpsc::channel();
    if store.writer.send(Box::new(move |_| { let _ = tx.send(()); })).is_ok() { let _ = rx.recv(); }
}

/// The video at `url` of `filesize` bytes, as it is on the disk now: `None` when it isn't a file, or not one of that size
pub fn video_id(url: &str, filesize: u64) -> Option<String> {
    if !is_enabled() { return None; }
    let path = crate::filesystem::url_to_path(url);
    let md = std::fs::metadata(&path).ok()?;
    let modified = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    (md.is_file() && md.len() == filesize && filesize > 0).then(|| format!("{path}|{filesize}|{modified}"))
}

impl Store {
    fn path(&self, key: &str) -> PathBuf {
        let mut h: u128 = 0x6c62272e07bb014262b821756295c58d; // FNV-1a
        for b in self.build.bytes().chain([0]).chain(key.bytes()) { h = (h ^ b as u128).wrapping_mul(0x1000000000000000000013b); }
        self.dir.join(format!("{h:032x}.clip"))
    }
    fn read(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let mut file = std::fs::File::open(&path).ok()?;
        let md = file.metadata().ok()?;
        let mut bytes = Vec::with_capacity(md.len() as usize + 1);
        file.read_to_end(&mut bytes).ok()?;
        let mut r = Reader { b: &bytes, at: 0 };
        let header = (|| {
            if r.take(8)? != MAGIC { return None; }
            let (crc, key_len, len) = (u32::get(&mut r)?, u32::get(&mut r)? as usize, u64::get(&mut r)? as usize);
            (r.take(key_len)? == format!("{}\0{key}", self.build).as_bytes()).then_some(())?;
            Some((crc, r.at, len))
        })();
        let whole = header.filter(|(crc, at, len)| bytes.len() - at == *len && checksum(&bytes[*at..]) == *crc);
        let Some((_, at, _)) = whole else {
            log::warn!("{} isn't whole, it's not used", path.display());
            let _ = std::fs::remove_file(&path);
            return None;
        };
        // Used now: the last ones to go when there are too many
        if md.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t.as_secs() > 600) { let _ = file.set_modified(std::time::SystemTime::now()).or_else(|_| std::fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(std::time::SystemTime::now()))); }
        bytes.drain(..at);
        Some(bytes)
    }
    fn write(&self, key: &str, payload: &[u8]) {
        let key_bytes = format!("{}\0{key}", self.build).into_bytes();
        if payload.len() as u64 > self.limit / 2 { return; }
        if !self.has_room(payload.len() as u64) { log::warn!("No room on the disk to keep the clip"); NO_ROOM.store(true, Relaxed); return; }
        NO_ROOM.store(false, Relaxed);
        let path = self.path(key);
        // Put in its place whole: another program using the same folder never sees a part of it
        let temporary = path.with_extension(format!("{}.part", std::process::id()));
        let written = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&temporary)?;
            let mut header = MAGIC.to_vec();
            checksum(payload).put(&mut header);
            (key_bytes.len() as u32).put(&mut header);
            (payload.len() as u64).put(&mut header);
            header.extend_from_slice(&key_bytes);
            file.write_all(&header)?;
            file.write_all(payload)?;
            drop(file);
            std::fs::rename(&temporary, &path)
        })();
        if let Err(e) = written {
            log::warn!("Failed to write {}: {e:?}", path.display());
            let _ = std::fs::remove_file(&temporary);
            return;
        }
        if self.used.fetch_add(payload.len() as u64, Relaxed) + payload.len() as u64 > self.limit { self.tidy(); }
    }
    /// The disk isn't filled: at least 3 GB of it stay free
    fn has_room(&self, _bytes: u64) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            if let Ok(dir) = std::ffi::CString::new(self.dir.as_os_str().as_bytes()) {
                let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
                if unsafe { libc::statvfs(dir.as_ptr(), &mut s) } == 0 {
                    return s.f_bavail as u64 * s.f_frsize as u64 > (3 << 30) + _bytes;
                }
            }
        }
        true
    }
    /// Removes the files used the longest ago until there's a tenth less than the limit, and what a crash left unfinished
    fn tidy(&self) {
        let mut files = Vec::new();
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let (path, Ok(md)) = (f.path(), f.metadata()) else { continue };
            let modified = md.modified().unwrap_or(std::time::UNIX_EPOCH);
            match path.extension().and_then(|x| x.to_str()) {
                Some("clip") => files.push((modified, md.len(), path)),
                Some("part") if modified.elapsed().is_ok_and(|t| t.as_secs() > 3600) => { let _ = std::fs::remove_file(&path); }
                _ => { }
            }
        }
        let mut used: u64 = files.iter().map(|x| x.1).sum();
        if used > self.limit {
            files.sort();
            for (_, len, path) in files {
                if used <= self.limit / 10 * 9 { break; }
                if std::fs::remove_file(&path).is_ok() { used -= len; }
            }
        }
        self.used.store(used, Relaxed);
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    // In pieces, on several threads when it's long
    const CHUNK: usize = 4 << 20;
    if bytes.len() <= CHUNK { return crc32fast::hash(bytes); }
    let parts: Vec<u8> = bytes.par_chunks(CHUNK).map(crc32fast::hash).collect::<Vec<_>>().into_iter().flat_map(u32::to_le_bytes).collect();
    crc32fast::hash(&parts)
}

fn read<T>(key: &str, get: impl FnOnce(&mut Reader) -> Option<T>) -> Option<T> {
    let store = STORE.read().clone()?;
    let bytes = store.read(key)?;
    let mut r = Reader { b: &bytes, at: 0 };
    get(&mut r).filter(|_| r.at == bytes.len())
}
/// `put` writes it in the background. When there's too much waiting already it isn't kept this time
fn write(key: String, put: impl FnOnce(&mut Vec<u8>) -> Option<()> + Send + 'static) {
    let Some(store) = STORE.read().clone() else { return };
    let _ = store.writer.try_send(Box::new(move |store: &Store| {
        let mut out = Vec::new();
        if put(&mut out).is_some() { store.write(&key, &out); }
    }));
}

// ---------------------------------------------------------------------------------------------------------------------
// What's kept

/// The video's size, frame rate and length (`util::get_video_metadata`)
pub fn video_metadata(id: &str) -> Option<telemetry_parser::util::VideoMetadata> {
    read(&format!("video|{id}"), |r| Some(telemetry_parser::util::VideoMetadata { width: usize::get(r)?, height: usize::get(r)?, fps: f64::get(r)?, duration_s: f64::get(r)?, rotation: i32::get(r)? }))
}
pub fn keep_video_metadata(id: &str, md: &telemetry_parser::util::VideoMetadata) {
    let telemetry_parser::util::VideoMetadata { width, height, fps, duration_s, rotation } = md.clone();
    write(format!("video|{id}"), move |o| { width.put(o); height.put(o); fps.put(o); duration_s.put(o); rotation.put(o); Some(()) });
}

/// The times of the video's frames (`StabilizationManager::video_timing_of`)
pub fn frame_times(id: &str) -> Option<(Option<Arc<crate::frame_times::FrameTimes>>, Option<f64>)> {
    read(&format!("times|{id}"), |r| Some((Option::<Cbor<_>>::get(r)?.map(|x| Arc::new(x.0)), Option::get(r)?)))
}
pub fn keep_frame_times(id: &str, times: &Option<Arc<crate::frame_times::FrameTimes>>, rate: Option<f64>) {
    let times = times.as_ref().map(|x| Cbor(x.as_ref().clone()));
    write(format!("times|{id}"), move |o| { times.put(o); rate.put(o); Some(()) });
}

/// The motion data and everything else read of the video's metadata, `key` saying the video and what it was read for
pub fn metadata(key: &str) -> Option<FileMetadata> { read(&format!("metadata|{key}"), FileMetadata::get) }
pub fn keep_metadata(key: &str, md: &Arc<FileMetadata>) {
    // Cut from recordings: rare, and quick to read
    if md.trim_segments.is_some() || !md.legacy_mesh_correction.is_empty() { return; }
    let md = md.clone();
    write(format!("metadata|{key}"), move |o| { md.put(o); Some(()) });
}

fn integration_key(key: &str, transforms: &IMUTransforms, method: usize, duration_ms: f64) -> Option<String> {
    let mut t = Vec::new();
    ciborium::into_writer(transforms, &mut t).ok()?;
    Some(format!("orientations|{key}|{method}|{:x}|{}", duration_ms.to_bits(), t.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}
/// The orientations integrated from the motion data of `key` (`GyroSource::apply_transforms`)
pub fn orientations(key: &str, transforms: &IMUTransforms, method: usize, duration_ms: f64) -> Option<TimeQuat> {
    read(&integration_key(key, transforms, method, duration_ms)?, <TimeQuat as Bin>::get)
}
pub fn keep_orientations(key: &str, transforms: &IMUTransforms, method: usize, duration_ms: f64, quats: &Arc<TimeQuat>) {
    let Some(key) = integration_key(key, transforms, method, duration_ms) else { return };
    let quats = quats.clone();
    write(key, move |o| { quats.put(o); Some(()) });
}

/// The smoothing and the zoom computed for a clip (`StabilizationManager::adopt_kept`)
pub struct Computed {
    pub smoothed_quaternions: Arc<TimeQuat>,
    pub max_angles: (f64, f64, f64),
    pub smoothing_status: serde_json::Value,
    pub fovs: Vec<f64>,
    pub minimal_fovs: Vec<f64>,
    pub min_fov: f64,
    pub debug_points: BTreeMap<i64, Vec<(f64, f64)>>,
    pub size: (usize, usize),
    pub output_size: (usize, usize),
    pub frame_count: usize,
}
/// `of` are the orientations it was computed from, whose times the smoothed ones have
pub fn computed(key: &str, of: &TimeQuat) -> Option<Computed> {
    read(&format!("stabilization|{key}"), |r| {
        let same_times = bool::get(r)?;
        let smoothed = if same_times { TimeMap::from_sorted(of.times().to_vec(), get_quats(r, of.len())?)? } else { <TimeQuat as Bin>::get(r)? };
        Some(Computed {
            smoothed_quaternions: Arc::new(smoothed), max_angles: Bin::get(r)?, smoothing_status: Cbor::get(r)?.0, fovs: Bin::get(r)?, minimal_fovs: Bin::get(r)?,
            min_fov: Bin::get(r)?, debug_points: Bin::get(r)?, size: Bin::get(r)?, output_size: Bin::get(r)?, frame_count: Bin::get(r)?
        })
    })
}
pub fn keep_computed(key: &str, of: &Arc<TimeQuat>, c: Computed) {
    let of = of.clone();
    write(format!("stabilization|{key}"), move |o| {
        let same_times = c.smoothed_quaternions.times() == of.times();
        same_times.put(o);
        if same_times { put_quats(c.smoothed_quaternions.as_slice(), o); } else { c.smoothed_quaternions.put(o); }
        c.max_angles.put(o); Cbor(c.smoothing_status).put(o); c.fovs.put(o); c.minimal_fovs.put(o);
        c.min_fov.put(o); c.debug_points.put(o); c.size.put(o); c.output_size.put(o); c.frame_count.put(o);
        Some(())
    });
}

// ---------------------------------------------------------------------------------------------------------------------
// How it's written: the values one after another, their bits as they are

pub struct Reader<'a> { b: &'a [u8], at: usize }
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    /// A number of things of `size` bytes each at least: no more than there are bytes for
    fn count(&mut self, size: usize) -> Option<usize> {
        let n = usize::get(self)?;
        (n.checked_mul(size)? <= self.b.len() - self.at).then_some(n)
    }
}

trait Bin: Sized {
    fn put(&self, o: &mut Vec<u8>);
    fn get(r: &mut Reader) -> Option<Self>;
}
macro_rules! numbers { ($($t:ty),*) => { $(impl Bin for $t {
    fn put(&self, o: &mut Vec<u8>) { o.extend_from_slice(&self.to_le_bytes()); }
    fn get(r: &mut Reader) -> Option<Self> { Some(Self::from_le_bytes(r.take(std::mem::size_of::<Self>())?.try_into().ok()?)) }
})* } }
numbers!(u8, u16, u32, u64, i32, i64, f32, f64);
impl Bin for usize {
    fn put(&self, o: &mut Vec<u8>) { (*self as u64).put(o); }
    fn get(r: &mut Reader) -> Option<Self> { u64::get(r)?.try_into().ok() }
}
impl Bin for bool {
    fn put(&self, o: &mut Vec<u8>) { o.push(*self as u8); }
    fn get(r: &mut Reader) -> Option<Self> { match u8::get(r)? { 0 => Some(false), 1 => Some(true), _ => None } }
}
impl Bin for String {
    fn put(&self, o: &mut Vec<u8>) { self.len().put(o); o.extend_from_slice(self.as_bytes()); }
    fn get(r: &mut Reader) -> Option<Self> { let n = r.count(1)?; String::from_utf8(r.take(n)?.to_vec()).ok() }
}
impl<T: Bin> Bin for Option<T> {
    fn put(&self, o: &mut Vec<u8>) { self.is_some().put(o); if let Some(x) = self { x.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> { Some(if bool::get(r)? { Some(T::get(r)?) } else { None }) }
}
impl<T: Bin> Bin for Vec<T> {
    fn put(&self, o: &mut Vec<u8>) { self.len().put(o); for x in self { x.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> { let n = r.count(1)?; (0..n).map(|_| T::get(r)).collect() }
}
impl<T: Bin> Bin for BTreeMap<i64, T> {
    fn put(&self, o: &mut Vec<u8>) { self.len().put(o); for (k, x) in self { k.put(o); x.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> { let n = r.count(8)?; (0..n).map(|_| Some((i64::get(r)?, T::get(r)?))).collect() }
}
macro_rules! tuples { ($($n:ident)*) => { impl<$($n: Bin),*> Bin for ($($n,)*) {
    #[allow(non_snake_case)]
    fn put(&self, o: &mut Vec<u8>) { let ($($n,)*) = self; $($n.put(o);)* }
    fn get(r: &mut Reader) -> Option<Self> { Some(($($n::get(r)?,)*)) }
} } }
tuples!(A B); tuples!(A B C); tuples!(A B C D);
impl Bin for nalgebra::Vector3<f64> {
    fn put(&self, o: &mut Vec<u8>) { for x in self.iter() { x.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> { Some(Self::new(f64::get(r)?, f64::get(r)?, f64::get(r)?)) }
}
impl<T: Bin + Clone> Bin for splines::CatmullRom<T> {
    fn put(&self, o: &mut Vec<u8>) { self.points().len().put(o); for (t, x) in self.points() { t.put(o); x.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> { let n = r.count(8)?; let mut s = Self::new(); for _ in 0..n { s.add_point(f64::get(r)?, T::get(r)?); } Some(s) }
}
/// What describes itself, with its numbers as they are (JSON's text isn't, to the last bit)
struct Cbor<T>(T);
impl<T: serde::Serialize + serde::de::DeserializeOwned> Bin for Cbor<T> {
    fn put(&self, o: &mut Vec<u8>) {
        let mut b = Vec::new();
        let written = ciborium::into_writer(&self.0, &mut b).is_ok();
        (if written { b.len() } else { usize::MAX }).put(o); // read back as nothing
        o.append(&mut b);
    }
    fn get(r: &mut Reader) -> Option<Self> { let n = r.count(1)?; ciborium::from_reader(r.take(n)?).ok().map(Self) }
}
/// Every field, by its name: one added to the structure and not here doesn't compile
macro_rules! structs { ($($t:ident { $($f:ident),* $(; $($skipped:ident),*)? })*) => { $(impl Bin for $t {
    fn put(&self, o: &mut Vec<u8>) { let Self { $($f,)* $($($skipped: _,)*)? } = self; $($f.put(o);)* }
    fn get(r: &mut Reader) -> Option<Self> { $(let $f = Bin::get(r)?;)* Some(Self { $($f,)* $($($skipped: Default::default(),)*)? }) }
})* } }
structs! {
    LensParams { focal_length, pixel_pitch, sensor_size_px, capture_area_origin, capture_area_size, pixel_focal_length, principal_point, distortion_coefficients, focus_distance, iris_fstop, iris_tstop, zoom_ring_position, readout_span_rows }
    CameraStabData { offset, ois_offset, sensor_size, crop_area, pixel_pitch, ibis_spline, ois_spline }
    BreathingFrame { focal, applied, crop_y, crop_h }
    MeshTable { forward, inverse, refinement; patched }
    MeshFrame { table, mesh_size, crop_origin, crop_size, focal_plane }
}
/// The frames' data, which is often the same for many of them: each different one once, and which one every frame has
struct Repeated<T>(Vec<T>);
impl<T: Bin + Clone> Bin for Repeated<T> {
    fn put(&self, o: &mut Vec<u8>) { put_repeated(self.0.iter(), o); }
    fn get(r: &mut Reader) -> Option<Self> { get_repeated(r).map(Self) }
}
fn put_repeated<'a, T: Bin + 'a>(all: impl ExactSizeIterator<Item = &'a T>, o: &mut Vec<u8>) {
    let mut different: HashMap<Vec<u8>, u32> = HashMap::new();
    let (mut bytes, mut which) = (Vec::new(), Vec::with_capacity(all.len()));
    for x in all {
        let mut b = Vec::new();
        x.put(&mut b);
        let next = different.len() as u32;
        which.push(*different.entry(b).or_insert_with_key(|b| { bytes.extend_from_slice(b); next }));
    }
    different.len().put(o);
    o.append(&mut bytes);
    which.put(o);
}
fn get_repeated<T: Bin + Clone>(r: &mut Reader) -> Option<Vec<T>> {
    let n = r.count(1)?;
    let different = (0..n).map(|_| T::get(r)).collect::<Option<Vec<T>>>()?;
    let n = r.count(4)?;
    (0..n).map(|_| different.get(u32::get(r)? as usize).cloned()).collect()
}
fn put_repeated_map<T: Bin>(m: &BTreeMap<i64, T>, o: &mut Vec<u8>) {
    put_times(&m.keys().copied().collect::<Vec<_>>(), o);
    put_repeated(m.values(), o);
}
fn get_repeated_map<T: Bin + Clone>(r: &mut Reader) -> Option<BTreeMap<i64, T>> {
    let (times, values) = (get_times(r)?, get_repeated(r)?);
    (times.len() == values.len()).then(|| times.into_iter().zip(values).collect())
}

/// Times: the steps between them, when they're all short (the motion data's are half a millisecond)
fn put_times(times: &[i64], o: &mut Vec<u8>) {
    times.len().put(o);
    let short = times.windows(2).all(|w| w[1].checked_sub(w[0]).is_some_and(|d| (0..=u16::MAX as i64).contains(&d)));
    short.put(o);
    if short {
        times.first().copied().unwrap_or_default().put(o);
        for w in times.windows(2) { ((w[1] - w[0]) as u16).put(o); }
    } else {
        for t in times { t.put(o); }
    }
}
fn get_times(r: &mut Reader) -> Option<Vec<i64>> {
    let n = usize::get(r)?;
    if bool::get(r)? {
        let mut t = i64::get(r)?;
        if n == 0 { return Some(Vec::new()); }
        let steps = r.take((n - 1).checked_mul(2)?)?;
        let mut times = Vec::with_capacity(n);
        times.push(t);
        for s in steps.chunks_exact(2) { t = t.checked_add(u16::from_le_bytes([s[0], s[1]]) as i64)?; times.push(t); }
        Some(times)
    } else {
        Some(r.take(n.checked_mul(8)?)?.chunks_exact(8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).collect())
    }
}

fn put_quats(quats: &[Quat64], o: &mut Vec<u8>) {
    o.reserve(quats.len() * 32);
    for q in quats { for x in q.coords.iter() { x.put(o); } }
}
fn get_quats(r: &mut Reader, n: usize) -> Option<Vec<Quat64>> {
    let bytes = r.take(n.checked_mul(32)?)?;
    let one = |b: &[u8]| {
        let v: [f64; 4] = std::array::from_fn(|i| f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()));
        Quat64::new_unchecked(nalgebra::Quaternion::from(v)) // [i, j, k, w], as `coords`
    };
    Some(if n > PIECE { bytes.par_chunks_exact(32).with_min_len(PIECE / 4).map(one).collect() } else { bytes.chunks_exact(32).map(one).collect() })
}
impl Bin for TimeQuat {
    fn put(&self, o: &mut Vec<u8>) { put_times(self.times(), o); put_quats(self.as_slice(), o); }
    fn get(r: &mut Reader) -> Option<Self> { let times = get_times(r)?; let quats = get_quats(r, times.len())?; TimeMap::from_sorted(times, quats) }
}
impl Bin for TimeVec {
    fn put(&self, o: &mut Vec<u8>) { put_times(self.times(), o); for v in self.as_slice() { v.put(o); } }
    fn get(r: &mut Reader) -> Option<Self> {
        let times = get_times(r)?;
        let values = (0..times.len()).map(|_| Bin::get(r)).collect::<Option<Vec<_>>>()?;
        TimeMap::from_sorted(times, values)
    }
}

/// One of the axes of the sensors: a number of a few digits of the camera's, so there are a few hundred different ones among
/// a clip's millions, and it's which one each reading has. When there are more, all of them as they are
enum Column<'a> { Few(Vec<f64>, &'a [u8]), Some(Vec<f64>, &'a [u8]), All(&'a [u8]) }
impl<'a> Column<'a> {
    fn put(values: impl Iterator<Item = f64> + Clone, o: &mut Vec<u8>) {
        let mut different: HashMap<u64, u32> = HashMap::new();
        for x in values.clone() {
            let next = different.len() as u32;
            different.entry(x.to_bits()).or_insert(next);
            if different.len() > 65536 { break; }
        }
        let n = different.len();
        let kind = if n <= 256 { 0u8 } else if n <= 65536 { 1 } else { 2 };
        kind.put(o);
        if kind == 2 { for x in values { x.put(o); } return; }
        let mut table = vec![0f64; n];
        for (x, i) in &different { table[*i as usize] = f64::from_bits(*x); }
        table.put(o);
        for x in values {
            let i = different[&x.to_bits()];
            if kind == 0 { (i as u8).put(o); } else { (i as u16).put(o); }
        }
    }
    fn get(r: &mut Reader<'a>, n: usize) -> Option<Self> {
        let table = |r: &mut Reader| Vec::<f64>::get(r).filter(|t| !t.is_empty() || n == 0);
        Some(match u8::get(r)? {
            0 => { let t = table(r)?; let b = r.take(n)?; if b.iter().max().is_some_and(|x| *x as usize >= t.len()) { return None; } Self::Few(t, b) }
            1 => { let t = table(r)?; let b = r.take(n.checked_mul(2)?)?; if b.chunks_exact(2).any(|x| u16::from_le_bytes([x[0], x[1]]) as usize >= t.len()) { return None; } Self::Some(t, b) }
            2 => Self::All(r.take(n.checked_mul(8)?)?),
            _ => return None
        })
    }
    fn at(&self, i: usize) -> f64 {
        match self {
            Self::Few(t, b) => t[b[i] as usize],
            Self::Some(t, b) => t[u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as usize],
            Self::All(b) => f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()),
        }
    }
}
fn put_imu(imu: &[TimeIMU], o: &mut Vec<u8>) {
    // The times are thousandths, of whole microseconds
    let us: Vec<i64> = imu.iter().map(|x| (x.timestamp_ms * 1000.0).round() as i64).collect();
    let whole = imu.iter().zip(&us).all(|(x, us)| (*us as f64 / 1000.0).to_bits() == x.timestamp_ms.to_bits());
    whole.put(o);
    if whole { put_times(&us, o); } else { imu.len().put(o); for x in imu { x.timestamp_ms.put(o); } }
    let sensors: [fn(&TimeIMU) -> Option<[f64; 3]>; 3] = [|x| x.gyro, |x| x.accl, |x| x.magn];
    for sensor in sensors {
        let with = imu.iter().filter(|x| sensor(x).is_some()).count();
        let kind = if with == 0 { 0u8 } else if with == imu.len() { 1 } else { 2 };
        kind.put(o);
        if kind == 2 { for x in imu { sensor(x).is_some().put(o); } }
        if kind != 0 { for axis in 0..3 { Column::put(imu.iter().map(move |x| sensor(x).map_or(0.0, |v| v[axis])), o); } }
    }
}
fn get_imu(r: &mut Reader) -> Option<Vec<TimeIMU>> {
    enum Times<'a> { Whole(Vec<i64>), All(&'a [u8]) }
    let times = if bool::get(r)? { Times::Whole(get_times(r)?) } else { let n = usize::get(r)?; Times::All(r.take(n.checked_mul(8)?)?) };
    let n = match &times { Times::Whole(t) => t.len(), Times::All(b) => b.len() / 8 };
    let mut sensors = Vec::new();
    for _ in 0..3 {
        let kind = u8::get(r)?;
        let which = if kind == 2 { Some(r.take(n)?) } else { None };
        sensors.push(match kind { 0 => None, 1 | 2 => Some((which, [Column::get(r, n)?, Column::get(r, n)?, Column::get(r, n)?])), _ => return None });
    }
    let sensor = |s: usize, i: usize| sensors[s].as_ref().filter(|(which, _)| which.is_none_or(|w| w[i] == 1)).map(|(_, axes)| std::array::from_fn(|a| axes[a].at(i)));
    let one = |i: usize| TimeIMU {
        timestamp_ms: match &times { Times::Whole(t) => t[i] as f64 / 1000.0, Times::All(b) => f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()) },
        gyro: sensor(0, i), accl: sensor(1, i), magn: sensor(2, i)
    };
    Some(if n > PIECE { (0..n).into_par_iter().with_min_len(PIECE / 4).map(one).collect() } else { (0..n).map(one).collect() })
}

impl Bin for FileMetadata {
    fn put(&self, o: &mut Vec<u8>) {
        let Self { imu_orientation, raw_imu, quaternions, gravity_vectors, image_orientations, detected_source, frame_readout_time, frame_readout_direction, frame_rate, camera_identifier, lens_profile,
            lens_positions, lens_params, digital_zoom, has_accurate_timestamps, additional_data, per_frame_time_offsets, camera_stab_data, mesh_correction, legacy_mesh_correction: _, lens_breathing, lens_variation: _, trim_segments: _ } = self;
        imu_orientation.put(o); put_imu(raw_imu, o); quaternions.put(o); gravity_vectors.put(o); image_orientations.put(o); detected_source.put(o); frame_readout_time.put(o); (*frame_readout_direction as i32).put(o);
        frame_rate.put(o); Cbor(camera_identifier.clone()).put(o); Cbor(lens_profile.clone()).put(o); lens_positions.put(o); put_repeated_map(lens_params, o); digital_zoom.put(o); has_accurate_timestamps.put(o);
        Cbor(additional_data.clone()).put(o); per_frame_time_offsets.put(o); put_repeated(camera_stab_data.iter(), o);
        let MeshCorrections { tables, frames } = mesh_correction;
        tables.put(o); put_repeated(frames.iter(), o); put_repeated(lens_breathing.iter(), o);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(Self {
            imu_orientation: Bin::get(r)?, raw_imu: get_imu(r)?, quaternions: Bin::get(r)?, gravity_vectors: Bin::get(r)?, image_orientations: Bin::get(r)?, detected_source: Bin::get(r)?, frame_readout_time: Bin::get(r)?,
            frame_readout_direction: ReadoutDirection::from(i32::get(r)?),
            frame_rate: Bin::get(r)?, camera_identifier: Cbor::get(r)?.0, lens_profile: Cbor::get(r)?.0, lens_positions: Bin::get(r)?, lens_params: get_repeated_map(r)?, digital_zoom: Bin::get(r)?, has_accurate_timestamps: Bin::get(r)?,
            additional_data: Cbor::get(r)?.0, per_frame_time_offsets: Bin::get(r)?, camera_stab_data: Repeated::get(r)?.0,
            mesh_correction: MeshCorrections { tables: Bin::get(r)?, frames: Repeated::get(r)?.0 }, lens_breathing: Repeated::get(r)?.0,
            legacy_mesh_correction: Vec::new(), lens_variation: LensVariation::default(), trim_segments: None
        })
    }
}

#[allow(dead_code)]
fn dir() -> Option<PathBuf> { STORE.read().as_ref().map(|x| Path::new(&x.dir).to_path_buf()) }
