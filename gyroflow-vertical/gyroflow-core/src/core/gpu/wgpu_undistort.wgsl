// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2021-2022 Adrian <adrian.eddy at gmail>

@id(100) override interpolation:      u32 = 8u;
@id(101) override pix_element_count:  i32 = 0;
@id(102) override bytes_per_pixel:    i32 = 0;
@id(103) override flags:              i32 = 0;

struct KernelParams {
    width:             i32, // 4
    height:            i32, // 8
    stride:            i32, // 12
    output_width:      i32, // 16
    output_height:     i32, // 4
    output_stride:     i32, // 8
    matrix_count:      i32, // 12 - for rolling shutter correction. 1 = no correction, only main matrix
    interpolation:     i32, // 16
    background_mode:   i32, // 4
    flags:             i32, // 8
    bytes_per_pixel:   i32, // 12
    pix_element_count: i32, // 16
    background:    vec4<f32>, // 16
    f:             vec2<f32>, // 8 - focal length in pixels
    c:             vec2<f32>, // 16 - lens center
    k:  array<vec4<f32>, 6>, // 16 x 6 - distortion coefficients (`params.k1` .. `params.k6` in the lens models' functions)
    fov:           f32, // 4
    field_limit:   f32, // 8 - the largest ray angle the lens model can be asked for, in radians
    lens_correction_amount:   f32, // 12
    input_vertical_stretch:   f32, // 16
    input_horizontal_stretch: f32, // 4
    background_margin:        f32, // 8
    background_margin_feather:f32, // 12
    canvas_scale:             f32, // 16
    input_rotation:           f32, // 4
    output_rotation:          f32, // 8
    translation2d:      vec2<f32>, // 16
    translation3d:      vec4<f32>, // 16
    source_rect:        vec4<i32>, // 16 - x, y, w, h
    output_rect:        vec4<i32>, // 16 - x, y, w, h
    digital_lens_params:array<vec4<f32>, 4>, // 16,16,16,16
    safe_area_rect:     vec4<f32>, // 16
    max_pixel_value:          f32, // 4
    distortion_model:         i32, // 8
    digital_lens:             i32, // 12
    pixel_value_limit:        f32, // 16
    light_refraction_coefficient: f32, // 4
    plane_index:              i32, // 8
    output_projection:        i32, // 12
    reserved2:                f32, // 16
    ewa_coeffs_p:             vec4<f32>, // 16
    ewa_coeffs_q:             vec4<f32>, // 16
}

@group(0) @binding(0) @fragment var<uniform> params: KernelParams;
// afterwedd: the module is compiled without wgpu's bounds checks (`WgpuWrapper::new`), so nothing here may read past the
// end of a buffer. The buffers are read four values at a time
@group(0) @binding(1) @fragment var<storage, read> matrices: array<vec4<f32>>; // four per row
@group(0) @binding(2) @fragment var<storage, read> coeffs: array<vec4<f32>>;
@group(0) @binding(3) @fragment var<storage, read> mesh_data: array<vec4<f32>>;
@group(0) @binding(4) @fragment var<storage, read> drawing: array<u32>;
// {texture_input}
@group(0) @binding(5) @fragment var input_texture: texture_2d<SCALAR>;
// {/texture_input}
// {buffer_input}
@group(0) @binding(5) @fragment var<storage, read> input_buffer: array<SCALAR>;
@group(0) @binding(6) @fragment var<storage, read_write> output_buffer: array<SCALAR>;
// {/buffer_input}

LENS_MODEL_FUNCTIONS;

const INTER_BITS: u32 = 5u;
const INTER_TAB_SIZE: i32 = 32; // (1u << INTER_BITS);

fn coeff(i: i32) -> f32 { return coeffs[i >> 2u][i & 3]; }
fn mesh(i: i32) -> f32 { return mesh_data[i >> 2u][i & 3]; }

fn draw_pixel(in_pix: vec4<f32>, x: u32, y: u32, isInput: bool) -> vec4<f32> {
    if (!bool(flags & 8)) { // Drawing not enabled
        return in_pix;
    }

    let width = max(params.width, params.output_width);

    let pos_byte = u32(round(floor(f32(y) / params.canvas_scale) * (f32(width) / params.canvas_scale) + floor(f32(x) / params.canvas_scale)));
    let pos_u32 = pos_byte / 4u;
    let u32_offset = pos_byte - (pos_u32 * 4u);
    let data = (drawing[pos_u32] >> ((u32_offset) * 8u)) & 0xFFu;
    var pix = in_pix;
    if (data > 0u) {
        let color = (data & 0xF8u) >> 3u;
        let alpha = (data & 0x06u) >> 1u;
        let stage = data & 1u;
        if (((stage == 0u && isInput) || (stage == 1u && !isInput)) && color < 11u) {
            let colorf = coeffs[112u + color] * params.max_pixel_value;
            let alphaf = coeffs[123u][alpha];
            pix = colorf * alphaf + pix * (1.0 - alphaf);
            pix.w = colorf.w;
        }
    }
    return pix;
}
fn draw_safe_area(in_pix: vec4<f32>, x: f32, y: f32) -> vec4<f32> {
    var pix = in_pix;
    let isSafeArea = x >= params.safe_area_rect.x && x <= params.safe_area_rect.z &&
                     y >= params.safe_area_rect.y && y <= params.safe_area_rect.w;
    if (!isSafeArea) {
        pix.x *= 0.5;
        pix.y *= 0.5;
        pix.z *= 0.5;
        let isBorder = x > params.safe_area_rect.x - 5.0 && x < params.safe_area_rect.z + 5.0 &&
                       y > params.safe_area_rect.y - 5.0 && y < params.safe_area_rect.w + 5.0;
        if (isBorder) {
            pix.x *= 0.5;
            pix.y *= 0.5;
            pix.z *= 0.5;
        }
    }
    return pix;
}

// From 0-255(JPEG/Full) to 16-235(MPEG/Limited)
fn remap_colorrange(px: vec4<f32>, isY: bool) -> vec4<f32> {
    if (isY) { return ((16.0 / 255.0) * params.max_pixel_value) + (px * 0.85882352); } // (235 - 16) / 255
    else     { return ((16.0 / 255.0) * params.max_pixel_value) + (px * 0.87843137); } // (240 - 16) / 255
}
fn map_coord(x: f32, in_min: f32, in_max: f32, out_min: f32, out_max: f32) -> f32 {
    return (x - in_min) * (out_max - out_min) / (in_max - in_min) + out_min;
}

fn read_input_at(uv: vec2<i32>) -> vec4<f32> {
    // {texture_input}
    return vec4<f32>(textureLoad(input_texture, uv, 0));
    // {/texture_input}
    // {buffer_input}
    let stride_px = params.stride / (bytes_per_pixel / pix_element_count);
    let buffer_pos = u32((uv.y * stride_px) + uv.x * pix_element_count);
    return vec4<f32>(
        f32(input_buffer[buffer_pos + 0u]),
        f32(input_buffer[buffer_pos + 1u]),
        f32(input_buffer[buffer_pos + 2u]),
        f32(input_buffer[buffer_pos + 3u])
    );
    // {/buffer_input}
}

