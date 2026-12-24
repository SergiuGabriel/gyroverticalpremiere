// afterwedd: prepares the clips with the effect in the background, so the first frame of a clip doesn't wait for its motion
// data to be read and integrated, and its stabilization to be computed (playback froze at every new clip, once).
//
// What's prepared is exactly what `GyroflowPluginBase::stab_manager` does first for a new video: a default
// `StabilizationManager` sharing the loaded lens profile database, then `load_video_file`. `stab_manager` takes it
// (`take`) instead of loading the file itself, and goes on as before with everything that depends on the parameters. The
// stabilization is computed as well, with the parameters of that clip's own effect (`SpecInput`).
//
// The clips the playhead comes to next are kept in memory. The others in the sequence are prepared too, after them, and
// left on the disk (`gyroflow_core::clip_cache`), from where they're read in milliseconds.

use crate::{ StabilizationManager, filesystem };
use crate::gyroflow_core::{ self, telemetry_parser };
use lru::LruCache;
use parking_lot::{ Condvar, Mutex };
use std::collections::{ HashMap, HashSet };
use std::sync::{ Arc, OnceLock };
use std::sync::atomic::{ AtomicBool, Ordering::Relaxed };
use std::time::{ Duration, Instant };

/// A stabilization computed by another instance, with what that instance's parameters gave its keyframes (the plugin's
/// values reach the core through a keyframe provider, which the core's own checksums don't see: the smoothness, the zoom
/// limit, the horizon lock and its roll, which has the host's rotation of the clip in it, the speed, the rotation)
pub type Computed = (Arc<StabilizationManager>, (bool, u64));
type Loaded = (StabilizationManager, telemetry_parser::util::VideoMetadata, Option<Computed>);

struct Slot {
    result: Mutex<Option<Option<Loaded>>>, // None: still loading; Some(None): failed
    /// Somebody waits for it: it goes on with all there is, and only as far as reading the video
    hurry: Arc<AtomicBool>,
    /// The video as it was read, while its stabilization is being computed
    read: Mutex<Option<(StabilizationManager, telemetry_parser::util::VideoMetadata)>>,
    done: Condvar,
    used: Mutex<Instant>,
}

fn notes() -> &'static Mutex<Vec<String>> {
    static N: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    N.get_or_init(|| Mutex::new(Vec::new()))
}
/// Whether there's a timing log: only then is it told why a clip prepared ahead was computed again
static EXPLAINING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn explain_misses() { EXPLAINING.store(true, std::sync::atomic::Ordering::Relaxed); }
pub fn explaining() -> bool { EXPLAINING.load(std::sync::atomic::Ordering::Relaxed) }
/// Keeps what a clip was computed with ahead, and notes what's different of it when the render computed it `again`
pub fn explain(stab: &StabilizationManager, keyframes: &crate::KeyframableParams, again: bool) {
    static AHEAD: Mutex<Vec<(String, Vec<(&'static str, String)>)>> = Mutex::new(Vec::new());
    if !speculating() && !again { return; }
    let mut is = stab.describe_keys();
    is.push(("reglaje", keyframes.describe()));
    let file = is.iter().find(|x| x.0 == "fisier").map(|x| x.1.clone()).unwrap_or_default();
    let mut ahead = AHEAD.lock();
    if speculating() {
        if ahead.len() >= 256 { ahead.remove(0); }
        ahead.push((file, is));
        return;
    }
    let mut any = false;
    for (i, (_, was)) in ahead.iter().filter(|x| x.0 == file).enumerate().take(8) {
        any = true;
        let other = is.iter().zip(was).filter(|(a, b)| a != b).map(|(a, b)| format!("{}: {} -> {}", a.0, b.1, a.1)).collect::<Vec<_>>().join(" | ");
        note(format!("pregatirea {i} difera: {}", if other.is_empty() { "nimic" } else { &other }));
    }
    if !any { note("nu fusese pregatit".into()); }
}
/// Timing notes for the plugin's timing log (drained by it)
pub fn note(s: String) { let mut n = notes().lock(); if n.len() < 200 { n.push(s); } }
pub fn take_notes() -> Vec<String> { std::mem::take(&mut *notes().lock()) }

/// Stabilizations already computed, by video path: another effect on the same file (the pieces of a cut clip, each with
/// its own instance) takes the result when the core's checksums agree (`adopt_computed_from`) instead of computing again
pub fn computed() -> &'static Mutex<LruCache<String, Computed>> {
    static C: OnceLock<Mutex<LruCache<String, Computed>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(LruCache::new(std::num::NonZeroUsize::new(48).unwrap())))
}

