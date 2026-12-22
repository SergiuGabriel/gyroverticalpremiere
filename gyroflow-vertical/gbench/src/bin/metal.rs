//! The plugin's way from a clip to Metal buffers as Premiere gives them, without Premiere: straight from buffer to buffer
//! (`Direct` in gpu/wgpu.rs) against the way through textures, and the times
#[cfg(target_os = "macos")] #[path = "../shared/common.rs"] mod common;
#[cfg(target_os = "macos")] #[path = "../shared/gpucases.rs"] mod gpucases;
#[cfg(target_os = "macos")] #[path = "../shared/defaults.rs"] mod defaults;
#[cfg(not(target_os = "macos"))] fn main() { }
#[cfg(target_os = "macos")]
fn main() {
    use gyroflow_plugin_base::{ self as base, GyroflowPluginBaseInstance, gyroflow_core };
    use gyroflow_core::gpu::{ Buffers, BufferDescription, BufferSource, wgpu::WgpuWrapper };
    use gyroflow_core::stabilization::{ PixelType, RGBAf, RGBAf16 };
    use objc2::{ rc::Retained, runtime::ProtocolObject };
    use objc2_metal::*;
    use std::time::Instant;
    type Buf = Retained<ProtocolObject<dyn MTLBuffer>>;
    if std::env::var("LOG").is_ok() { common::start_log(); }
    unsafe { std::env::set_var("NO_OPENCL", "1"); }
    let args: Vec<String> = std::env::args().skip(1).collect(); // clip, width, height, ...
    gyroflow_core::gpu::initialize_contexts();
    println!("{:?}", WgpuWrapper::list_devices());
    let dev = MTLCreateSystemDefaultDevice().unwrap();
    let queue = dev.newCommandQueue().unwrap();
    let queue_ptr = Retained::as_ptr(&queue) as *mut std::ffi::c_void;
    let new_buf = |n: usize| -> Buf { dev.newBufferWithLength_options(n, MTLResourceOptions::StorageModeShared).unwrap() };
    let finish = || { let cb = queue.commandBuffer().unwrap(); cb.commit(); cb.waitUntilCompleted(); };
    let direct = |on: bool| unsafe { if on { std::env::remove_var("GYROFLOW_NO_DIRECT") } else { std::env::set_var("GYROFLOW_NO_DIRECT", "1") } };
    fn half(x: f32) -> u16 { half::f16::from_f32(x).to_bits() }
    let fill = |b: &Buf, src: &[f32], w: usize, h: usize, stride: usize, bits: usize| unsafe {
        let p = b.contents().as_ptr() as *mut u8;
        for y in 0..h { for x in 0..w * 4 { let v = src[y * w * 4 + x]; if bits == 32 { *(p.add(y * stride) as *mut f32).add(x) = v; } else { *(p.add(y * stride) as *mut u16).add(x) = half(v); } } }
    };
    let read = |b: &Buf, w: usize, h: usize, stride: usize, bits: usize| -> Vec<f32> { unsafe {
        let p = b.contents().as_ptr() as *const u8; let mut o = vec![0f32; w * h * 4];
        for y in 0..h { for x in 0..w * 4 { o[y * w * 4 + x] = if bits == 32 { *(p.add(y * stride) as *const f32).add(x) } else { half::f16::from_bits(*(p.add(y * stride) as *const u16).add(x)).to_f32() }; } }
        o
    } };
    let compare = |a: &[f32], b: &[f32]| -> String {
        let (mut mx, mut any, mut big, mut s, n) = (0f64, 0usize, 0usize, 0f64, a.len() / 4);
        for i in 0..n { let mut d = 0f64; for k in 0..4 { let e = (a[i * 4 + k] as f64 - b[i * 4 + k] as f64).abs(); let e = if e.is_finite() { e } else { 1e9 }; d = d.max(e); s += e * e; } mx = mx.max(d); if d > 1e-3 { any += 1; } if d > 0.02 { big += 1; } }
        format!("rms {:.1e}, max {:.3}, over 1e-3 {:.3}%, over 0.02 {:.4}%, mean {:.3}", (s / (n * 4) as f64).sqrt(), mx, any as f64 * 100.0 / n as f64, big as f64 * 100.0 / n as f64, b.iter().map(|x| *x as f64).sum::<f64>() / b.len() as f64)
    };

    for clip in args.chunks(3) {
        let path = &clip[0]; let (w, h): (usize, usize) = (clip[1].parse().unwrap(), clip[2].parse().unwrap());
        println!("\n===== {}", path.rsplit('/').next().unwrap());
        // the plugin's own way: the clip loaded, computed, and frames rendered one after another
        for turned in [0.0, -90.0] {
            let cache = base::parking_lot::Mutex::new(base::lru::LruCache::new(std::num::NonZeroUsize::new(8).unwrap()));
            let mut inst = GyroflowPluginBaseInstance::default(); inst.reload_values_from_project = false;
            let mut params = defaults::defaults(path, (w, h), "m"); let t = Instant::now();
            base::GyroflowPluginParams::set_f64(&mut params, serde_json::from_value(serde_json::Value::String("SequenceRotation".into())).unwrap(), turned).unwrap();
            let stab = inst.stab_manager(&mut params, &cache, (w, h), false).unwrap();
            let load = t.elapsed().as_secs_f64() * 1e3; let (iw, ih) = stab.params.read().size; let fps = stab.params.read().fps;
            println!("{w}x{h}, turned {turned} in the sequence: load and compute {load:.0} ms, clip {iw}x{ih}, {fps:.2} fps");
            let src = gpucases::scene(iw, ih); let mut outs: Vec<(String, Vec<f32>)> = Vec::new();
            for bits in [32usize, 16] { for on in [false, true] {
                direct(on); let px = bits / 2; let (si, so) = (iw * px, w * px); let (a, b) = (new_buf(si * ih), new_buf(so * h)); fill(&a, &src, iw, ih, si, bits);
                let one = |f: usize| {
                    let mut buffers = Buffers {
                        input:  BufferDescription { size: (iw, ih, si), rect: None, data: BufferSource::MetalBuffer { buffer: Retained::as_ptr(&a) as *mut _, command_queue: queue_ptr }, rotation: Some(0.0), texture_copy: true },
                        output: BufferDescription { size: (w, h, so), rect: None, data: BufferSource::MetalBuffer { buffer: Retained::as_ptr(&b) as *mut _, command_queue: std::ptr::null_mut() }, rotation: None, texture_copy: true }
                    };
                    let ts = (f as f64 * 1e6 / fps).round() as i64;
                    let r = if bits == 32 { stab.process_pixels::<RGBAf>(ts, None, &mut buffers) } else { stab.process_pixels::<RGBAf16>(ts, None, &mut buffers) };
                    if let Err(e) = r { println!("  ERROR {e:?}"); }
                };
                one(100); finish();
                let t = Instant::now(); let mut cpu = 0.0; for f in 0..60 { let c = Instant::now(); one(101 + f); cpu += c.elapsed().as_secs_f64() * 1e3; } finish();
                println!("  {bits} bits, {}: {:.2} ms a frame, {:.2} ms of the CPU", if on { "direct" } else { "through textures" }, t.elapsed().as_secs_f64() * 1e3 / 60.0, cpu / 60.0);
                one(200); finish(); outs.push((format!("{bits}"), read(&b, w, h, so, bits)));
            } }
            println!("  direct against textures, 32: {}", compare(&outs[0].1, &outs[1].1)); println!("  direct against textures, 16: {}", compare(&outs[2].1, &outs[3].1)); println!("  16 against 32: {}", compare(&outs[1].1, &outs[3].1));
        }
        // every case of the kernel, in 32 bits, with rows longer than the frame
        if (w, h) != (1920, 1080) { continue; }
        let cases = gpucases::cases(path, (1920, 1080), defaults::defaults(path, (1920, 1080), "g"), &[400, 0, 100], true);
        let (iw, ih) = cases[0].input; let src = gpucases::scene(iw, ih); let (si, so) = (iw * 16 + 64 * 3, 1920 * 16 + 16 * 5);
        let (a, b) = (new_buf(si * ih), new_buf(so * 1080)); fill(&a, &src, iw, ih, si, 32); let mut bad = 0;
        for c in &cases {
            let mut r: Vec<Vec<f32>> = Vec::new();
            for on in [false, true] {
                direct(on); unsafe { std::ptr::write_bytes(b.contents().as_ptr() as *mut u8, 0x7f, so * 1080); }
                let mut buffers = Buffers {
                    input:  BufferDescription { size: (iw, ih, si), rect: None, data: BufferSource::MetalBuffer { buffer: Retained::as_ptr(&a) as *mut _, command_queue: queue_ptr }, rotation: None, texture_copy: true },
                    output: BufferDescription { size: (1920, 1080, so), rect: None, data: BufferSource::MetalBuffer { buffer: Retained::as_ptr(&b) as *mut _, command_queue: std::ptr::null_mut() }, rotation: None, texture_copy: true }
                };
                let mut itm = c.itm.clone(); itm.kernel_params.stride = si as i32; itm.kernel_params.output_stride = so as i32;
                match WgpuWrapper::new(&itm.kernel_params, RGBAf::wgpu_format().unwrap(), c.model.clone(), c.digital.clone(), &buffers, 16) {
                    Ok(w) => { if !w.undistort_image(&mut buffers, &itm, &[]) { println!("  {}: not rendered", c.name); } finish(); },
                    Err(e) => println!("  {}: {e:?}", c.name)
                }
                r.push(read(&b, 1920, 1080, so, 32));
            }
            let s = compare(&r[0], &r[1]); let over: f64 = s.split("over 0.02 ").nth(1).and_then(|x| x.split('%').next()).and_then(|x| x.parse().ok()).unwrap_or(100.0);
            if over > 0.06 { bad += 1; } println!("  {}{}: {s}", if over > 0.06 { "!!! " } else { "" }, c.name);
        }
        println!("  {} cases, {bad} different", cases.len());
    }
    println!("GATA");
}