fn rotate_point(pos: vec2<f32>, angle: f32, origin: vec2<f32>, origin2: vec2<f32>) -> vec2<f32> {
     return vec2<f32>(cos(angle) * (pos.x - origin.x) - sin(angle) * (pos.y - origin.y) + origin2.x,
                      sin(angle) * (pos.x - origin.x) + cos(angle) * (pos.y - origin.y) + origin2.y);
}

////////////////////////////// EWA (Elliptical Weighted Average) CubicBC sampling //////////////////////////////
// Keys Cubic Filter Family https://imagemagick.org/Usage/filter/#robidoux
// https://github.com/ImageMagick/ImageMagick/blob/main/MagickCore/resize.c

// Gives a bounding box in the source image containing pixels that cover a circle of radius 2 completely in both the source and destination images
fn affine_bbox(jac: vec4<f32>) -> vec2<f32> {
    let MAX_SUPPORT = 64.0;
    return vec2<f32>(
        min(MAX_SUPPORT, 2.0 * max(1.0, max(abs(jac.x + jac.y), abs(jac.x - jac.y)))),
        min(MAX_SUPPORT, 2.0 * max(1.0, max(abs(jac.z + jac.w), abs(jac.z - jac.w))))
    );
}
// Computes minimum area ellipse which covers a unit circle in both the source and destination image
fn clamped_ellipse(jac: vec4<f32>) -> vec3<f32> {
    // find ellipse
    let F0 = abs(jac.x * jac.w - jac.y * jac.z);
    let F = max(0.1, F0 * F0);
    let A = (jac.z * jac.z + jac.w * jac.w) / F;
    let B = -2.0 * (jac.x * jac.z + jac.y * jac.w) / F;
    let C = (jac.x * jac.x + jac.y * jac.y) / F;
    // find the angle to rotate ellipse
    let v = vec2<f32>(C - A, -B);
    let lv = length(v);
    var v0 = 1.0;
    //var v1 = 1.0;
    if (lv > 0.01) { v0 = v.x / lv; }
    //if (lv > 0.01) { v1 = v.y / lv; }
    let c = sqrt(max(0.0, 1.0 + v0) / 2.0);
    var s = sqrt(max(1.0 - v0, 0.0) / 2.0);
    // rotate the ellipse to align it with axes
    var A0 = (A * c * c - B * c * s + C * s * s);
    var C0 = (A * s * s + B * c * s + C * c * c);
    let Bt1 = B * (c * c - s * s);
    let Bt2 = 2.0 * (A - C) * c * s;
    var B0 = Bt1 + Bt2;
    let B0v2 = Bt1 - Bt2;
    if (abs(B0) > abs(B0v2)) {
        s = -s;
        B0 = B0v2;
    }
    // clamp A,C
    A0 = min(A0, 1.0);
    C0 = min(C0, 1.0);
    let sn = -s;
    // rotate it back
    return vec3<f32>(
        A0 * c * c - B0 * c * sn + C0 * sn * sn,
        2.0 * A0 * c * sn + B0 * c * c - B0 * sn * sn - 2.0 * C0 * c * sn,
        A0 * sn * sn + B0 * c * sn + C0 * c * c
    );
}
fn bc2(x_param: f32) -> f32 {
    let x = abs(x_param);
    let x2 = x * x;
    let x3 = x2 * x;
    let powers = vec4<f32>(1.0, x, x2, x3);
    if (x < 1.0) {
        return dot(params.ewa_coeffs_p, powers);
    } else if (x < 2.0) {
        return dot(params.ewa_coeffs_q, powers);
    }
    return 0.0;
}
////////////////////////////// EWA (Elliptical Weighted Average) CubicBC sampling //////////////////////////////

// Eight texels of a row from `at`, with the coefficients `x0` and `x1`
fn row8(at: vec2<i32>, x0: vec4<f32>, x1: vec4<f32>) -> vec4<f32> {
    return read_input_at(at)                    * x0.x
         + read_input_at(at + vec2<i32>(1, 0)) * x0.y
         + read_input_at(at + vec2<i32>(2, 0)) * x0.z
         + read_input_at(at + vec2<i32>(3, 0)) * x0.w
         + read_input_at(at + vec2<i32>(4, 0)) * x1.x
         + read_input_at(at + vec2<i32>(5, 0)) * x1.y
         + read_input_at(at + vec2<i32>(6, 0)) * x1.z
         + read_input_at(at + vec2<i32>(7, 0)) * x1.w;
}