/// The clips kept in memory ahead: this many, and up to this many bytes of them
const MAX_SLOTS: usize = 48;
const MAX_BYTES: usize = 1 << 30;
/// The clips prepared at the same time, and the threads each of them is computed with: the editor needs the rest
const WORKERS: usize = 2;
const THREADS: usize = 2;
/// Two videos of this size aren't read at the same time: their metadata takes gigabytes of memory while it's parsed
const LARGE_FILE: u64 = 3 << 30;

/// A clip to prepare
pub struct Upcoming {
    /// The video, as the host has it
    pub media: String,
    /// What its effect is set to. `None` when it isn't known: its video is read, and nothing is computed
    pub spec: Option<SpecInput>,
    /// How far the playhead is from it, in seconds of the sequence: the nearest one is first
    pub distance: f64,
}
/// The clips the playhead is this near to are kept in memory, in seconds
pub const NEAR: f64 = 30.0;

struct Job { media: String, spec: Option<SpecInput>, settings: u64, distance: f64, lens_db: Option<Arc<StabilizationManager>>, large: bool }
#[derive(Default)]
struct Engine {
    queue: Vec<Job>,
    workers: usize,
    /// One of the videos of `LARGE_FILE` is being prepared: the others wait, not the workers
    large: bool,
    /// The videos being prepared now: another effect's settings on the same one wait until it's read
    busy: Vec<String>,
    /// What was prepared already or is about to be: the video, with the settings
    known: HashSet<(String, u64)>,
    slots: HashMap<String, Arc<Slot>>,
}
fn engine() -> &'static Mutex<Engine> {
    static E: OnceLock<Mutex<Engine>> = OnceLock::new();
    E.get_or_init(Default::default)
}

/// Prepares `clip` in the background, unless it is already. `manager_cache` gives the lens profile database to share, as
/// `stab_manager` does
pub fn prepare(clip: Upcoming, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>) {
    if clip.media.is_empty() { return; }
    let settings = clip.spec.as_ref().map_or(0, |x| x.checksum());
    let near = clip.distance <= NEAR;
    let lens_db = {
        let lock = manager_cache.lock();
        lock.iter().find(|(_, v)| v.lens_profile_db.try_read().is_some_and(|x| x.loaded)).map(|(_, v)| v.clone())
    };
    let mut e = engine().lock();
    let project = clip.spec.as_ref().map(|x| x.project_path()).filter(|x| !x.is_empty()).unwrap_or_else(|| clip.media.clone());
    if e.known.contains(&(clip.media.clone(), settings)) {
        if let Some(job) = e.queue.iter_mut().find(|x| x.media == clip.media && x.settings == settings) { job.distance = clip.distance; return; }
        // Prepared: again only when the playhead comes to it and it isn't in memory (read from the disk then)
        if !near || e.slots.contains_key(&project) || clip.spec.is_none() { return; }
    }
    e.known.insert((clip.media.clone(), settings));
    e.queue.push(Job { media: clip.media, spec: clip.spec, settings, distance: clip.distance, lens_db, large: false });
    if e.workers < WORKERS {
        e.workers += 1;
        let started = std::thread::Builder::new().name("gyroflow-preload".into()).spawn(|| {
            gyroflow_core::set_background_priority();
            // Its own threads: a job waiting for its pieces never runs a piece of the other worker's in between
            let pool = gyroflow_core::rayon::ThreadPoolBuilder::new().num_threads(THREADS).start_handler(|_| gyroflow_core::set_background_priority()).build();
            loop {
                let mut job = {
                    let mut e = engine().lock();
                    let next = e.queue.iter().enumerate().filter(|x| !(x.1.large && e.large) && !e.busy.contains(&x.1.media)).min_by(|a, b| a.1.distance.total_cmp(&b.1.distance)).map(|x| x.0);
                    match next {
                        Some(i) => { let job = e.queue.swap_remove(i); e.busy.push(job.media.clone()); job }
                        None => { e.workers -= 1; return; }
                    }
                };
                struct Busy(String);
                impl Drop for Busy { fn drop(&mut self) { let mut e = engine().lock(); if let Some(i) = e.busy.iter().position(|x| *x == self.0) { e.busy.swap_remove(i); } } }
                let _busy = Busy(job.media.clone());
                let Some(path) = path_of(&mut job) else { continue };
                if job.large {
                    // Maybe never used (an effect of the project, of another sequence): not that much for it
                    if job.spec.is_none() { continue; }
                    let mut e = engine().lock();
                    if e.large { e.queue.push(job); drop(e); continue; }
                    e.large = true;
                }
                struct Large(bool);
                impl Drop for Large { fn drop(&mut self) { if self.0 { engine().lock().large = false; } } }
                let _large = Large(job.large);
                let run = std::panic::AssertUnwindSafe(|| match &pool {
                    // (the threads were maybe in a hurry for the clip before)
                    Ok(pool) => { pool.broadcast(|_| gyroflow_core::set_background_priority()); pool.install(|| run(job, path)) }
                    Err(_) => run(job, path)
                });
                if std::panic::catch_unwind(run).is_err() { log::error!("Failed to prepare a clip"); }
            }
        });
        if started.is_err() { e.workers -= 1; }
    }
}

