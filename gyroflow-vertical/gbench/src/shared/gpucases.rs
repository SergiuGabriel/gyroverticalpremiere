//! Frames rendered through wgpu, with the kernel's features one by one: the same pixels are expected of the old kernel and of the new
use gyroflow_plugin_base::{ GyroflowPluginBaseInstance, GyroflowPluginParams, Params, gyroflow_core };
use gyroflow_core::gpu::{ Buffers, BufferDescription, BufferSource, wgpu::WgpuWrapper };
use gyroflow_core::stabilization::{ FrameTransform, KernelParams, PixelType, RGBAf, distortion_models::DistortionModel };
use gyroflow_core::gyro_source::splines::*;

pub fn scene(w: usize, h: usize) -> Vec<f32> {
    let mut o = vec![0f32; w * h * 4];
    let mut r = 12345u32;
    for y in 0..h { for x in 0..w {
        let (fx, fy) = (x as f32, y as f32);
        let p = &mut o[(y * w + x) * 4..][..4];
        r ^= r << 13; r ^= r >> 17; r ^= r << 5;
        let n = (r as f32 / u32::MAX as f32 - 0.5) * 0.05;
        let c = if ((x / 37) + (y / 23)) % 2 == 0 { 0.2 } else { 0.6 };
        p[0] = c + 0.2 * (fx * 0.31 + fy * 0.07).sin() + n;
        p[1] = 0.5 + 0.4 * (fx * 0.013).sin() * (fy * 0.017).cos() + n;
        p[2] = c * 0.5 + 0.3 * ((fx * fx + fy * fy) * 0.0001).sin() - n;
        p[3] = 1.0;
    } }
    o
}
/// A mesh block as the parser makes them, of the positions `warp` gives to the nodes
pub fn block(size: (f64, f64), origin: (f64, f64), crop: (f64, f64), warp: impl Fn(f64, f64) -> (f64, f64)) -> Vec<f64> {
    const N: usize = 9;
    let mut b = vec![819.0, 9.0, 9.0, size.0, size.1, origin.0, origin.1, crop.0, crop.1];
    for j in 0..N { for i in 0..N { let p = warp(i as f64 * size.0 / 8.0, j as f64 * size.1 / 8.0); b.push(p.0); b.push(p.1); } }
    let raw = b[9..].to_vec();
    for axis in 0..2 { for j in 0..N {
        let row = (0..N).map(|i| raw[(j * N + i) * 2 + axis]).collect::<Vec<_>>();
        let mut v = vec![vec![0f64; N]; 7];
        let [a, bb, c, d, alpha, mu, z] = &mut v[..] else { unreachable!() };
        BivariateSpline::cubic_spline_coefficients(&row, 1, 0, size.0, N, a, bb, c, d, alpha, mu, z);
        for x in [a, bb, c, d] { b.extend_from_slice(x); }
    } }
    assert_eq!(b.len(), 819);
    #[cfg(feature = "new")]
    { b = with_patches(&b); }
    b
}
fn bytes<T>(v: &[T]) -> &[u8] { unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) } }

pub struct Case { pub name: String, pub itm: FrameTransform, pub model: DistortionModel, pub digital: Option<DistortionModel>, pub input: (usize, usize), pub output: (usize, usize), pub fmt16: bool }

pub fn render(c: &Case, src: &[f32]) -> Vec<f32> {
    let mut input = bytes(src).to_vec();
    let mut out = vec![0f32; c.output.0 * c.output.1 * 4];
    let mut outb = bytes(&out).to_vec();
    let mut buffers = Buffers {
        input:  BufferDescription { size: (c.input.0, c.input.1, c.input.0 * 16), data: BufferSource::Cpu { buffer: &mut input }, ..Default::default() },
        output: BufferDescription { size: (c.output.0, c.output.1, c.output.0 * 16), data: BufferSource::Cpu { buffer: &mut outb }, ..Default::default() }
    };
    let w = WgpuWrapper::new(&c.itm.kernel_params, RGBAf::wgpu_format().unwrap(), c.model.clone(), c.digital.clone(), &buffers, 16).map_err(|e| format!("{}: {e:?}", c.name)).unwrap();
    assert!(w.undistort_image(&mut buffers, &c.itm, &[]));
    drop(buffers);
    unsafe { std::ptr::copy_nonoverlapping(outb.as_ptr(), out.as_mut_ptr() as *mut u8, outb.len()); }
    out
}