fn sample_input_at(uv_param: vec2<f32>, jac: vec4<f32>) -> vec4<f32> {
    var uv = uv_param;
    let fix_range = bool(flags & 1);

    let bg = params.background * params.max_pixel_value;
    var sum = vec4<f32>(0.0);

    if (interpolation > 8u) {
        // find how many pixels we need around that pixel in each direction
        let trans_size = affine_bbox(jac);
        let bounds = vec4<i32>(
            i32(floor(uv.x - trans_size.x)),
            i32(ceil(uv.x + trans_size.x)),
            i32(floor(uv.y - trans_size.y)),
            i32(ceil(uv.y + trans_size.y))
        );
        var sum_div = 0.0;

        // See: Andreas Gustafsson. "Interactive Image Warping", section 3.6 http://www.gson.org/thesis/warping-thesis.pdf
        let abc = clamped_ellipse(jac);
        for (var in_y: i32 = bounds.z; in_y <= bounds.w; in_y = in_y + 1) {
            let in_fy = f32(in_y) - uv.y;
            for (var in_x: i32 = bounds.x; in_x <= bounds.y; in_x = in_x + 1) {
                let in_fx = f32(in_x) - uv.x;
                let dr = in_fx * in_fx * abc.x + in_fx * in_fy * abc.y + in_fy * in_fy * abc.z;
                let k = bc2(sqrt(dr)); // cylindrical filtering
                if (k == 0.0) {
                    continue;
                }
                var pixel: vec4<f32>;
                if (in_y >= params.source_rect.y && in_y < params.source_rect.y + params.source_rect.w && in_x >= params.source_rect.x && in_x < params.source_rect.x + params.source_rect.z) {
                    pixel = read_input_at(vec2<i32>(in_x, in_y));
                    pixel = draw_pixel(pixel, u32(in_x), u32(in_y), true);
                } else {
                    pixel = bg;
                }
                sum += k * pixel;
                sum_div += k;
            }
        }
        sum /= sum_div;
    } else {
        let taps = i32(interpolation);
        let shift = (interpolation >> 2u) + 1u;
        let ind = select(select(0, 64, taps == 4), 192, taps == 8);

        uv = uv - select(select(0.0, 1.0, taps == 4), 3.0, taps == 8);

        let sx0 = i32(round(uv.x * f32(INTER_TAB_SIZE)));
        let sy0 = i32(round(uv.y * f32(INTER_TAB_SIZE)));

        let sx = i32(sx0 >> INTER_BITS);
        let sy = i32(sy0 >> INTER_BITS);

        let coeffs_x = i32(ind + ((sx0 & (INTER_TAB_SIZE - 1)) << shift));
        let coeffs_y = i32(ind + ((sy0 & (INTER_TAB_SIZE - 1)) << shift));

        // afterwedd: all of the window in the picture, as it is for nearly every pixel: no test on each of its texels
        if (!bool(flags & 8) && sx >= params.source_rect.x && sx + taps <= params.source_rect.x + params.source_rect.z &&
                                sy >= params.source_rect.y && sy + taps <= params.source_rect.y + params.source_rect.w) {
            if (interpolation == 8u) {
                let x0 = coeffs[coeffs_x >> 2u]; let x1 = coeffs[(coeffs_x >> 2u) + 1];
                let y0 = coeffs[coeffs_y >> 2u]; let y1 = coeffs[(coeffs_y >> 2u) + 1];
                let at = vec2<i32>(sx, sy);
                sum = row8(at,                    x0, x1) * y0.x
                    + row8(at + vec2<i32>(0, 1), x0, x1) * y0.y
                    + row8(at + vec2<i32>(0, 2), x0, x1) * y0.z
                    + row8(at + vec2<i32>(0, 3), x0, x1) * y0.w
                    + row8(at + vec2<i32>(0, 4), x0, x1) * y1.x
                    + row8(at + vec2<i32>(0, 5), x0, x1) * y1.y
                    + row8(at + vec2<i32>(0, 6), x0, x1) * y1.z
                    + row8(at + vec2<i32>(0, 7), x0, x1) * y1.w;
            } else {
                for (var yp: i32 = 0; yp < taps; yp = yp + 1) {
                    var xsum = vec4<f32>(0.0);
                    for (var xp: i32 = 0; xp < taps; xp = xp + 1) {
                        xsum += read_input_at(vec2<i32>(sx + xp, sy + yp)) * coeff(coeffs_x + xp);
                    }
                    sum += xsum * coeff(coeffs_y + yp);
                }
            }
        } else {
            for (var yp: i32 = 0; yp < taps; yp = yp + 1) {
                if (sy + yp >= params.source_rect.y && sy + yp < params.source_rect.y + params.source_rect.w) {
                    var xsum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
                    for (var xp: i32 = 0; xp < taps; xp = xp + 1) {
                        var pixel: vec4<f32>;
                        if (sx + xp >= params.source_rect.x && sx + xp < params.source_rect.x + params.source_rect.z) {
                            pixel = read_input_at(vec2<i32>(sx + xp, sy + yp));
                            pixel = draw_pixel(pixel, u32(sx + xp), u32(sy + yp), true);
                        } else {
                            pixel = bg;
                        }
                        xsum = xsum + (pixel * coeff(coeffs_x + xp));
                    }
                    sum = sum + xsum * coeff(coeffs_y + yp);
                } else {
                    sum = sum + bg * coeff(coeffs_y + yp);
                }
            }
        }
    }

    if (fix_range) {
        sum = remap_colorrange(sum, params.plane_index == 0);
    }
    return vec4<f32>(
        min(sum.x, params.pixel_value_limit),
        min(sum.y, params.pixel_value_limit),
        min(sum.z, params.pixel_value_limit),
        min(sum.w, params.pixel_value_limit)
    );
}

// afterwedd: the mesh as the polynomial of `x` and `y` that its splines are inside a cell, 32 coefficients per cell made
// once per mesh (`splines::with_patches`, every mesh the kernels get has them), instead of solving a spline through the
// nine rows for every pixel. The block's place is a multiple of four (`splines::MESH_PATCHES`, the focal plane table's
// count is even), past its first and last rows it goes on straight, and past the rows' ends as their last polynomials do
const MESH_CELLS: f32 = 8.0;
const MESH_PATCHES: i32 = 820;
fn interpolate_mesh(base: i32, size: vec2<f32>, pos: vec2<f32>) -> vec2<f32> {
    let i = clamp(floor(MESH_CELLS * pos.x / size.x), 0.0, MESH_CELLS - 1.0);
    let y = clamp(pos.y, 0.0, size.y);
    let j = clamp(floor(MESH_CELLS * y / size.y), 0.0, MESH_CELLS - 1.0);
    let dx = pos.x - size.x * i / MESH_CELLS;
    let dy = y     - size.y * j / MESH_CELLS;

    // `C[axis][p][q]`, the coefficients of `dx^p dy^q`
    let o = ((base + MESH_PATCHES) >> 2u) + (i32(j) * 8 + i32(i)) * 8;
    let cx = mesh_data[o]     + dx * (mesh_data[o + 1] + dx * (mesh_data[o + 2] + dx * mesh_data[o + 3]));
    let cy = mesh_data[o + 4] + dx * (mesh_data[o + 5] + dx * (mesh_data[o + 6] + dx * mesh_data[o + 7]));

    var ret = vec2<f32>(cx.x + dy * (cx.y + dy * (cx.z + dy * cx.w)),
                        cy.x + dy * (cy.y + dy * (cy.z + dy * cy.w)));
    let past = pos.y - y;
    if (past != 0.0) {
        ret += past * vec2<f32>(cx.y + dy * (2.0 * cx.z + dy * 3.0 * cx.w),
                                cy.y + dy * (2.0 * cy.z + dy * 3.0 * cy.w));
    }
    return ret;
}

