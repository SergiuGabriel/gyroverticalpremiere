// afterwedd: loads the videos of the clips coming up on the timeline in the background, so the first frame of a new clip
// doesn't wait for its motion data to be read and integrated (up to a couple of seconds for a long MXF on an external
// drive: playback froze at every new clip, once).
//
// What is loaded ahead is exactly what `GyroflowPluginBase::stab_manager` does first for a new video: a default
// `StabilizationManager` sharing the loaded lens profile database, then `load_video_file`. `stab_manager` takes it
// (`take`) instead of loading the file itself, and goes on as before with everything that depends on the parameters.

use crate::{ StabilizationManager, filesystem };
use crate::gyroflow_core;
use lru::LruCache;
use parking_lot::{ Condvar, Mutex };
use std::collections::HashMap;
use std::sync::{ Arc, OnceLock };
use std::time::{ Duration, Instant };

/// A stabilization computed by another instance, with what that instance's parameters gave its keyframes (the plugin's
/// values reach the core through a keyframe provider, which the core's own checksums don't see: the smoothness, the zoom
/// limit, the horizon lock and its roll, which has the host's rotation of the clip in it, the speed, the rotation)
pub type Computed = (Arc<StabilizationManager>, (bool, u64));
type Loaded = (StabilizationManager, gyroflow_core::telemetry_parser::util::VideoMetadata, Option<Computed>);

struct Slot {
    result: Mutex<Option<Option<Loaded>>>, // None: still loading; Some(None): failed
    done: Condvar,
    started: Instant,
}

fn slots() -> &'static Mutex<HashMap<String, Arc<Slot>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Slot>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}
fn notes() -> &'static Mutex<Vec<String>> {
    static N: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    N.get_or_init(|| Mutex::new(Vec::new()))
}
/// Timing notes for the plugin's timing log (drained by it)
pub fn note(s: String) { let mut n = notes().lock(); if n.len() < 200 { n.push(s); } }
pub fn take_notes() -> Vec<String> { std::mem::take(&mut *notes().lock()) }

/// Paths already handed out (`take`) recently: not loaded again right away for the same clip
fn recently_taken() -> &'static Mutex<LruCache<String, Instant>> {
    static R: OnceLock<Mutex<LruCache<String, Instant>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(LruCache::new(std::num::NonZeroUsize::new(64).unwrap())))
}

/// Stabilizations already computed, by video path: another effect on the same file (the pieces of a cut clip, each with
/// its own instance) takes the result when the core's checksums agree (`adopt_computed_from`) instead of computing again
pub fn computed() -> &'static Mutex<LruCache<String, Computed>> {
    static C: OnceLock<Mutex<LruCache<String, Computed>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(LruCache::new(std::num::NonZeroUsize::new(48).unwrap())))
}

const MAX_SLOTS: usize = 48;
const MAX_LOADING: usize = 3;

/// Starts loading `path` (a video, not a .gyroflow project) in the background, unless it's loaded, loading, or was just
/// used. `manager_cache` gives the lens profile database to share, as `stab_manager` does
/// Whether `request` would start loading `path` (cheap: tells whether to read the parameters for a `SpecInput`)
pub fn wants(path: &str, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>) -> bool {
    if path.is_empty() || path.ends_with(".gyroflow") { return false; }
    let _ = manager_cache;
    !slots().lock().contains_key(path)
}

pub fn request(path: &str, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, spec: Option<SpecInput>) {
    if !wants(path, manager_cache) { return; }
    let lens_db = {
        let lock = manager_cache.lock();
        lock.iter().find(|(_, v)| v.lens_profile_db.read().loaded).map(|(_, v)| v.lens_profile_db.clone())
    };
    let slot = {
        let mut map = slots().lock();
        if map.contains_key(path) { return; }
        let loading = map.values().filter(|s| s.result.lock().is_none()).count();
        if loading >= MAX_LOADING { return; }
        if map.len() >= MAX_SLOTS {
            // Drop the oldest finished one nobody took
            if let Some(oldest) = map.iter().filter(|(_, s)| s.result.lock().is_some()).min_by_key(|(_, s)| s.started).map(|(k, _)| k.clone()) {
                map.remove(&oldest);
            } else {
                return;
            }
        }
        let slot = Arc::new(Slot { result: Mutex::new(None), done: Condvar::new(), started: Instant::now() });
        map.insert(path.to_string(), slot.clone());
        slot
    };
    let path = path.to_string();
    let lens_db_for_spec: Option<Arc<StabilizationManager>> = {
        let lock = manager_cache.lock();
        lock.iter().find(|(_, v)| v.lens_profile_db.read().loaded).map(|(_, v)| v.clone())
    };
    let _ = std::thread::Builder::new().name("gyroflow-preload".into()).spawn(move || {
        let t0 = Instant::now();
        let mut stab = StabilizationManager::default();
        if let Some(db) = lens_db { stab.lens_profile_db = db; }
        let url = filesystem::path_to_url(&path);
        let res = filesystem::open_file(&url, false, false).map_err(gyroflow_core::GyroflowCoreError::from).and_then(|mut file| {
            let filesize = file.size;
            stab.load_video_file(file.get_file(), filesize, &url, None, true)
        });
        let ok = res.is_ok();
        note(format!("preincarcare {} in {:.0} ms{}", filesystem::get_filename(&url), t0.elapsed().as_secs_f64() * 1000.0, if ok { "" } else { " (esuat)" }));
        // The stabilization computed ahead, on a stabilization of its own loaded the same way (the file is in the OS
        // cache now), never the one handed out
        let mut speculative = None;
        if spec.is_none() { note("calcul in avans: fara setari".into()); }
        if let (true, Some(mut spec)) = (ok, spec) {
            let t1 = Instant::now();
            let _ = spec.params.set_string(Params::ProjectPath, &path);
            let _ = spec.params.set_string(Params::ProjectData, "");
            let cache = Mutex::new(LruCache::new(std::num::NonZeroUsize::new(2).unwrap()));
            if let Some(db) = &lens_db_for_spec { cache.lock().put("lens".into(), db.clone()); }
            SPECULATING.with(|c| c.set(true));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| spec.inst.stab_manager(&mut spec.params, &cache, spec.out_size, false)));
            SPECULATING.with(|c| c.set(false));
            match r {
                Ok(Ok(m)) => { speculative = Some((m, spec.inst.keyframable_params.read().checksum())); note(format!("calcul in avans {} in {:.0} ms", filesystem::get_filename(&url), t1.elapsed().as_secs_f64() * 1000.0)); }
                _ => note(format!("calcul in avans {} esuat", filesystem::get_filename(&url))),
            }
        }
        *slot.result.lock() = Some(res.ok().map(|md| (stab, md, speculative)));
        slot.done.notify_all();
    });
}

