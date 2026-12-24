//! afterwedd: the clips of the sequence with the effect, found on the timeline and prepared in the background with their own
//! settings (`gyroflow_plugin_base::preload`), so playback doesn't stop at the first frame of each. Also the ones the playhead
//! is far from, and the ones after a stretch without the effect: the sequence is looked through a little at every frame that's
//! rendered, the nearest clips first, and each clip is prepared when the host makes an instance for it.

use premiere as pr;
use gyroflow_plugin_base::*;
use gyroflow_plugin_base::preload::{ self, SpecInput, Upcoming };
use super::{ parameters::*, premiere::{ motion_rotation, speed_of_clip, perf_log }, sequence_data, CrossThreadInstance, EffectKey, StoredParams };
use std::collections::{ HashMap, HashSet };
use std::sync::{ Arc, Mutex };
use std::time::{ Duration, Instant };
use parking_lot::RwLock;

/// How much of a frame's time goes into looking for the clips
const PER_FRAME: Duration = Duration::from_micros(700);
/// How long nothing changes on a clip until it's taken for done
const SETTLED: Duration = Duration::from_secs(20);

/// What's computed for a clip is kept on the disk from now on, for the next time (`clip_cache`)
pub fn keep_on_disk() {
    if gyroflow_core::clip_cache::is_enabled() || std::env::var("GYROFLOW_NO_CLIP_CACHE").is_ok() { return; }
    let home = std::path::PathBuf::from(std::env::var(if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" }).unwrap_or_default());
    if !home.is_absolute() { return; }
    let dir = if cfg!(windows) { home.join("Gyroflow/clips") } else { home.join("Library/Caches/Gyroflow/clips") };
    gyroflow_core::clip_cache::enable(dir, concat!(env!("CARGO_PKG_VERSION"), " ", env!("GYROFLOW_SOURCES")), 5 << 30);
}

/// The size of the sequence, not the one it's played at (a half of it, or a thumbnail's): what the stabilization is set up
/// for is then the same each time, and what was computed for it can be used
pub fn sequence_size(filter: &pr::GpuFilterData, render_params: &pr::RenderParams) -> (usize, usize) {
    let render = (render_params.render_width() as usize, render_params.render_height() as usize);
    let Ok(p) = filter.video_segment_suite.video_segments_properties(filter.timeline_id()) else { return render };
    let size = ((p.bounds.right - p.bounds.left).max(0) as usize, (p.bounds.bottom - p.bounds.top).max(0) as usize);
    let aspect = |s: (usize, usize)| s.0 as f64 / s.1.max(1) as f64;
    if size.0 >= 16 && size.1 >= 16 && render.1 > 0 && (aspect(size) / aspect(render) - 1.0).abs() < 0.01 { size } else { render }
}

/// An effect of a project just opened, or just pasted: its video is read, as far as the disk doesn't have it already. It isn't
/// known where on the timeline it is, or whether it's in the sequence that's open
pub fn restored(stored: &StoredParams) {
    if !unsafe { super::IS_PREMIERE } || stored.media_file_path.is_empty() { return; }
    if stored.pending_params_str.get(&Params::ProjectPath).is_some_and(|x| x.ends_with(".gyroflow")) { return; }
    preload::prepare(Upcoming { media: stored.media_file_path.clone(), spec: None, distance: 1e9 }, &super::global_inst().gyroflow.manager_cache);
}

type Segment = [std::ffi::c_char; 37];
#[derive(Default)]
struct Timeline {
    /// The segments to look at, the farthest first
    left: Vec<(f64, i64, pr::sys::prPluginID)>,
    /// The ones looked at: a clip that's changed is another segment
    seen: HashSet<Segment>,
    /// The ones on a clip that's in use, and since when: once nothing changes there for a while, what's computed with the
    /// settings it was left with goes on the disk too, for the next time the project is opened
    in_use: HashMap<Segment, Instant>,
    /// The timeline as it was when they were listed, and when and where the playhead was
    listed: Option<(Segment, Instant, i64)>,
}
static TIMELINES: Mutex<Option<HashMap<i32, Timeline>>> = Mutex::new(None);

/// The host made an instance, for the effect of a clip. It does for all the clips of a sequence when it opens it (to tell which
/// of them it can play), and when the effect is put on them, long before it renders them: each is prepared then, and is on
/// the disk by the time the playhead gets there. Only what's of this effect is asked for
pub fn instance_created(filter: &pr::GpuFilterData) {
    keep_on_disk();
    if super::GLOBAL_INST.get().is_none() { return; }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let suite = &filter.video_segment_suite;
        // One is made for every piece that's rendered, too
        static LAST: Mutex<Option<HashMap<u32, Instant>>> = Mutex::new(None);
        let Ok(pr::PropertyData::UInt32(id)) = suite.node_property(filter.node_id(), pr::Property::Effect_RuntimeInstanceID) else { return };
        {
            let Ok(mut last) = LAST.lock() else { return };
            let last = last.get_or_insert_default();
            if last.get(&id).is_some_and(|x| x.elapsed().as_secs() < 5) { return; }
            last.insert(id, Instant::now());
        }
        let t = Instant::now();
        let Ok(p) = suite.video_segments_properties(filter.timeline_id()) else { return };
        let size = ((p.bounds.right - p.bounds.left).max(0) as usize, (p.bounds.bottom - p.bounds.top).max(0) as usize);
        let Ok(clip) = suite.acquire_operator_owner_node_id(filter.node_id()) else { return };
        let mut found = Vec::new();
        if size.0 >= 16 && size.1 >= 16 && let Some(mut finder) = Finder::new(filter, size) {
            let ticks = pr::suites::Time::new().and_then(|x| x.ticks_per_second()).unwrap_or(254016000000) as f64;
            let start = match suite.node_property(clip, pr::Property::Clip_TrackItemStartAsTicks) { Ok(pr::PropertyData::Int64(x)) => x, Ok(pr::PropertyData::Time(x)) => x, _ => 0 };
            // In their order, after the ones the playhead is known to be near to
            finder.look_at(&[filter.node_id()], clip, 0, 1e4 + (start as f64 / ticks).max(0.0), &mut found);
        }
        let _ = suite.release_video_node_id(clip);
        perf_log(&format!("  {} instanta noua {id}: {} de pregatit, {:.1} ms", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |x| x.as_secs()), found.len(), t.elapsed().as_secs_f64() * 1000.0));
        let cache = &super::global_inst().gyroflow.manager_cache;
        for clip in found { preload::prepare(clip, cache); }
    }));
}
pub fn after_render(filter: &pr::GpuFilterData, render_params: &pr::RenderParams) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| look(filter, render_params)));
}