// The pipeline carries a ray as an angle vector: |.| is the angle from the axis in radians, the direction
// is the azimuth. See stabilization/projection.rs - nothing diverges at 90° the way a z=1 plane point does
fn ray_unproject(n: vec2<f32>, proj: i32) -> vec2<f32> {
    let r = length(n);
    if (r < 1e-12) { return vec2<f32>(0.0, 0.0); }
    var theta = atan(r);                                                    // rectilinear
    if      (proj == 1) { theta = 2.0 * atan(r * 0.5); }                    // stereographic
    else if (proj == 2) { theta = r; }                                      // equidistant
    else if (proj == 3) { theta = 2.0 * asin(min(r * 0.5, 1.0)); }          // equisolid angle
    else if (proj == 4) { theta = asin(min(r, 1.0)); }                      // orthographic
    return n * (theta / r);
}
// Where a ray of angle `theta` lands on the output plane, under the output projection
fn ray_radius(theta: f32, proj: i32) -> f32 {
    if (proj == 1) { return 2.0 * tan(theta * 0.5); }
    if (proj == 2) { return theta; }
    if (proj == 3) { return 2.0 * sin(theta * 0.5); }
    if (proj == 4) { return sin(theta); }
    if (theta < 1.5707) { return tan(theta); }
    return 1e9;
}
// `(1-a)*R(theta) + a*P(theta) - t`: the lens-correction blend (see stabilization/projection.rs), minus
// where this pixel is. `R` carries the refraction, because the render applies it on this side too
fn blend_residual(theta: f32, u: vec2<f32>, t: f32, a: f32, flags: i32) -> f32 {
    var th = theta;
    if (bool(flags & 2048) && params.light_refraction_coefficient != 1.0 && params.light_refraction_coefficient > 0.0) {
        th = asin(clamp(sin(th) * params.light_refraction_coefficient, -1.0, 1.0));
    }
    let s = sin(th); let c = cos(th);
    let p = distort_point(u.x * s, u.y * s, c);
    return (1.0 - a) * length(p) + a * ray_radius(theta, params.output_projection) - t;
}
// {non_radial} The 2D polish of a partial correction, for a lens with terms that aren't radial only (the section is left
// out of the kernel of every other lens: DistortionModel::has_non_radial_terms)
// Where `ray` lands on the output plane under a partial correction, `(1-a)*D(ray) + a*P(theta)*u`, less `nb`, where it
// should: the whole 2D point, the source lens's leg off the ray's radius by whatever terms of the lens aren't radial.
// `D` carries the refraction, as blend_residual's does
fn blend_offset(ray: vec2<f32>, nb: vec2<f32>, a: f32, flags: i32) -> vec2<f32> {
    let theta = length(ray);
    if (theta < 1e-12) { return -nb; }
    let u = ray / theta;
    var th = theta;
    if (bool(flags & 2048) && params.light_refraction_coefficient != 1.0 && params.light_refraction_coefficient > 0.0) {
        th = asin(clamp(sin(th) * params.light_refraction_coefficient, -1.0, 1.0));
    }
    let s = sin(th); let c = cos(th);
    let p = distort_point(u.x * s, u.y * s, c);
    return (1.0 - a) * p + a * u * ray_radius(theta, params.output_projection) - nb;
}
// Newton on blend_offset from `ray`, the Jacobian by differences since the lens is any model: a step is only taken
// where it brings the blend closer to `nb` and stays inside `cap`, the end of the lens's field (halved until it does,
// four times at most), and never from where the map has turned over. For a lens with radial terms only the solve along
// the radius already is the answer, to a few millionths, and this is mostly one evaluation of the blend. See polish_blend in cpu_undistort.rs
fn polish_blend(ray_in: vec2<f32>, nb: vec2<f32>, a: f32, cap: f32, flags: i32) -> vec2<f32> {
    var ray = ray_in;
    let tol = 1e-6 * (1.0 + length(nb));
    var e = blend_offset(ray, nb, a, flags);
    var err = max(abs(e.x), abs(e.y));
    for (var it: i32 = 0; it < 4; it = it + 1) {
        if (!(err > tol)) { break; }
        // The differences step toward the axis, so they never reach past the end of the lens, or of the projection
        var hx = 1e-3; if (ray.x > 0.0) { hx = -1e-3; }
        var hy = 1e-3; if (ray.y > 0.0) { hy = -1e-3; }
        let ex = blend_offset(vec2<f32>(ray.x + hx, ray.y), nb, a, flags);
        let ey = blend_offset(vec2<f32>(ray.x, ray.y + hy), nb, a, flags);
        let jx = (ex - e) / hx; // (dx/drx, dy/drx)
        let jy = (ey - e) / hy; // (dx/dry, dy/dry)
        let det = jx.x * jy.y - jy.x * jx.y;
        if (!(det > 0.0)) { break; }
        let step = vec2<f32>(jy.y * e.x - jy.x * e.y, jx.x * e.y - jx.y * e.x) / det;
        var lambda = 1.0;
        var moved = false;
        for (var b: i32 = 0; b < 4; b = b + 1) {
            let c = ray - lambda * step;
            if (dot(c, c) <= cap * cap) {
                let ce = blend_offset(c, nb, a, flags);
                let cerr = max(abs(ce.x), abs(ce.y));
                if (cerr < err) { ray = c; e = ce; err = cerr; moved = true; break; }
            }
            lambda = lambda * 0.5;
        }
        if (!moved) { break; }
    }
    return ray;
}
// {/non_radial}
// The ray angle that lands at a given output radius, inverse of `ray_radius`
fn ray_theta(r: f32, proj: i32) -> f32 {
    if (proj == 1) { return 2.0 * atan(r * 0.5); }
    if (proj == 2) { return r; }
    if (proj == 3) { return 2.0 * asin(min(r * 0.5, 1.0)); }
    if (proj == 4) { return asin(min(r, 1.0)); }
    return atan(r);
}
fn ray_to_dir(ray: vec2<f32>) -> vec3<f32> {
    let theta = length(ray);
    if (theta < 1e-12) { return vec3<f32>(ray.x, ray.y, 1.0); }
    return vec3<f32>(ray * (sin(theta) / theta), cos(theta));
}

// A row's matrix, nine values, and after them the sensor's and the lens's shift and roll, and the breathing (`FrameTransform::at_timestamp`)
struct Row { m0: vec4<f32>, m1: vec4<f32>, m2: vec4<f32>, m3: vec4<f32> }
fn row_at(i: u32) -> Row { return Row(matrices[i * 4u], matrices[i * 4u + 1u], matrices[i * 4u + 2u], matrices[i * 4u + 3u]); }
// afterwedd: the one of a place between two rows, for the nodes (`undistort_nodes`)
fn row_between(y: f32) -> Row {
    let last = u32(max(params.matrix_count - 1, 0));
    let at = clamp(y, 0.0, f32(last));
    let i = u32(at);
    let t = at - f32(i);
    let a = row_at(i); let b = row_at(min(i + 1u, last));
    return Row(mix(a.m0, b.m0, t), mix(a.m1, b.m1, t), mix(a.m2, b.m2, t), mix(a.m3, b.m3, t));
}