/// The video at `path` loaded ahead, waiting for it when it's still loading. None when it wasn't requested or failed.
/// A copy (`get_cloned`): the loaded one stays, for the other effects on the same file (the pieces of a cut clip)
pub fn take(path: &str) -> Option<Loaded> {
    let slot = slots().lock().get(path).cloned()?;
    let t0 = Instant::now();
    let loaded = {
        let mut r = slot.result.lock();
        while r.is_none() {
            if slot.done.wait_for(&mut r, Duration::from_secs(30)).timed_out() { break; }
        }
        match r.as_ref() {
            Some(Some((stab, md, spec))) => Some((stab.get_cloned(), md.clone(), spec.clone())),
            _ => None
        }
    };
    if loaded.is_none() { slots().lock().remove(path); }
    note(format!("clip nou {}: {} (asteptat {:.0} ms)", path.rsplit('/').next().unwrap_or(path),
                 if loaded.is_some() { "preincarcat" } else { "nepreincarcat" }, t0.elapsed().as_secs_f64() * 1000.0));
    loaded
}


// ------------------------------------------------------------------------------------------------------------------------
// Speculative stabilization: the clip coming up computed ahead with the settings of the clip playing now (`SnapshotParams`).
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
}
impl SnapshotParams {
    pub fn capture(p: &dyn GyroflowPluginParams) -> Self {
        let mut s = Self { host_rotation: p.host_rotation(), ..Default::default() };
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
    fn get_f64_at_time(&self, p: Params, _: TimeType) -> PluginResult<f64> { self.get_f64(p) }
    fn set_bool(&mut self, p: Params, v: bool) -> PluginResult<()> { self.bools.insert(p, v); Ok(()) }
    fn get_bool(&self, p: Params) -> PluginResult<bool> { self.bools.get(&p).copied().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn get_bool_at_time(&self, p: Params, _: TimeType) -> PluginResult<bool> { self.get_bool(p) }
    fn set_string(&mut self, p: Params, v: &str) -> PluginResult<()> { self.strings.insert(p, v.to_owned()); Ok(()) }
    fn get_string(&self, p: Params) -> PluginResult<String> { self.strings.get(&p).cloned().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn set_i32(&mut self, p: Params, v: i32) -> PluginResult<()> { self.i32s.insert(p, v); Ok(()) }
    fn get_i32(&self, p: Params) -> PluginResult<i32> { self.i32s.get(&p).copied().ok_or_else(|| format!("{p:?} not captured").into()) }
    fn is_keyframed(&self, p: Params) -> bool { self.keyframed.contains(&p) }
    fn get_keyframes(&self, _: Params) -> Vec<(TimeType, f64)> { Vec::new() }
    fn clear_keyframes(&mut self, _: Params) -> PluginResult<()> { Ok(()) }
    fn set_f64_at_time(&mut self, _: Params, _: TimeType, _: f64) -> PluginResult<()> { Ok(()) }
    fn host_rotation(&self) -> f64 { self.host_rotation }
}

/// What the background thread needs to compute a clip ahead the way the clip playing now is computed
#[derive(Clone)]
pub struct SpecInput {
    pub inst: GyroflowPluginBaseInstance,
    pub params: SnapshotParams,
    pub out_size: (usize, usize),
}
impl SpecInput {
    pub fn new(inst: &GyroflowPluginBaseInstance, params: &dyn GyroflowPluginParams, out_size: (usize, usize)) -> Option<Self> {
        // Keyframed settings are taken at this moment: the checksums compared before the result is used cover the keyframes
        // (the zoom's and the smoothing's), so a clip keyframed otherwise is computed again, never shown with these
        let mut params = SnapshotParams::capture(params);
        params.keyframed.clear();
        let mut inst = inst.clone();
        inst.managers.clear();
        inst.reload_values_from_project = false;
        inst.ever_changed = false;
        Some(Self { inst, params, out_size })
    }
}