/// Fails the slot when the clip isn't loaded in the end, whatever happened to it: nobody waits for it then
struct Failed<'a>(&'a Slot);
impl Drop for Failed<'_> {
    fn drop(&mut self) {
        let mut r = self.0.result.lock();
        if r.is_none() { *r = Some(None); }
        self.0.done.notify_all();
    }
}

/// The video the effect loads, and how large it is. `None` for a project
fn path_of(job: &mut Job) -> Option<String> {
    let path = job.spec.as_ref().map(|x| x.project_path()).filter(|x| !x.is_empty()).unwrap_or_else(|| crate::GyroflowPluginBase::get_project_path(&job.media).unwrap_or_else(|| job.media.clone()));
    job.large = std::fs::metadata(&path).map_or(0, |x| x.len()) > LARGE_FILE;
    (!path.ends_with(".gyroflow")).then_some(path)
}

fn run(job: Job, path: String) {
    let Job { spec, distance, lens_db, .. } = job;
    let slot = {
        let mut e = engine().lock();
        if e.slots.contains_key(&path) { None } else {
            let slot = Arc::new(Slot { result: Mutex::new(None), hurry: Default::default(), read: Mutex::new(None), done: Condvar::new(), used: Mutex::new(Instant::now()) });
            e.slots.insert(path.clone(), slot.clone());
            Some(slot)
        }
    };
    let _failed = slot.as_deref().map(Failed);
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let hurry = slot.as_ref().map(|x| x.hurry.clone()).unwrap_or_default();
    gyroflow_core::in_background(THREADS, hurry.clone(), || {
        let t0 = Instant::now();
        let mut loaded = None;
        if slot.is_some() {
            let mut stab = StabilizationManager::default();
            if let Some(db) = &lens_db { stab.lens_profile_db = db.lens_profile_db.clone(); }
            let url = filesystem::path_to_url(&path);
            let res = filesystem::open_file(&url, false, false).map_err(gyroflow_core::GyroflowCoreError::from).and_then(|mut file| {
                let filesize = file.size;
                stab.load_video_file(file.get_file(), filesize, &url, None, true)
            });
            note(format!("in fundal: {name} citit in {:.0} ms{}", t0.elapsed().as_secs_f64() * 1000.0, if res.is_ok() { "" } else { " (esuat)" }));
            let Ok(md) = res else { return };
            // Waited for: whoever waits computes the rest with all the threads there are, faster than it's done here
            if let Some(slot) = slot.as_ref().filter(|x| x.hurry.load(Relaxed)) { *slot.result.lock() = Some(Some((stab, md, None))); slot.done.notify_all(); return; }
            // Not yet: the clip could be reached while the rest is being computed
            if let Some(slot) = &slot {
                *slot.read.lock() = Some((stab.get_cloned(), md.clone()));
                drop(slot.result.lock()); // whoever has just looked is waiting by now
                slot.done.notify_all();
            }
            loaded = Some((stab, md));
        }
        // The stabilization is computed on a stabilization of its own loaded the same way (what's read is shared), never the
        // one handed out
        let mut speculative = None;
        if let Some(mut spec) = spec {
            let t1 = Instant::now();
            let _ = spec.params.set_string(Params::ProjectPath, &path);
            let cache = Mutex::new(LruCache::new(std::num::NonZeroUsize::new(2).unwrap()));
            if let Some(db) = &lens_db { cache.lock().put("lens".into(), db.clone()); }
            let before = SPECULATING.with(|c| c.replace(true));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| spec.inst.stab_manager(&mut spec.params, &cache, spec.out_size, false)));
            SPECULATING.with(|c| c.set(before));
            match r {
                Ok(Ok(m)) => {
                    speculative = Some((m, spec.inst.keyframable_params.read().checksum()));
                    note(format!("in fundal: {name} calculat in {:.0} ms, la {distance:.0} s de cursor{}", t1.elapsed().as_secs_f64() * 1000.0, if gyroflow_core::clip_cache::no_room() { ", DISCUL E PLIN: nu s-a pastrat" } else { "" }));
                }
                _ => note(format!("in fundal: {name}, calcul esuat")),
            }
        }
        // For the next effect on the file that's set up (`stab_manager`)
        if let Some(c) = &speculative { computed().lock().put(path.clone(), c.clone()); }
        if let (Some(slot), Some((stab, md))) = (&slot, loaded) { *slot.result.lock() = Some(Some((stab, md, speculative))); *slot.read.lock() = None; }
    });
    // Far from the playhead it stays on the disk only, where that's used
    let mut e = engine().lock();
    if slot.is_some() && distance > NEAR && gyroflow_core::clip_cache::is_enabled() { e.slots.remove(&path); }
    e.trim();
}