// Where the ray of direction `d` (`ray_to_dir`) lands on the source image, with a row's matrix
fn rotate_and_distort(d: vec3<f32>, row: Row) -> vec2<f32> {
    let m0 = row.m0; let m1 = row.m1; let m2 = row.m2; let m3 = row.m3;
    var _x = (d.x * m0.x) + (d.y * m0.y) + (d.z * m0.z) + params.translation3d.x;
    var _y = (d.x * m0.w) + (d.y * m1.x) + (d.z * m1.y) + params.translation3d.y;
    var _w = (d.x * m1.z) + (d.y * m1.w) + (d.z * m2.x) + params.translation3d.z;

    {
        let rxy = length(vec2<f32>(_x, _y));
        // The ray's angle in the source camera: past the lens's own field, or past a fold of its
        // calibration, it has no image at all
        let theta = atan2(rxy, _w);
        if (params.field_limit > 0.0 && theta > params.field_limit) {
            return vec2<f32>(-99999.0, -99999.0);
        }

        // Refraction (underwater): Snell's law on the angle itself, exact for any field. Past the critical angle - or behind the flat port - no ray enters the housing at all: Snell's window ends there
        if (bool(flags & 2048) && params.light_refraction_coefficient != 1.0 && params.light_refraction_coefficient > 0.0 && rxy > 1e-12) {
            let sin_d = sin(theta) * params.light_refraction_coefficient;
            if (sin_d >= 1.0 || _w <= 0.0) { return vec2<f32>(-99999.0, -99999.0); }
            let theta_d = asin(sin_d);
            let s = sin(theta_d) / rxy;
            _x *= s; _y *= s; _w = cos(theta_d);
        }

        var uv = distort_point(_x, _y, _w);
        // Focus breathing: this row's magnification of the source image
        if (m3.z > 0.0) { uv *= m3.z; }
        uv *= params.f;

        if (bool(flags & 256) && (m2.y != 0.0 || m2.z != 0.0 || m2.w != 0.0 || m3.x != 0.0 || m3.y != 0.0)) {
            // The camera applies the sensor roll before the sensor/lens shift, so undo the shift first and then the roll
            let ang_rad = m2.w;
            let cos_a = cos(-ang_rad);
            let sin_a = sin(-ang_rad);
            let shifted = vec2<f32>(uv.x - m2.y + m3.x, uv.y - m2.z + m3.y);
            uv = vec2<f32>(
                cos_a * shifted.x - sin_a * shifted.y,
                sin_a * shifted.x + cos_a * shifted.y
            );
        }

        uv += params.c;

        if (bool(flags & 512) && mesh_data[0].x > 10.0) {
            let mesh_size = vec2<f32>(mesh_data[0].w, mesh_data[1].x);
            let origin    = vec2<f32>(mesh_data[1].y, mesh_data[1].z);
            let crop_size = vec2<f32>(mesh_data[1].w, mesh_data[2].x);

            if (bool(flags & 128)) { uv.y = f32(params.height) - uv.y; } // framebuffer inverted

            uv.x = map_coord(uv.x, 0.0, f32(params.width),  origin.x, origin.x + crop_size.x);
            uv.y = map_coord(uv.y, 0.0, f32(params.height), origin.y, origin.y + crop_size.y);

            let q = uv;
            uv = interpolate_mesh(0, mesh_size, q);
            // The 9x9 inverse mesh is only approximate for large warps, refine against the camera's forward mesh (fwd(p) = q).
            // The block is only there when the mesh needs it (sony::MESH_REFINE_THRESHOLD_PX), and a first correction that
            // is already tiny leaves nothing for a second one (sony::MESH_REFINE_SKIP_PX, squared here)
            let o = i32(mesh_data[0].x);
            let fwd = o + 4 + 2 * i32(max(mesh(o), 0.0));
            if (i32(arrayLength(&mesh_data)) * 4 > fwd + 9 && mesh(fwd) > 10.0) {
                for (var it = 0; it < 2; it++) {
                    let delta = q - interpolate_mesh(fwd, mesh_size, uv);
                    uv += delta;
                    if (dot(delta, delta) < 0.0625) { break; }
                }
            }

            uv.x = map_coord(uv.x, origin.x, origin.x + crop_size.x, 0.0, f32(params.width));
            uv.y = map_coord(uv.y, origin.y, origin.y + crop_size.y, 0.0, f32(params.height));

            if (bool(flags & 128)) { uv.y = f32(params.height) - uv.y; } // framebuffer inverted
        }

        // FocalPlaneDistortion
        if (bool(flags & 1024) && mesh_data[0].x > 0.0 && mesh(i32(mesh_data[0].x)) > 0.0) {
            let o = i32(mesh_data[0].x); // offset to focal plane distortion data

            let mesh_size = vec2<f32>(mesh_data[0].w, mesh_data[1].x);
            let origin    = vec2<f32>(mesh_data[1].y, mesh_data[1].z);
            let crop_size = vec2<f32>(mesh_data[1].w, mesh_data[2].x);
            let stblz_grid = select(mesh_size.y / 8.0, mesh(o + 2), mesh(o + 2) > 0.0); // band height comes with the table

            if (bool(flags & 128)) { uv.y = f32(params.height) - uv.y; } // framebuffer inverted

            uv.x = map_coord(uv.x, 0.0, f32(params.width),  origin.x, origin.x + crop_size.x);
            uv.y = map_coord(uv.y, 0.0, f32(params.height), origin.y, origin.y + crop_size.y);

            // The shear of every band above this one in full, and of this one down to the row. A fixed loop with no
            // branch in it, as in the OpenCL kernel (issue 1255)
            let idx2 = u32(min(7, max(0, i32(floor(uv.y / stblz_grid)))));
            let delta = uv.y - stblz_grid * f32(idx2);
            var shift = vec2<f32>(0.0, 0.0);
            for (var j = 0u; j < 8u; j++) {
                let w = select(select(0.0, delta, j == idx2), stblz_grid, j < idx2);
                shift += vec2<f32>(mesh(o + 4 + i32(j) * 2), mesh(o + 5 + i32(j) * 2)) * w;
            }
            uv -= shift;

            uv.x = map_coord(uv.x, origin.x, origin.x + crop_size.x, 0.0, f32(params.width));
            uv.y = map_coord(uv.y, origin.y, origin.y + crop_size.y, 0.0, f32(params.height));

            if (bool(flags & 128)) { uv.y = f32(params.height) - uv.y; } // framebuffer inverted
        }
        if (bool(flags & 2)) { // Has digital lens
            uv = digital_distort_point(uv);
        }

        if (params.input_horizontal_stretch > 0.001) { uv.x /= params.input_horizontal_stretch; }
        if (params.input_vertical_stretch   > 0.001) { uv.y /= params.input_vertical_stretch; }

        return uv;
    }
    return vec2<f32>(-99999.0, -99999.0);
}

// The size of the input frame, turned by the input rotation
fn turned_size() -> vec2<f32> {
    let size = vec2<f32>(f32(params.width), f32(params.height));
    if (params.input_rotation == 0.0) { return size; }
    return abs(round(rotate_point(size, params.input_rotation * (3.14159265359 / 180.0), vec2<f32>(0.0, 0.0), vec2<f32>(0.0, 0.0))));
}