/// Looks at the next clips of the timeline, for as long as `PER_FRAME`
fn look(filter: &pr::GpuFilterData, render_params: &pr::RenderParams) {
    let now = render_params.sequence_time();
    let Ok(mut all) = TIMELINES.try_lock() else { return }; // another thread does
    let all = all.get_or_insert_default();
    if all.len() > 32 { all.clear(); }
    let timeline = all.entry(filter.timeline_id()).or_default();
    let started = Instant::now();
    static TICKS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let ticks = *TICKS.get_or_init(|| pr::suites::Time::new().and_then(|x| x.ticks_per_second()).unwrap_or(254016000000) as f64);
    let moved = timeline.listed.is_none_or(|(_, _, was)| ((now - was) as f64 / ticks).abs() > 4.0);
    let wait = if moved { 300 } else { 3000 };
    // Went somewhere else: what's near there first
    if timeline.listed.is_some_and(|(_, _, was)| ((now - was) as f64 / ticks).abs() > 15.0) { timeline.left.clear(); }
    if timeline.left.is_empty() && timeline.listed.is_some_and(|(_, at, _)| at.elapsed().as_millis() < wait) { return; }
    let suite = &filter.video_segment_suite;
    let size = sequence_size(filter, render_params);
    let Ok(segments) = suite.acquire_video_segments_id(filter.timeline_id()) else { return };
    if timeline.left.is_empty() {
        let hash = suite.hash(segments).map(|x| x.mGUID).unwrap_or([0; 37]);
        let same = timeline.listed.is_some_and(|(was, ..)| was == hash);
        let settled = |at: Option<&Instant>| at.is_some_and(|x| x.elapsed() > SETTLED);
        if !same || moved || timeline.in_use.values().any(|x| settled(Some(x))) {
            let count = suite.segment_count(segments).unwrap_or(0).min(10_000);
            let mut present = HashSet::new();
            for i in 0..count {
                let Ok((start, end, offset, id)) = suite.segment_info(segments, i) else { continue };
                // Behind the playhead it's farther than it looks: playback goes the other way
                let distance = if start > now { (start - now) as f64 / ticks } else if end <= now { 5.0 + 3.0 * (now - end) as f64 / ticks } else { 0.0 };
                let waiting = timeline.in_use.get(&id.mGUID);
                if waiting.is_some() { present.insert(id.mGUID); }
                if if waiting.is_some() { !settled(waiting) } else { distance > preload::NEAR && timeline.seen.contains(&id.mGUID) } { continue; }
                timeline.left.push((distance, offset, id));
            }
            timeline.in_use.retain(|id, _| present.contains(id));
            timeline.left.sort_by(|a, b| b.0.total_cmp(&a.0));
        }
        timeline.listed = Some((hash, Instant::now(), now));
        if !timeline.left.is_empty() { preload::note(format!("secventa {}: {} bucati de verificat, {:.1} ms", filter.timeline_id(), timeline.left.len(), started.elapsed().as_secs_f64() * 1000.0)); }
    }
    let mut found = Vec::new();
    if let Some(mut finder) = Finder::new(filter, size) {
        // One at least, however long the listing took
        while let Some((distance, offset, mut id)) = timeline.left.pop() {
            finder.in_use = false;
            finder.settled = timeline.in_use.remove(&id.mGUID).is_some();
            if let Ok(node) = suite.acquire_node_id(segments, &mut id) {
                finder.look_under(node, offset, distance, 0, &mut found);
                let _ = suite.release_video_node_id(node);
            }
            if timeline.seen.len() > 50_000 { timeline.seen.clear(); }
            if finder.in_use && !finder.settled && !timeline.seen.contains(&id.mGUID) { timeline.in_use.insert(id.mGUID, Instant::now()); }
            timeline.seen.insert(id.mGUID);
            if started.elapsed() > PER_FRAME { break; }
        }
    }
    let _ = suite.release_video_segments_id(segments);
    let cache = &super::global_inst().gyroflow.manager_cache;
    for clip in found { preload::prepare(clip, cache); }
}