impl Engine {
    /// Drops the clips taken or loaded the longest ago, when there are too many in memory
    fn trim(&mut self) {
        let mut all: Vec<(Instant, usize, String)> = self.slots.iter().filter_map(|(path, s)| {
            let r = s.result.lock();
            let size = match r.as_ref()? { Some((stab, ..)) => stab.gyro.read().file_metadata.read().approximate_size() * 5 / 2, None => 0 };
            Some((*s.used.lock(), size, path.clone()))
        }).collect();
        all.sort();
        let (mut count, mut bytes) = (all.len(), all.iter().map(|x| x.1).sum::<usize>());
        for (_, size, path) in all {
            if count <= MAX_SLOTS && bytes <= MAX_BYTES { break; }
            self.slots.remove(&path);
            count -= 1;
            bytes -= size;
        }
    }
}

/// The video at `path` loaded ahead, waiting for it when it's still loading. None when it wasn't requested or failed.
/// A copy (`get_cloned`): the loaded one stays, for the other effects on the same file (the pieces of a cut clip)
pub fn take(path: &str) -> Option<Loaded> {
    let slot = engine().lock().slots.get(path).cloned()?;
    let t0 = Instant::now();
    slot.hurry.store(true, Relaxed);
    let loaded = {
        let mut r = slot.result.lock();
        while r.is_none() {
            // Read already, and being computed at the pace of the background: computed here instead
            if let Some((stab, md)) = slot.read.lock().as_ref().map(|x| (x.0.get_cloned(), x.1.clone())) {
                note(format!("clip nou {}: citit din timp", path.rsplit('/').next().unwrap_or(path)));
                return Some((stab, md, None));
            }
            if slot.done.wait_for(&mut r, Duration::from_secs(60)).timed_out() { break; }
        }
        match r.as_ref() {
            Some(Some((stab, md, spec))) => Some((stab.get_cloned(), md.clone(), spec.clone())),
            _ => None
        }
    };
    *slot.used.lock() = Instant::now();
    if loaded.is_none() { engine().lock().slots.remove(path); }
    note(format!("clip nou {}: {} (asteptat {:.0} ms)", path.rsplit('/').next().unwrap_or(path),
                 if loaded.is_some() { "pregatit din timp" } else { "nepregatit" }, t0.elapsed().as_secs_f64() * 1000.0));
    loaded
}
/// Whether there's nothing left to prepare (for the tests)
pub fn idle() -> bool { let e = engine().lock(); e.workers == 0 && e.queue.is_empty() }


// ------------------------------------------------------------------------------------------------------------------------
// Speculative stabilization: the clip coming up computed ahead with its settings as they are now (`SnapshotParams`).
// Its result is only used when the core's own checksums of everything the smoothing and the zoom read come out the same
// for the real clip (`StabilizationManager::adopt_computed_from`), otherwise the real clip is computed as it always was.