fn undistort_coord(position: vec2<f32>) -> vec2<f32> {
    let uv = undistort_place(position, false);
    if (uv.x <= -99998.0) { return uv; }
    return undistort_edges(uv);
}
// The place in the input frame that an output position shows. `between`: with the matrix of the very place between two
// rows, instead of the nearest row's
fn undistort_place(position: vec2<f32>, between: bool) -> vec2<f32> {
    var out_pos = position;
    if (bool(flags & 64)) { // Uses output rect
        out_pos = vec2<f32>(
            map_coord(position.x, f32(params.output_rect.x), f32(params.output_rect.x + params.output_rect.z), 0.0, f32(params.output_width) ),
            map_coord(position.y, f32(params.output_rect.y), f32(params.output_rect.y + params.output_rect.w), 0.0, f32(params.output_height))
        );
    }
    out_pos += params.translation2d;

    ///////////////////////////////////////////////////////////////////
    // Output pixel -> ray. A ray of angle theta lands at `(1-a)*R(theta) + a*P(theta)` of the output plane
    // - where the source lens images it, mixed with where the output projection wants it (see
    // stabilization/projection.rs). This is that inverted: both maps rise with theta, so the mix does too,
    // and the root is bracketed by the angles the two projections would each have given on their own
    var stretch = 1.0;
    if (params.input_horizontal_stretch > 0.01) { stretch = 1.0 / params.input_horizontal_stretch; }
    let out_c = vec2<f32>(f32(params.output_width) / 2.0, f32(params.output_height) / 2.0);
    let out_f = params.f * stretch / params.fov;
    let a = params.lens_correction_amount;
    let n_raw = (out_pos - out_c) / out_f;
    var n = n_raw;
    if (bool(flags & 2) && a < 1.0) { // Has digital lens
        // Apply the digital warp in the UN-zoomed (fov=1) frame so it's FOV-independent.
        let uz = (out_pos - out_c) * params.fov + out_c;
        let dp = digital_undistort_point(uz);
        n = ((dp - out_c) / params.fov) / out_f;
    }
    var ray = ray_unproject(n_raw, params.output_projection);
    var dir = vec3<f32>(n_raw, 1.0) * inverseSqrt(1.0 + dot(n_raw, n_raw)); // the direction of a rectilinear one
    if (a < 1.0) {
        // With a digital warp the two legs read different planes, so the target is mixed the same way they
        // are; without one `n` is `n_raw` and this is just the pixel itself
        let nb = n * (1.0 - a) + n_raw * a;
        let t = length(nb);
        if (t > 1e-9) {
            let u = nb / t;
            let lo = length(ray);
            let src = undistort_point(n);
            let has_src = src.x > -99998.0;
            if (!has_src && !(params.field_limit > 0.0)) { return vec2<f32>(-99999.0, -99999.0); }
            // Past the edge of its own image the model has no inverse, but the lens still reaches to its
            // field limit and the blend may well land inside `t` before then
            // Under water the lens's angles are the housing's; the bracket is in the water's, the inverse of
            // Snell's law away - and no ray past the flat port's 90 degrees ever enters the housing
            let refr = bool(flags & 2048) && params.light_refraction_coefficient != 1.0 && params.light_refraction_coefficient > 0.0;
            var hi = params.field_limit;
            if (has_src) { hi = length(src); }
            if (refr) { hi = asin(clamp(sin(min(hi, 1.5707963)) / params.light_refraction_coefficient, -1.0, 1.0)); }
            var edge = !has_src;
            // ... and the root cannot be past the angle at which the output projection alone would already have
                // used up `t` (`a·P(θ) <= t` at the root), and pinning the bracket there keeps both residuals
                // of the order of `t`. Without it a lens that sees past 90 degrees hands `P`'s "no image" sentinel to
                // the solve, and a secant cannot move against 1e9: the blend then silently stalled at the
                // fully corrected angle outside a circle at `R(90 degrees)`
            if (a > 0.0) { hi = min(hi, ray_theta(t / a, params.output_projection)); }
            if (a <= 0.0) {
                if (!has_src) { return vec2<f32>(-99999.0, -99999.0); }
                // Exactly the source lens's own ray, tangential terms and all - with the refraction
                // rotate_and_distort applies on the way out undone here, or the round trip isn't one
                ray = src;
                if (refr) {
                    let th = length(src);
                    if (th > 1e-12) { ray = src * (asin(clamp(sin(min(th, 1.5707963)) / params.light_refraction_coefficient, -1.0, 1.0)) / th); }
                }
            } else {
                var l = min(lo, hi); var h = max(lo, hi);
                // The lens ends at its field limit - under water, at Snell's window - and the projection's own
                // angle may well lie past it; the bracket ends there too, and past it is background
                var cap = 3.1415927;
                if (params.field_limit > 0.0) { cap = params.field_limit; }
                if (refr) { cap = asin(clamp(sin(min(cap, 1.5707963)) / params.light_refraction_coefficient, -1.0, 1.0)); }
                if (h > cap) { h = cap; l = min(l, cap); edge = true; }
                var gl = blend_residual(l, u, t, a, flags);
                var gh = blend_residual(h, u, t, a, flags);
                var theta = h;
                // Near the axis every projection agrees, so both ends of the bracket are a difference of
                // near-equal numbers and the sign of `g` there is float noise. An end that IS the source
                // lens's own answer always has a root beside it, so the end itself is the answer; only when
                // the end is the field limit - or Snell's window - has the lens really run out, and the pixel is background
                if (gh < 0.0) {
                    if (edge) { return vec2<f32>(-99999.0, -99999.0); }
                } else {
                    // The projection's own angle overshoots - refraction magnifies the source leg - so bracket from the axis, where the residual is -t
                    if (gl >= 0.0) { l = 0.0; gl = -t; }
                    // Regula falsi, Illinois variant: the bracket is tight (the two projections' own
                    // answers), and halving the stale end keeps it from crawling in from one side
                    var side: i32 = 0;
                    for (var i: i32 = 0; i < 6; i = i + 1) {
                        let d = gh - gl;
                        if (abs(d) > 1e-12) { theta = clamp(l - gl * (h - l) / d, l, h); } else { theta = 0.5 * (l + h); }
                        let gt = blend_residual(theta, u, t, a, flags);
                        if (gt < 0.0) {
                            l = theta; gl = gt;
                            if (side == -1) { gh *= 0.5; }
                            side = -1;
                        } else {
                            h = theta; gh = gt;
                            if (side == 1) { gl *= 0.5; }
                            side = 1;
                        }
                    }
                }
                // The source lens's own ray is off its radius by the tangential terms; that offset belongs to the
                // source leg, so it fades out with it. It is measured against `n`, the point that leg reads: a
                // digital warp moves `n` off `u`, and that is no offset of the lens's
                var leg = u;
                if (has_src) {
                    let sl = length(src); let nl = length(n);
                    if (sl > 1e-12 && nl > 1e-12) {
                        let dd = u + (1.0 - a) * (src / sl - n / nl);
                        let dl = length(dd);
                        if (dl > 1e-12) { leg = dd / dl; }
                    }
                }
                // That is still the solve along `u`, with the lens's leg turned by a first-order account of its own,
                // and a lens with large terms that aren't radial lands tens of pixels from `nb` that way: Newton on the
                // whole 2D map from there, the map the point path evaluates. A lens without such terms has
                // its answer in the solve along `u` already, and its kernel is built without this
                ray = leg * theta;
                // {non_radial}
                ray = polish_blend(ray, nb, a, cap, flags);
                // {/non_radial}
            }
        }
    }
    ///////////////////////////////////////////////////////////////////

    if (a < 1.0 || params.output_projection != 0) { dir = ray_to_dir(ray); }
    ///////////////////////////////////////////////////////////////////
    // Calculate source `y` for rolling shutter
    var at = select(out_pos.y, out_pos.x, bool(flags & 16)); // Horizontal RS
    if (params.matrix_count > 1) {
        let uv = rotate_and_distort(dir, row_at(u32(params.matrix_count / 2))); // Use middle matrix
        if (uv.x > -99998.0) { at = select(uv.y, uv.x, bool(flags & 16)); }
    }
    ///////////////////////////////////////////////////////////////////

    var uv: vec2<f32>;
    if (between) {
        uv = rotate_and_distort(dir, row_between(at));
    } else {
        let sy = u32(min(select(params.height, params.width, bool(flags & 16)), max(0, i32(floor(0.5 + at)))));
        uv = rotate_and_distort(dir, row_at(min(sy, u32(params.matrix_count - 1))));
    }
    // No picture for this ray (past the field limit, outside Snell's window): it stays the background, as on the CPU.
    // The input rotation would turn the marker into a real position, and the edge modes would then clamp it into the frame
    if (uv.x <= -99998.0) { return uv; }

    if (params.input_rotation != 0.0) {
        uv = rotate_point(uv, params.input_rotation * (3.14159265359 / 180.0), vec2<f32>(f32(params.width), f32(params.height)) / 2.0, turned_size() / 2.0);
    }
    return uv;
}
// What the edges of the input frame and its rect do to a place in it
fn undistort_edges(place: vec2<f32>) -> vec2<f32> {
    var uv = place;
    let frame_size = turned_size();
    // `uv` is in the input frame, turned by the input rotation, so its edges are those of `frame_size`
    let width_f = frame_size.x;
    let height_f = frame_size.y;
    if (params.background_mode == 1) { // edge repeat
        uv = max(vec2<f32>(3.0, 3.0), min(vec2<f32>(width_f - 3.0, height_f - 3.0), uv));
    } else if (params.background_mode == 2) { // edge mirror
        let rx = round(uv.x);
        let ry = round(uv.y);
        let width3 = (width_f - 3.0);
        let height3 = (height_f - 3.0);
        if (rx > width3)  { uv.x = width3  - (rx - width3); }
        if (rx < 3.0)     { uv.x = 3.0 + width_f - (width3 + rx); }
        if (ry > height3) { uv.y = height3 - (ry - height3); }
        if (ry < 3.0)     { uv.y = 3.0 + height_f - (height3 + ry); }
    }

    if (bool(flags & 32) && params.background_mode != 3) { // Uses source rect
        uv = vec2<f32>(
            map_coord(uv.x, 0.0, f32(frame_size.x), f32(params.source_rect.x), f32(params.source_rect.x + params.source_rect.z)),
            map_coord(uv.y, 0.0, f32(frame_size.y), f32(params.source_rect.y), f32(params.source_rect.y + params.source_rect.w))
        );
    }

    return uv;
}

