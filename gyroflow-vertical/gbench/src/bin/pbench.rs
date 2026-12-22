//! The plugin's own way with a clip: what a render does the first time it sees it, and per frame after that
#[path = "../shared/common.rs"] mod common;
use gyroflow_plugin_base::{ self as base, preload::SnapshotParams, GyroflowPluginBaseInstance, GyroflowPluginParams, Params, gyroflow_core };
use gyroflow_core::stabilization::{ ComputeParams, FrameTransform };
use std::{ io::Write, sync::Arc, time::Instant };
#[global_allocator] static ALLOC: common::Counting = common::Counting;

fn param(name: &str) -> Params { serde_json::from_value(serde_json::Value::String(name.into())).unwrap() }
fn defaults(path: &str, size: (usize, usize), id: &str) -> SnapshotParams {
    let env = |n: &str, v: f64| std::env::var(n).ok().and_then(|x| x.parse().ok()).unwrap_or(v);
    let mut p = SnapshotParams::default();
    for (n, v) in [("Fov", 1.0), ("Smoothness", env("SMOOTH", 50.0)), ("ZoomLimit", env("MAXZOOM", 130.0)), ("LensCorrectionStrength", env("LENS", 100.0)), ("HorizonLockAmount", env("HORIZON", 0.0)), ("HorizonLockRoll", 0.0),
        ("AdditionalPitch", 0.0), ("AdditionalYaw", 0.0), ("Rotation", 0.0), ("InputRotation", 0.0), ("VideoSpeed", 100.0), ("OutputWidth", size.0 as f64), ("OutputHeight", size.1 as f64), ("FusionStartFrame", 0.0), ("SequenceRotation", 0.0)] { p.set_f64(param(n), v).unwrap(); }
    for (n, v) in [("DisableStretch", false), ("UseGyroflowsKeyframes", false), ("StabilizationSpeedRamp", true), ("ToggleOverview", false), ("DontDrawOutside", false), ("IncludeProjectData", false)] { p.set_bool(param(n), v).unwrap(); }
    for (n, v) in [("IntegrationMethod", 2), ("Interpolation", 0)] { p.set_i32(param(n), v).unwrap(); }
    for (n, v) in [("InstanceId", id), ("ProjectPath", path), ("ProjectData", ""), ("EmbeddedLensProfile", ""), ("EmbeddedPreset", ""), ("LoadedProject", ""), ("LoadedPreset", ""), ("LoadedLens", ""), ("Status", "")] { p.set_string(param(n), v).unwrap(); }
    p
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if std::env::var("LOG").is_ok() { common::start_log(); }
    let size = if std::env::var("VERTICAL").is_ok() { (1080, 1920) } else { (1920, 1080) };
    let cache = base::parking_lot::Mutex::new(base::lru::LruCache::new(std::num::NonZeroUsize::new(8).unwrap()));
    let mut keep = Vec::new();
    for (i, path) in args.iter().enumerate() {
        for again in 0..2 {
            let mut inst = GyroflowPluginBaseInstance::default();
            inst.reload_values_from_project = false; // the settings are the ones given
            let mut params = defaults(path, size, &format!("{i}-{again}"));
            let t = Instant::now();
            let stab = inst.stab_manager(&mut params, &cache, size, false).unwrap();
            println!("{} {}: {:.1} ms, live {} MB, peak {} MB | {}", path.rsplit('/').next().unwrap(), if again == 0 { "first" } else { "another piece" }, t.elapsed().as_secs_f64() * 1000.0, common::live_mb(), common::peak_mb(), base::preload::take_notes().join("; "));
            if again == 0 {
                let cp = ComputeParams::from_manager(&stab);
                let n = 300.min(cp.frame_count);
                let t = Instant::now();
                let mut sum = 0.0;
                for f in 0..n { sum += FrameTransform::at_timestamp(&cp, cp.timestamp_at_frame(f as i32), f).fov; }
                println!("   per frame: {:.3} ms ({sum:.3})", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
                if let Ok(out) = std::env::var("OUT") {
                    let mut o = std::io::BufWriter::new(std::fs::File::create(format!("{out}.{i}")).unwrap());
                    let g = stab.gyro.read();
                    for (name, q) in [("quats", &g.quaternions), ("smoothed", &g.smoothed_quaternions)] {
                        writeln!(o, "{name} {}", q.len()).unwrap();
                        for (t, q) in q.iter() { writeln!(o, "{t} {:?} {:?} {:?} {:?}", q.w, q.i, q.j, q.k).unwrap(); }
                    }
                    writeln!(o, "max_angles {:?}", g.max_angles).unwrap();
                    let p = stab.params.read();
                    for (name, v) in [("fovs", &p.fovs), ("minimal_fovs", &p.minimal_fovs)] { writeln!(o, "{name} {}", v.len()).unwrap(); for x in v.iter() { writeln!(o, "{x:?}").unwrap(); } }
                    for f in (0..cp.frame_count).step_by((cp.frame_count / 40).max(1)) {
                        let t = FrameTransform::at_timestamp(&cp, cp.timestamp_at_frame(f as i32), f);
                        writeln!(o, "frame {f} {:?} {:?}", t.fov, t.minimal_fov).unwrap();
                        for m in t.matrices.iter().step_by(97) { for x in m { writeln!(o, "{x:?}").unwrap(); } }
                    }
                }
            }
            keep.push((inst, stab as Arc<_>));
        }
    }
}