use crate::{ Params, GyroflowPluginParams, GyroflowPluginBaseInstance, PluginResult, TimeType };

use std::cell::{ Cell, RefCell };

thread_local! {
    /// Set on the background thread while it computes a clip ahead (no preloaded video taken, no dialogs)
    pub static SPECULATING: Cell<bool> = const { Cell::new(false) };
    /// The clip computed ahead, for the `configure` that follows on this thread
    pub static PENDING_SPEC: RefCell<Option<Computed>> = const { RefCell::new(None) };
}
pub fn speculating() -> bool { SPECULATING.with(|c| c.get()) }

const ALL_PARAMS: &[Params] = &[
    Params::Logo,
    Params::InstanceId,
    Params::ProjectData,
    Params::EmbeddedLensProfile,
    Params::EmbeddedPreset,
    Params::ProjectGroup,
    Params::ProjectGroupEnd,
    Params::LoadCurrent,
    Params::ProjectPath,
    Params::Browse,
    Params::LoadLens,
    Params::OpenGyroflow,
    Params::ReloadProject,
    Params::OpenRecentProject,
    Params::Status,
    Params::AdjustGroup,
    Params::AdjustGroupEnd,
    Params::Fov,
    Params::Smoothness,
    Params::ZoomLimit,
    Params::LensCorrectionStrength,
    Params::HorizonLockAmount,
    Params::HorizonLockRoll,
    Params::AdditionalPitch,
    Params::AdditionalYaw,
    Params::InputRotation,
    Params::Rotation,
    Params::VideoSpeed,
    Params::DisableStretch,
    Params::IntegrationMethod,
    Params::KeyframesGroup,
    Params::KeyframesGroupEnd,
    Params::UseGyroflowsKeyframes,
    Params::RecalculateKeyframes,
    Params::OutputSizeGroup,
    Params::OutputSizeGroupEnd,
    Params::OutputWidth,
    Params::OutputHeight,
    Params::OutputSizeToTimeline,
    Params::OutputSizeSwap,
    Params::ToggleOverview,
    Params::DontDrawOutside,
    Params::IncludeProjectData,
    Params::StabilizationSpeedRamp,
    Params::InfoGroup,
    Params::InfoGroupEnd,
    Params::LoadedProject,
    Params::LoadedPreset,
    Params::LoadedLens,
    Params::CreateCamera,
    Params::Interpolation,
    Params::FusionStartFrame,
    Params::SaveDefault,
    Params::SequenceRotation
];