// Adapted from OpenCV: initUndistortRectifyMap + remap
// https://github.com/opencv/opencv/blob/2b60166e5c65f1caccac11964ad760d847c536e4/modules/calib3d/src/fisheye.cpp#L465-L567
// https://github.com/opencv/opencv/blob/2b60166e5c65f1caccac11964ad760d847c536e4/modules/imgproc/src/opencl/remap.cl#L390-L498
fn undistort(position: vec2<f32>) -> vec4<SCALAR> {
    let bg = vec4<f32>(params.background.x, params.background.y, params.background.z, params.background.w) * params.max_pixel_value;

    if (bool(params.flags & 4)) { // Fill with background
        return vec4<SCALAR>(bg);
    }

    var out_pos = position;
    if (bool(flags & 64)) { // Uses output rect
        out_pos = vec2<f32>(
            map_coord(position.x, f32(params.output_rect.x), f32(params.output_rect.x + params.output_rect.z), 0.0, f32(params.output_width) ),
            map_coord(position.y, f32(params.output_rect.y), f32(params.output_rect.y + params.output_rect.w), 0.0, f32(params.output_height))
        );
    }

    let p = out_pos;

    if (out_pos.x < 0.0 || out_pos.y < 0.0 || out_pos.x > f32(params.output_width) || out_pos.y > f32(params.output_height)) { return vec4<SCALAR>(bg); }

    var uv = undistort_coord(position);
    var jac = vec4<f32>(1.0, 0.0, 0.0, 1.0);

    if (interpolation > 8u) {
        let eps = 0.01;
        let nx = undistort_coord(position + vec2<f32>(eps, 0.0));
        let ny = undistort_coord(position + vec2<f32>(0.0, eps));
        if (uv.x > -99998.0 && nx.x > -99998.0 && ny.x > -99998.0) {
            let xyx = nx - uv;
            let xyy = ny - uv;
            jac = vec4<f32>(xyx.x / eps, xyy.x / eps, xyx.y / eps, xyy.y / eps);
        }
    }

    var pixel: vec4<f32> = bg;

    if (uv.x > -99998.0) {
        if (params.background_mode == 3) { // margin with feather
            let frame_size = turned_size();
            // `uv` is in the input frame, turned by the input rotation, so the margin follows `frame_size`.
            // Pixel centres are on whole coordinates, so the picture spans 0 ..= size - 1
            let widthf  = (frame_size.x - 1.0);
            let heightf = (frame_size.y - 1.0);

            // A fraction of the picture's own height, whichever way the input buffer is turned
            let feather = max(0.0001, params.background_margin_feather * (f32(params.height) - 1.0));
            var pt2 = uv;
            var alpha = 1.0;
            if ((uv.x > widthf - feather) || (uv.x < feather) || (uv.y > heightf - feather) || (uv.y < feather)) {
                alpha = max(0.0, min(1.0, min(min(widthf - uv.x, heightf - uv.y), min(uv.x, uv.y)) / feather));
                // Pulled towards the middle of that span, so the margin is the same on both sides
                pt2 /= vec2<f32>(widthf, heightf);
                pt2 = ((pt2 - 0.5) * (1.0 - params.background_margin)) + 0.5;
                pt2 *= vec2<f32>(widthf, heightf);
            }

            if (bool(flags & 32)) { // Uses source rect
                uv  = vec2<f32>(map_coord(uv.x,  0.0, f32(frame_size.x), f32(params.source_rect.x), f32(params.source_rect.x + params.source_rect.z)),
                                map_coord(uv.y,  0.0, f32(frame_size.y), f32(params.source_rect.y), f32(params.source_rect.y + params.source_rect.w)));
                pt2 = vec2<f32>(map_coord(pt2.x, 0.0, f32(frame_size.x), f32(params.source_rect.x), f32(params.source_rect.x + params.source_rect.z)),
                                map_coord(pt2.y, 0.0, f32(frame_size.y), f32(params.source_rect.y), f32(params.source_rect.y + params.source_rect.w)));
            }

            let c1 = sample_input_at(uv, jac);
            let c2 = sample_input_at(pt2, jac); // FIXME: jac should be adjusted for pt2
            pixel = c1 * alpha + c2 * (1.0 - alpha);
            pixel = draw_pixel(pixel, u32(p.x), u32(p.y), false);
            pixel = draw_safe_area(pixel, p.x, p.y);
            return vec4<SCALAR>(pixel);
        }

        pixel = sample_input_at(uv, jac);
    }
    pixel = draw_pixel(pixel, u32(p.x), u32(p.y), false);
    pixel = draw_safe_area(pixel, p.x, p.y);
    return vec4<SCALAR>(pixel);
}

