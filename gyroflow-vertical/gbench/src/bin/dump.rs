//! Everything the plugin computes from a clip, into a file, to compare one version with another
#[path = "../shared/common.rs"] mod common;
use common::*;
use gyroflow_core::{ StabilizationManager, filesystem };
use gyroflow_core::stabilization::{ ComputeParams, FrameTransform };
use std::io::{ Seek, SeekFrom, Write };

fn f64s(out: &mut impl Write, name: &str, v: impl Iterator<Item = f64>) { let v: Vec<f64> = v.collect(); writeln!(out, "{name} {}", v.len()).unwrap(); for x in v { writeln!(out, "{x:?}").unwrap(); } }
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let reps: u64 = std::env::args().nth(2).and_then(|x| x.parse().ok()).unwrap_or(1);
    let mut out = std::io::BufWriter::new(std::fs::File::create(std::env::args().nth(3).unwrap()).unwrap());
    let (r, frames) = Repeat::open(&path, reps);
    let mut s = RepeatStream { r: r.clone(), pos: 0 };
    let size = r.len();
    let url = filesystem::path_to_url(&path);
    let mut md = gyroflow_core::util::get_video_metadata(&mut s, size, &url).unwrap();
    if frames > 0 { md.duration_s = frames as f64 * reps as f64 / md.fps; }
    s.seek(SeekFrom::Start(0)).unwrap();
    let stab = StabilizationManager::default();
    writeln!(out, "video metadata {md:?}").unwrap();
    let total = (md.duration_s * md.fps).round() as usize; let fps = md.fps;
    with_reader(&r, || stab.load_video_file(&mut s, size, &url, Some(md), true)).unwrap();
    {
        let g = stab.gyro.read();
        let m = g.file_metadata.read();
        let v = serde_json::to_value(&*m).unwrap();
        for (k, v) in v.as_object().unwrap() {
            match v {
                serde_json::Value::Array(a) => { writeln!(out, "md.{k} [{}]", a.len()).unwrap(); for x in a { writeln!(out, "{x}").unwrap(); } }
                serde_json::Value::Object(a) if a.len() > 20 => { writeln!(out, "md.{k} {{{}}}", a.len()).unwrap(); for (k, x) in a { writeln!(out, "{k}: {x}").unwrap(); } }
                x => writeln!(out, "md.{k} {x}").unwrap(),
            }
        }
    }
    if let Ok(v) = std::env::var("SMOOTH") { stab.smoothing.write().current_mut().set_parameter("smoothness", v.parse().unwrap()); }
    if let Ok(v) = std::env::var("MAXZOOM") { stab.params.write().max_zoom = v.parse::<f64>().ok().filter(|x| *x > 0.0); }
    if std::env::var("HORIZON").is_ok() { stab.set_horizon_lock(100.0, 0.0, false, 0.0, false, 15.0, 200.0, 1.0, 500.0); }
    stab.recompute_smoothness(); stab.recompute_adaptive_zoom(); stab.recompute_undistortion();
    {
        let g = stab.gyro.read();
        f64s(&mut out, "quats.t", g.quaternions.keys().map(|x| *x as f64));
        f64s(&mut out, "quats", g.quaternions.values().flat_map(|q| [q.w, q.i, q.j, q.k]));
        f64s(&mut out, "smoothed", g.smoothed_quaternions.values().flat_map(|q| [q.w, q.i, q.j, q.k]));
        writeln!(out, "max_angles {:?} status {}", g.max_angles, g.smoothing_status).unwrap();
    }
    { let p = stab.params.read(); f64s(&mut out, "fovs", p.fovs.iter().copied()); f64s(&mut out, "minimal_fovs", p.minimal_fovs.iter().copied()); }
    let cp = ComputeParams::from_manager(&stab);
    for f in (0..total).step_by((total / 60).max(1)) {
        let t = FrameTransform::at_timestamp(&cp, f as f64 * 1000.0 / fps, f);
        writeln!(out, "frame {f} fov {:?} min {:?} fl {:?} kernel {:x?}", t.fov, t.minimal_fov, t.focal_length, unsafe { std::slice::from_raw_parts(&t.kernel_params as *const _ as *const u32, std::mem::size_of_val(&t.kernel_params) / 4) }).unwrap();
        f64s(&mut out, "matrices", t.matrices.iter().step_by(97).flatten().map(|x| *x as f64));
        f64s(&mut out, "mesh", t.mesh_data.iter().map(|x| *x as f64));
    }
    eprintln!("peak {} MB", peak_mb());
}