/// The frames of `path`, by the plugin's own way, and then the first with everything the kernel can do turned on in turn
pub fn cases(path: &str, out: (usize, usize), mut params: impl GyroflowPluginParams, frames: &[usize], all: bool) -> Vec<Case> {
    let cache = gyroflow_plugin_base::parking_lot::Mutex::new(gyroflow_plugin_base::lru::LruCache::new(std::num::NonZeroUsize::new(8).unwrap()));
    let mut inst = GyroflowPluginBaseInstance::default();
    inst.reload_values_from_project = false;
    let stab = inst.stab_manager(&mut params, &cache, out, false).unwrap();
    let _ = Params::Fov;
    let size = stab.params.read().size;
    let mut st = stab.stabilization.write();
    st.interpolation = gyroflow_core::stabilization::Interpolation::Lanczos4;
    let mut dummy = [0u8; 16]; let mut dummy2 = [0u8; 16];
    let buffers = Buffers {
        input:  BufferDescription { size: (size.0, size.1, size.0 * 16), data: BufferSource::Cpu { buffer: &mut dummy }, ..Default::default() },
        output: BufferDescription { size: (out.0, out.1, out.0 * 16), data: BufferSource::Cpu { buffer: &mut dummy2 }, ..Default::default() }
    };
    let fps = stab.params.read().fps;
    let gyro = stab.gyro.read();
    let model = DistortionModel::from_name(gyro.file_metadata.read().lens_profile.as_ref().and_then(|x| x.get("distortion_model")).and_then(|x| x.as_str()).unwrap_or("sony"));
    let get = |f: usize| st.get_frame_transform_at::<RGBAf>((f as f64 * 1e6 / fps).round() as i64, Some(f), &buffers);
    let mut list = Vec::new();
    let mut add = |name: &str, itm: FrameTransform, model: &DistortionModel, digital: Option<&DistortionModel>| {
        list.push(Case { name: name.into(), itm, model: model.clone(), digital: digital.cloned(), input: size, output: out, fmt16: false });
    };
    for &f in frames { add(&format!("frame {f}"), get(f), &model, None); }
    if !all { return list; }
    let f0 = frames[0];
    let with = |g: &dyn Fn(&mut KernelParams)| { let mut t = get(f0); g(&mut t.kernel_params); t };
    for (n, i) in [("bilinear", 2), ("bicubic", 4), ("EWA", 11)] { add(n, with(&|k| { k.interpolation = i; if i > 8 { k.ewa_coeffs_p = [0.8739, 0.0, -2.0, 1.1]; k.ewa_coeffs_q = [1.7, -2.6, 1.3, -0.2]; } }), &model, None); }
    for m in 1..4 { add(&format!("background {m}"), with(&|k| { k.background_mode = m; k.background_margin = 0.1; k.background_margin_feather = 0.05; k.fov *= 1.35; k.background = [0.1, 0.2, 0.3, 1.0]; }), &model, None); }
    add("zoomed out", with(&|k| { k.fov *= 1.6; k.background = [0.1, 0.2, 0.3, 1.0]; }), &model, None);
    for a in [0.0, 0.35, 0.8] { add(&format!("lens correction {a}"), with(&|k| k.lens_correction_amount = a), &model, None); }
    for p in 1..5 { add(&format!("projection {p}"), with(&|k| k.output_projection = p), &model, None); }
    add("projection 2, half corrected", with(&|k| { k.output_projection = 2; k.lens_correction_amount = 0.5; }), &model, None);
    add("under water", with(&|k| { k.flags |= 2048; k.light_refraction_coefficient = 1.33; }), &model, None);
    for r in [90.0, -90.0, 180.0, 3.0] { add(&format!("input rotation {r}"), with(&|k| k.input_rotation = r), &model, None); }
    add("source and output rects", with(&|k| { k.flags |= 32 | 64; k.source_rect = [40, 30, size.0 as i32 - 100, size.1 as i32 - 70]; k.output_rect = [64, 20, out.0 as i32 - 128, out.1 as i32 - 40]; }), &model, None);
    add("stretch", with(&|k| { k.input_horizontal_stretch = 1.33; k.input_vertical_stretch = 0.9; }), &model, None);
    add("framebuffer inverted", with(&|k| k.flags |= 128), &model, None);
    add("horizontal rolling shutter", { let mut t = with(&|k| k.flags |= 16); let (w, h) = (size.0, t.matrices.len()); t.matrices = (0..w).map(|x| t.matrices[x * h / w]).collect(); t.kernel_params.matrix_count = w as i32; t }, &model, None);
    add("one matrix", { let mut t = with(&|k| k.matrix_count = 1); t.matrices.truncate(1); t }, &model, None);
    add("sensor shift and breathing", { let mut t = with(&|k| k.flags |= 256); for (i, m) in t.matrices.iter_mut().enumerate() { let s = (i as f32 * 0.004).sin(); m[9] = 6.0 * s; m[10] = -4.0 * s; m[11] = 0.004 * s; m[12] = 1.5; m[13] = -s; m[14] = 1.0 + 0.01 * s; } t }, &model, None);
    // Meshes: a small warp, a large one with the camera's own to refine against, and the focal plane's bands
    let (mw, mh) = (size.0 as f64, size.1 as f64);
    let ms = (mw * 1.1, mh * 1.1); let origin = (mw * 0.05, mh * 0.05);
    for (n, amp, refine, bands) in [("mesh", 4.0, false, false), ("mesh refined", 60.0, true, false), ("mesh and focal plane", 9.0, false, true), ("focal plane alone", 0.0, false, true), ("mesh refined and focal plane", 40.0, true, true)] {
        let warp = |s: f64| move |x: f64, y: f64| (x + s * amp * (y / mh * 5.0 + x / mw * 2.0).sin(), y + s * amp * 0.7 * (x / mw * 6.0).cos());
        let mut buf = if amp > 0.0 { block(ms, origin, (mw, mh), warp(1.0)) } else { vec![9.0, 0.0, 0.0, ms.0, ms.1, origin.0, origin.1, mw, mh] };
        if bands { buf.extend([8.0, 0.0, mh * 1.1 / 8.0, 0.0]); for j in 0..8 { buf.extend([0.01 * ((j * 3) as f64).sin(), 0.006 * ((j * 5) as f64).cos()]); } } else { buf.extend([0.0; 4]); }
        if refine { buf.extend(block(ms, origin, (mw, mh), warp(-1.0))); } else { buf.push(0.0); }
        let mut t = with(&|k| { k.flags &= !(512 | 1024); if amp > 0.0 { k.flags |= 512; } if bands { k.flags |= 1024; } });
        t.mesh_data = buf.iter().map(|x| *x as f32).collect();
        add(n, t, &model, None);
    }
    // The other lenses
    for (m, k) in [
        ("opencv_fisheye", vec![0.045, 0.012, -0.006, 0.0012]), ("opencv_standard", vec![-0.21, 0.05, 0.0007, -0.0005, 0.002, 0.01, 0.0, 0.0, 0.0003, 0.0, -0.0002, 0.0]),
        ("poly3", vec![-0.05]), ("poly5", vec![-0.04, 0.01]), ("ptlens", vec![0.01, -0.03, 0.02]),
        ("insta360", vec![-0.1, 0.05, 0.01, 0.0004, -0.0003, 0.6]), ("insta360_v6", vec![-0.1, 0.05, 0.01, 0.0, 0.0, 0.0002, 0.0001, 0.0, 0.0, 0.0002, 0.0001, 0.0, 0.0, 0.6]),
        ("generic_polynomial", vec![1.0, 0.0, 0.02, 0.0, 0.01]), ("gopro", vec![0.0, 1.1, 0.0, 0.05, 0.0, 0.0, 0.0])
    ] {
        let dm = DistortionModel::from_name(m);
        for a in [1.0f32, 0.4] {
            let mut t = with(&|p| { p.k = [0.0; 24]; for (i, v) in k.iter().enumerate() { p.k[i] = *v; } p.lens_correction_amount = a; p.field_limit = 1.4; });
            t.kernel_params.flags &= !(512 | 1024 | 256);
            add(&format!("{m} ({}) {a}", dm.id()), t, &dm, None);
        }
    }
    for d in ["gopro_superview", "gopro6_superview", "gopro_hyperview", "digital_stretch"] {
        let dm = DistortionModel::from_name(d);
        for a in [1.0f32, 0.5] {
            let mut t = with(&|p| { p.flags |= 2; p.lens_correction_amount = a; p.digital_lens_params[0] = 1.2; p.digital_lens_params[1] = 0.95; });
            t.kernel_params.flags &= !(512 | 1024);
            add(&format!("digital {d} ({}) {a}", dm.id()), t, &model, Some(&dm));
        }
    }
    list
}

/// The same by the processor
pub fn render_cpu(c: &Case, src: &[f32]) -> Vec<f32> {
    let mut input = bytes(src).to_vec();
    let out = vec![0f32; c.output.0 * c.output.1 * 4];
    let mut outb = bytes(&out).to_vec();
    let mut buffers = Buffers {
        input:  BufferDescription { size: (c.input.0, c.input.1, c.input.0 * 16), data: BufferSource::Cpu { buffer: &mut input }, ..Default::default() },
        output: BufferDescription { size: (c.output.0, c.output.1, c.output.0 * 16), data: BufferSource::Cpu { buffer: &mut outb }, ..Default::default() }
    };
    assert!(gyroflow_core::stabilization::Stabilization::undistort_image_cpu::<8, RGBAf>(&mut buffers, &c.itm.kernel_params, &c.model, c.digital.as_ref(), &c.itm.matrices, &[], &c.itm.mesh_data));
    drop(buffers);
    let mut out = out;
    unsafe { std::ptr::copy_nonoverlapping(outb.as_ptr(), out.as_mut_ptr() as *mut u8, outb.len()); }
    out
}
