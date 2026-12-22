#[path = "../shared/common.rs"] mod common;
#[path = "../shared/gpucases.rs"] mod gpucases;
#[path = "../shared/defaults.rs"] mod defaults;
use gyroflow_plugin_base::gyroflow_core::gpu::wgpu::WgpuWrapper;
use std::io::Write;
fn main() {
    unsafe { std::env::set_var("NO_OPENCL", "1"); }
    if std::env::var("LOG").is_ok() { common::start_log(); }
    let a: Vec<String> = std::env::args().skip(1).collect(); // clip, output prefix, [w h], [all]
    println!("{:?}", WgpuWrapper::list_devices()); WgpuWrapper::set_device(0);
    let out = if a.len() > 3 { (a[2].parse().unwrap(), a[3].parse().unwrap()) } else { (1920, 1080) };
    let all = std::env::var("ALL").is_ok();
    let frames: Vec<usize> = std::env::var("FRAMES").unwrap_or("400,0,100,700".into()).split(',').map(|x| x.parse().unwrap()).collect();
    let cases = gpucases::cases(&a[0], out, defaults::defaults(&a[0], out, "gpu"), &frames, all);
    let src = gpucases::scene(cases[0].input.0, cases[0].input.1);
    for (i, c) in cases.iter().enumerate() {
        if let Ok(only) = std::env::var("ONLY") { if !c.name.contains(&only) { continue; } }
        if let Ok(d) = std::env::var("DUMP") { // what the kernel gets, for the harness on the Mac
            fn raw<T>(v: &[T]) -> &[u8] { unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) } }
            std::fs::write(format!("{d}.{i}.params"), raw(std::slice::from_ref(&c.itm.kernel_params))).unwrap();
            std::fs::write(format!("{d}.{i}.matrices"), raw(&c.itm.matrices)).unwrap();
            std::fs::write(format!("{d}.{i}.mesh"), raw(&c.itm.mesh_data)).unwrap();
            continue;
        }
        let t = std::time::Instant::now();
        let o = if std::env::var("CPU").is_ok() { gpucases::render_cpu(c, &src) } else { gpucases::render(c, &src) };
        println!("{i} {} {:.0} ms", c.name, t.elapsed().as_secs_f64() * 1000.0);
        let mut f = std::fs::File::create(format!("{}.{i}.f32", a[1])).unwrap();
        // every third pixel of every second row is plenty
        let (w, h) = c.output;
        let mut v = Vec::with_capacity(w * h * 2);
        for y in (0..h).step_by(2) { for x in (y / 2 % 3..w).step_by(3) { for k in 0..4 { v.extend_from_slice(&o[(y * w + x) * 4 + k].to_le_bytes()); } } }
        f.write_all(&v).unwrap();
    }
    std::fs::write(format!("{}.names", a[1]), cases.iter().map(|c| c.name.clone()).collect::<Vec<_>>().join("\n")).unwrap();
}