// {texture_input}
@vertex
fn undistort_vertex(@builtin(vertex_index) in_vertex_index: u32) -> @builtin(position) @invariant vec4<f32> {
    var positions: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>( 1.0, -1.0), vec2<f32>( 1.0,  1.0),
        vec2<f32>( 1.0,  1.0), vec2<f32>(-1.0,  1.0), vec2<f32>(-1.0, -1.0),
    );
    return vec4<f32>(positions[in_vertex_index], 0.0, 1.0);
}
@fragment
fn undistort_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<SCALAR> {
    // A fragment's position is its pixel's centre, `x + 0.5`, and the kernel takes the pixel itself, as the compute
    // entry, the CPU and OpenCL hand it over: its sampler has the input's pixel centres on whole coordinates too. Passed
    // as it comes, every output pixel was read half a pixel right and down of where the other backends read it - and
    // where that carried a tap past the frame's edge, background bled into the picture
    return undistort(position.xy - vec2<f32>(0.5, 0.5));
}
// {/texture_input}

// {buffer_input}
@compute @workgroup_size(8, 8)
fn undistort_compute(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let final_px = undistort(vec2<f32>(f32(global_id.x), f32(global_id.y)));
    let stride_px = params.output_stride / (bytes_per_pixel / pix_element_count);
    let buffer_pos = (global_id.y * u32(stride_px) + global_id.x * u32(pix_element_count));
    if (pix_element_count >= 1) { output_buffer[buffer_pos + 0u] = final_px.x; }
    if (pix_element_count >= 2) { output_buffer[buffer_pos + 1u] = final_px.y; }
    if (pix_element_count >= 3) { output_buffer[buffer_pos + 2u] = final_px.z; }
    if (pix_element_count >= 4) { output_buffer[buffer_pos + 3u] = final_px.w; }
}
// {/buffer_input}

// {direct}
// afterwedd: a frame straight from the host's buffer to the host's buffer. Where a pixel comes from is worked out every
// four pixels (`undistort_nodes`) and is linear in between: the lens, the mesh and the rolling shutter bend it by less than
// a thousandth of a pixel in there. The pixels then only take their texels (`undistort_direct`), and the ones of a cell in
// which the picture ends are worked out one by one, where there may be any (`undistort_rest`). Only for Lanczos4, without
// a drawing and without a digital lens (`Direct::supports`)
@id(104) override out_width:  i32 = 0;
@id(105) override out_height: i32 = 0;
@group(0) @binding(6) var<storage, read_write> output_pixels: array<OUT_PIXEL>;
@group(0) @binding(7) var<storage, read_write> nodes: array<vec2<f32>>;

const STEP: i32 = 4;
fn nodes_in_row() -> i32 { return (out_width + STEP - 1) / STEP + 1; }
fn pack_half(p: vec4<f32>) -> vec2<u32> { return vec2<u32>(pack2x16float(p.xy), pack2x16float(p.zw)); }
fn write_output(p: vec2<i32>, pixel: vec4<f32>) { output_pixels[p.y * (params.output_stride / OUT_PIXEL_BYTES) + p.x] = OUT_PIXEL_VALUE(pixel); }

@compute @workgroup_size(8, 4)
fn undistort_nodes(@builtin(global_invocation_id) id: vec3<u32>) {
    let p = vec2<i32>(id.xy);
    if (p.x >= nodes_in_row() || p.y > (out_height + STEP - 1) / STEP) { return; }
    nodes[p.y * nodes_in_row() + p.x] = undistort_place(vec2<f32>(p * STEP), true);
}

// The nodes around a pixel: no picture at one of them in `x`, and the place between them otherwise
fn place_between(p: vec2<i32>) -> vec2<f32> {
    let cell = p / STEP;
    let t = vec2<f32>(p - cell * STEP) / f32(STEP);
    let n = cell.y * nodes_in_row() + cell.x;
    let a = nodes[n];                  let b = nodes[n + 1];
    let c = nodes[n + nodes_in_row()]; let d = nodes[n + nodes_in_row() + 1];
    if (min(min(a.x, b.x), min(c.x, d.x)) <= -99998.0) { return vec2<f32>(-99999.0, -99999.0); }
    return mix(mix(a, b, t.x), mix(c, d, t.x), t.y);
}

@compute @workgroup_size(8, 8)
fn undistort_direct(@builtin(global_invocation_id) id: vec3<u32>) {
    let p = vec2<i32>(id.xy);
    if (p.x >= out_width || p.y >= out_height) { return; }
    var out_pos = vec2<f32>(p);
    if (bool(flags & 64)) { // Uses output rect
        out_pos = vec2<f32>(
            map_coord(out_pos.x, f32(params.output_rect.x), f32(params.output_rect.x + params.output_rect.z), 0.0, f32(params.output_width) ),
            map_coord(out_pos.y, f32(params.output_rect.y), f32(params.output_rect.y + params.output_rect.w), 0.0, f32(params.output_height))
        );
    }
    var pixel = params.background * params.max_pixel_value;
    if (!bool(params.flags & 4) && out_pos.x >= 0.0 && out_pos.y >= 0.0 && out_pos.x <= f32(params.output_width) && out_pos.y <= f32(params.output_height)) {
        let place = place_between(p);
        if (place.x > -99998.0) { pixel = sample_input_at(undistort_edges(place), vec4<f32>(1.0, 0.0, 0.0, 1.0)); }
        pixel = draw_safe_area(pixel, out_pos.x, out_pos.y);
    }
    write_output(p, pixel);
}

@compute @workgroup_size(8, 8)
fn undistort_rest(@builtin(global_invocation_id) id: vec3<u32>) {
    let p = vec2<i32>(id.xy);
    if (p.x >= out_width || p.y >= out_height) { return; }
    if (params.background_mode != 3 && place_between(p).x > -99998.0) { return; }
    write_output(p, undistort(vec2<f32>(p)));
}
// {/direct}
