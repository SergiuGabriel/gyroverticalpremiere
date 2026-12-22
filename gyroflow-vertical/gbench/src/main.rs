#[path = "shared/common.rs"] mod common;
use common::*;
#[global_allocator] static ALLOC: Counting = Counting;
use gyroflow_core::{ StabilizationManager, filesystem };
use std::io::{ Seek, SeekFrom };
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let reps: u64 = std::env::args().nth(2).and_then(|x| x.parse().ok()).unwrap_or(1);
    if std::env::var("LOG").is_ok() { start_log(); }
    let (r, frames) = Repeat::open(&path, reps);
    let mut s = RepeatStream { r: r.clone(), pos: 0 };
    let size = r.len();
    let url = filesystem::path_to_url(&path);
    let mut md = gyroflow_core::util::get_video_metadata(&mut s, size, &url).unwrap();
    if frames > 0 { md.duration_s = frames as f64 * reps as f64 / md.fps; }
    s.seek(SeekFrom::Start(0)).unwrap();
    println!("{} frames, {:.1} min, {:.2} GB", (md.duration_s * md.fps).round(), md.duration_s / 60.0, size as f64 / 1e9);
    println!("video metadata: {:.3} GB in {} reads", r.read_bytes.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9, r.reads.load(std::sync::atomic::Ordering::Relaxed));
    r.read_bytes.store(0, std::sync::atomic::Ordering::Relaxed); r.reads.store(0, std::sync::atomic::Ordering::Relaxed);
    let t = Instant::now();
    let stab = StabilizationManager::default();
    with_reader(&r, || stab.load_video_file(&mut s, size, &url, Some(md), true)).unwrap();
    println!("load {:.1} ms, {:.3} GB read in {} reads, peak {} MB", t.elapsed().as_secs_f64() * 1000.0, r.read_bytes.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9, r.reads.load(std::sync::atomic::Ordering::Relaxed), peak_mb());
    {
        let g = stab.gyro.read();
        let m = g.file_metadata.read();
        println!("source {:?} imu {} quats {} lens_params {} lens_positions {} pf_offsets {}", m.detected_source, m.raw_imu.len(), g.quaternions.len(), m.lens_params.len(), m.lens_positions.len(), m.per_frame_time_offsets.len());
    }
    if let Ok(v) = std::env::var("SMOOTH") { stab.smoothing.write().current_mut().set_parameter("smoothness", v.parse().unwrap()); }
    if let Ok(v) = std::env::var("MAXZOOM") { stab.params.write().max_zoom = v.parse::<f64>().ok().filter(|x| *x > 0.0); }
    if std::env::var("HORIZON").is_ok() { stab.set_horizon_lock(100.0, 0.0, false, 0.0, false, 15.0, 200.0, 1.0, 500.0); }
    let t = Instant::now(); stab.recompute_smoothness(); println!("smoothness {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now(); stab.recompute_adaptive_zoom(); println!("zoom {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now(); stab.recompute_undistortion(); println!("undistortion {:.1} ms, peak {} MB", t.elapsed().as_secs_f64() * 1000.0, peak_mb());
}