/// The values of an effect's parameters at one moment, read once on the render thread, for a computation on another thread
#[derive(Clone, Default)]
pub struct SnapshotParams {
    f64s: HashMap<Params, f64>,
    bools: HashMap<Params, bool>,
    strings: HashMap<Params, String>,
    i32s: HashMap<Params, i32>,
    keyframed: Vec<Params>,
    host_rotation: f64,
    /// The clip's speed per frame, the `VideoSpeed` keyframes (`GyroflowPluginParams::speed_per_frame`)
    pub speed: Arc<Vec<f64>>,
}
impl SnapshotParams {
    pub fn capture(p: &dyn GyroflowPluginParams) -> Self {
        let mut s = Self { host_rotation: p.host_rotation(), speed: Arc::new(p.speed_per_frame()), ..Default::default() };
        for &param in ALL_PARAMS {
            if let Ok(v) = p.get_f64(param)    { s.f64s.insert(param, v); }
            if let Ok(v) = p.get_bool(param)   { s.bools.insert(param, v); }
            if let Ok(v) = p.get_i32(param)    { s.i32s.insert(param, v); }
            if let Ok(v) = p.get_string(param) { s.strings.insert(param, v); }
            if p.is_keyframed(param) { s.keyframed.push(param); }
        }
        s
    }
    pub fn any_keyframed(&self) -> bool { !self.keyframed.is_empty() }
}
impl GyroflowPluginParams for SnapshotParams {
    fn set_enabled(&mut self, _: Params, _: bool) -> PluginResult<()> { Ok(()) }
    fn set_label(&mut self, _: Params, _: &str) -> PluginResult<()> { Ok(()) }
    fn set_hint(&mut self, _: Params, _: &str) -> PluginResult<()> { Ok(()) }
    fn set_f64(&mut self, p: Params, v: f64) -> PluginResult<()> { self.f64s.insert(p, v); Ok(()) }
    fn get_f64(&self, p: Params) -> PluginResult<f64> { self.f64s.get(&p).copied().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn get_f64_at_time(&self, p: Params, time: TimeType) -> PluginResult<f64> {
        if p == Params::VideoSpeed && let Some(last) = self.speed.last() {
            let frame = match time { TimeType::Frame(x) | TimeType::FrameOrMicrosecond((Some(x), _)) => x as usize, _ => return Err("No frame to tell the speed at".into()) };
            return Ok(*self.speed.get(frame).unwrap_or(last));
        }
        self.get_f64(p)
    }
    fn set_bool(&mut self, p: Params, v: bool) -> PluginResult<()> { self.bools.insert(p, v); Ok(()) }
    fn get_bool(&self, p: Params) -> PluginResult<bool> { self.bools.get(&p).copied().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn get_bool_at_time(&self, p: Params, _: TimeType) -> PluginResult<bool> { self.get_bool(p) }
    fn set_string(&mut self, p: Params, v: &str) -> PluginResult<()> { self.strings.insert(p, v.to_owned()); Ok(()) }
    fn get_string(&self, p: Params) -> PluginResult<String> { self.strings.get(&p).cloned().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn set_i32(&mut self, p: Params, v: i32) -> PluginResult<()> { self.i32s.insert(p, v); Ok(()) }
    fn get_i32(&self, p: Params) -> PluginResult<i32> { self.i32s.get(&p).copied().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn is_keyframed(&self, p: Params) -> bool { if p == Params::VideoSpeed { !self.speed.is_empty() } else { self.keyframed.contains(&p) } }
    fn get_keyframes(&self, _: Params) -> Vec<(TimeType, f64)> { Vec::new() }
    fn clear_keyframes(&mut self, _: Params) -> PluginResult<()> { Ok(()) }
    fn set_f64_at_time(&mut self, _: Params, _: TimeType, _: f64) -> PluginResult<()> { Ok(()) }
    fn host_rotation(&self) -> f64 { self.host_rotation }
    fn speed_per_frame(&self) -> Vec<f64> { self.speed.to_vec() }
}

/// What the background thread needs to compute a clip ahead the way its effect will: the effect's instance and parameters
#[derive(Clone)]
pub struct SpecInput {
    pub inst: GyroflowPluginBaseInstance,
    pub params: SnapshotParams,
    pub out_size: (usize, usize),
}
impl SpecInput {
    pub fn new(inst: &GyroflowPluginBaseInstance, params: &dyn GyroflowPluginParams, out_size: (usize, usize)) -> Self {
        // The clip's speed is known at every frame. Other keyframed settings are taken at this moment: the checksums compared before the result is used cover the keyframes
        // (the zoom's and the smoothing's), so a clip keyframed otherwise is computed again, never shown with these
        let mut params = SnapshotParams::capture(params);
        params.keyframed.clear();
        let mut inst = inst.clone();
        inst.managers.clear();
        // Its own: the ones of the instance may be another stabilization's (see `set_keyframe_provider`)
        inst.keyframable_params = Arc::new(parking_lot::RwLock::new(crate::KeyframableParams::default()));
        inst.ever_changed = false;
        Self { inst, params, out_size }
    }
    /// The video or the project the effect loads, empty when it isn't known yet
    pub fn project_path(&self) -> String { self.params.get_string(Params::ProjectPath).unwrap_or_default() }
    fn checksum(&self) -> u64 {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in ALL_PARAMS {
            // What doesn't change what's computed
            if matches!(p, Params::InstanceId | Params::Status | Params::LoadedProject | Params::LoadedPreset | Params::LoadedLens) { continue; }
            if let Ok(v) = self.params.get_f64(*p)    { h.write_u64(v.to_bits()); }
            if let Ok(v) = self.params.get_bool(*p)   { h.write_u8(v as u8); }
            if let Ok(v) = self.params.get_i32(*p)    { h.write_i32(v); }
            if let Ok(v) = self.params.get_string(*p) { h.write(v.as_bytes()); }
            h.write_u8(0xff);
        }
        h.write_u64(self.params.host_rotation().to_bits());
        for x in self.params.speed.iter() { h.write_u64(x.to_bits()); }
        h.write_u8(self.inst.reload_values_from_project as u8);
        h.finish()
    }
}