/// Finds the effects under the nodes of a timeline, and reads what they're set to as the render does (`PremiereGPU::render`),
/// through an instance and render parameters made up for each of them
struct Finder<'a> {
    suite: &'a pr::suites::VideoSegment,
    filter: pr::GpuFilterData,
    instance: Box<pr::sys::PrGPUFilterInstance>,
    params: Box<pr::sys::PrGPUFilterRenderParams>,
    size: (usize, usize),
    /// Found an effect in use, which has its stabilization already
    in_use: bool,
    /// Those too: nothing changed there for a while
    settled: bool,
}
impl<'a> Finder<'a> {
    fn new(filter: &'a pr::GpuFilterData, size: (usize, usize)) -> Option<Self> {
        let mut instance = Box::new(unsafe { std::ptr::read_unaligned(filter.instance_ptr) });
        instance.ioPrivatePluginData = std::ptr::null_mut();
        let mut params: Box<pr::sys::PrGPUFilterRenderParams> = Box::new(unsafe { std::mem::zeroed() });
        params.inRenderWidth = size.0 as _;
        params.inRenderHeight = size.1 as _;
        Some(Self {
            suite: &filter.video_segment_suite,
            filter: pr::GpuFilterData {
                instance_ptr: &mut *instance,
                gpu_device_suite:           pr::suites::GPUDevice::new().ok()?,
                gpu_image_processing_suite: pr::suites::GPUImageProcessing::new().ok()?,
                memory_manager_suite:       pr::suites::MemoryManager::new().ok()?,
                ppix_suite:                 pr::suites::PPix::new().ok()?,
                ppix2_suite:                pr::suites::PPix2::new().ok()?,
                video_segment_suite:        pr::suites::VideoSegment::new().ok()?,
                gpu_info: filter.gpu_info,
            },
            instance, params, size, in_use: false, settled: false
        })
    }
    fn text(&self, node: i32, property: pr::Property) -> String {
        match self.suite.node_property(node, property) { Ok(pr::PropertyData::String(x)) => x, _ => String::new() }
    }
    fn look_under(&mut self, node: i32, time: i64, distance: f64, depth: u32, found: &mut Vec<Upcoming>) {
        if depth > 6 || found.len() >= 64 { return; }
        let mut effects = Vec::new();
        for i in 0..self.suite.node_operator_count(node).unwrap_or(0).min(64) {
            let Ok(op) = self.suite.acquire_operator_node_id(node, i) else { continue };
            if self.text(op, pr::Property::Effect_FilterMatchName).to_lowercase().contains("gyroflow") { effects.push(op); } else { let _ = self.suite.release_video_node_id(op); }
        }
        for i in 0..self.suite.node_input_count(node).unwrap_or(0).min(64) {
            let Ok((offset, input)) = self.suite.acquire_input_node_id(node, i) else { continue };
            self.look_under(input, time + offset, distance, depth + 1, found);
            let _ = self.suite.release_video_node_id(input);
        }
        self.look_at(&effects, node, time, distance, found);
        for op in effects { let _ = self.suite.release_video_node_id(op); }
    }
    /// The effects `effects` of the clip `clip`
    fn look_at(&mut self, effects: &[i32], clip: i32, time: i64, distance: f64, found: &mut Vec<Upcoming>) {
        if effects.is_empty() { return; }
        let Ok((_, input)) = self.suite.acquire_input_node_id(clip, 0) else { return };
        let media = self.text(input, pr::Property::Media_InstanceString);
        for op in effects {
            if media.is_empty() { break; }
            match self.settings(*op, clip, input, &media, time) {
                Settings::InUse => self.in_use = true,
                Settings::Unknown => found.push(Upcoming { media: media.clone(), spec: None, distance }),
                // One in use isn't kept in memory for it
                Settings::Known(spec) => found.push(Upcoming { media: media.clone(), spec: Some(*spec), distance: if self.settled { distance.max(preload::NEAR + 1.0) } else { distance } }),
            }
        }
        let _ = self.suite.release_video_node_id(input);
    }
    /// What the effect `op` of the clip `clip` will be set up with at its first render
    fn settings(&mut self, op: i32, clip: i32, media_node: i32, media: &str, time: i64) -> Settings {
        let Ok(pr::PropertyData::Binary(bytes)) = self.suite.node_property(op, pr::Property::Effect_FilterOpaqueData) else { return Settings::Unknown };
        if bytes.len() <= 2 { return Settings::Unknown; }
        let (version, saved) = (u16::from_le_bytes([bytes[0], bytes[1]]), &bytes[2..]);
        let live = match self.suite.node_property(op, pr::Property::Effect_RuntimeInstanceID) {
            Ok(pr::PropertyData::UInt32(id)) => CrossThreadInstance { id: sequence_data::saved_id(saved).unwrap_or_default() }.found_for(EffectKey::Filter(id)).and_then(|x| x.get()),
            _ => None
        };
        let (mut stored, base) = match live {
            Some(inst) => {
                // Rendered already, or being rendered now
                let Some(inst) = inst.try_read() else { return Settings::InUse };
                if !self.settled && inst.gyroflow.as_ref().is_some_and(|x| !x.managers.is_empty()) { return Settings::InUse; }
                let Some(stored) = inst.stored.try_read().map(|x| x.clone()) else { return Settings::InUse };
                (stored, inst.gyroflow.clone())
            }
            None => match sequence_data::decode(version, saved) {
                Ok((_, inst)) => (inst.stored.read().clone(), inst.gyroflow),
                Err(_) => return Settings::Unknown
            }
        };
        let mut base = base.unwrap_or_else(|| CrossThreadInstance::new_base_instance(&mut stored.instance_id));
        if stored.media_file_path.is_empty() {
            // Found out by the thread that prepares it: there may be a project next to the video
            stored.pending_params_str.insert(Params::ProjectPath, String::new());
            let anamorphic = match (self.suite.node_property(media_node, pr::Property::Media_StreamPixelAspectRatioNum), self.suite.node_property(media_node, pr::Property::Media_StreamPixelAspectRatioDen)) {
                (Ok(pr::PropertyData::Int32(num)), Ok(pr::PropertyData::Int32(den))) if den != 0 => ((num as f64 / den as f64) * 100.0).round() != 100.0,
                _ => false
            };
            stored.on_clip(self.size, anamorphic, true);
        } else if !stored.has_media(media) {
            return Settings::Unknown; // moved, or on another clip than the one it was put on: the render finds out
        }
        stored.detected_rotation = motion_rotation(&self.filter, clip, time).unwrap_or(0.0);
        self.instance.inNodeID = op;
        self.params.inClipTime = time;
        let params = ParamHandler { inner: ParamsInner::Premiere((&self.filter, pr::RenderParams::from_raw(&*self.params))), stored: Arc::new(RwLock::new(stored)) };
        if params.get_bool(Params::StabilizationSpeedRamp).unwrap_or_default() {
            let was = params.stored.read().speed_checksum;
            if let Some((speed_per_frame, checksum)) = speed_of_clip(&self.filter, clip, media_node, was) {
                let mut stored = params.stored.write();
                stored.speed_per_frame = speed_per_frame;
                stored.speed_checksum = checksum;
            }
        }
        base.timeline_size = GyroflowPluginBase::rotated_size(self.size, params.host_rotation());
        Settings::Known(Box::new(SpecInput::new(&base, &params, self.size)))
    }
}
enum Settings { InUse, Unknown, Known(Box<SpecInput>) }
