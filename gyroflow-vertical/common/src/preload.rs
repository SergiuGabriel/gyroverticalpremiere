// afterwedd: loads the videos of the clips coming up on the timeline in the background, so the first frame of a new clip
// doesn't wait for its motion data to be read and integrated (up to a couple of seconds for a long MXF on an external
// drive: playback froze at every new clip, once).
//
// What is loaded ahead is exactly what `GyroflowPluginBase::stab_manager` does first for a new video: a default
// `StabilizationManager` sharing the loaded lens profile database, then `load_video_file`. `stab_manager` takes it
// (`take`) instead of loading the file itself, and goes on as before with everything that depends on the parameters.

use crate::{ StabilizationManager, filesystem };
use lru::LruCache;
use parking_lot::{ Condvar, Mutex };
use std::collections::HashMap;
use std::sync::{ Arc, OnceLock };
use std::time::{ Duration, Instant };

type Loaded = (StabilizationManager, gyroflow_core::telemetry_parser::util::VideoMetadata);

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

const MAX_SLOTS: usize = 6;
const MAX_LOADING: usize = 2;

/// Starts loading `path` (a video, not a .gyroflow project) in the background, unless it's loaded, loading, or was just
/// used. `manager_cache` gives the lens profile database to share, as `stab_manager` does
pub fn request(path: &str, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>) {
    if path.is_empty() || path.ends_with(".gyroflow") { return; }
    if let Some(t) = recently_taken().lock().peek(path) {
        if t.elapsed() < Duration::from_secs(120) { return; }
    }
    // A video some effect already uses: its stabilization is in the cache (keyed by more than the path, so look inside)
    for (_, v) in manager_cache.lock().iter() {
        if v.input_file.read().url == filesystem::path_to_url(path) { return; }
    }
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
        *slot.result.lock() = Some(res.ok().map(|md| (stab, md)));
        slot.done.notify_all();
    });
}

/// The video at `path` loaded ahead, waiting for it when it's still loading. None when it wasn't requested or failed
pub fn take(path: &str) -> Option<Loaded> {
    let slot = slots().lock().get(path).cloned()?;
    let t0 = Instant::now();
    let loaded = {
        let mut r = slot.result.lock();
        while r.is_none() {
            if slot.done.wait_for(&mut r, Duration::from_secs(30)).timed_out() { break; }
        }
        r.take().flatten()
    };
    slots().lock().remove(path);
    recently_taken().lock().put(path.to_string(), Instant::now());
    note(format!("clip nou {}: {} (asteptat {:.0} ms)", path.rsplit('/').next().unwrap_or(path),
                 if loaded.is_some() { "preincarcat" } else { "nepreincarcat" }, t0.elapsed().as_secs_f64() * 1000.0));
    loaded
}
