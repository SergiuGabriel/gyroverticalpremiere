// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2024 Vladimir Pinchuk (https://github.com/VladimirP1)
//
// Sony native lens model: the camera's lens curve (ray angle at equally spaced image radii) evaluated as a natural
// cubic spline radius -> angle. Layout of params.k1..k6: see sony.rs.

fn sony_k(i: i32) -> f32 { return params.k[i >> 2u][i & 3]; }
fn sony_segments() -> i32 {
    let n = params.k1.x;
    if (n >= 1.0 && n <= 10.0 && params.k1.y > 0.0 && params.k1.z == 0.0) { return i32(n); }
    return 0;
}
// (y_i, b_i, c_i, d_i) of spline segment i
fn sony_segment(i: i32) -> vec4<f32> {
    let h = params.k1.y;
    let y0 = sony_k(2 + i); let y1 = sony_k(3 + i);
    var c0 = 0.0; if (i > 0) { c0 = sony_k(13 + i); } // k[13] holds r_lin, c_0 is 0
    let c1 = sony_k(14 + i);
    return vec4<f32>(y0, (y1 - y0) / h - h * (c1 + 2.0 * c0) / 3.0, c0, (c1 - c0) / (3.0 * h));
}
const SONY_THETA0: f32 = 0.052359879; // 3 deg, end of the linear region near the optical axis
// Ray angle at normalized image radius r (linear continuation with the end slope outside the knots)
fn sony_angle_at(n: i32, r: f32) -> f32 {
    let h = params.k1.y;
    let r_lin = sony_k(13);
    if (r_lin > 0.0 && r < r_lin) { return SONY_THETA0 * r / r_lin; }
    let i = clamp(i32(r / h), 0, n - 1);
    let s = sony_segment(i);
    let dx = clamp(r - f32(i) * h, 0.0, h);
    let slope = s.y + (2.0 * s.z + 3.0 * s.w * dx) * dx;
    return s.x + (s.y + (s.z + s.w * dx) * dx) * dx + slope * (r - f32(i) * h - dx);
}
// Normalized image radius for ray angle theta (inverse of sony_angle_at)
fn sony_radius_at(n: i32, theta: f32) -> f32 {
    let h = params.k1.y;
    if (theta <= 0.0) { return 0.0; }
    let r_lin = sony_k(13);
    if (r_lin > 0.0 && theta < SONY_THETA0) { return theta * r_lin / SONY_THETA0; }
    // afterwedd: the segment is how many of the inner knots, `y_1 .. y_{n-1}` at `k[3]` and on, are at or below the angle
    // up to the first that isn't. Counted without a loop
    let a = select(vec4<f32>(0.0), vec4<f32>(1.0), (vec4<f32>(theta) >= params.k[1]) & (vec4<i32>(2, 3, 4, 5) < vec4<i32>(n)));
    let b = select(vec4<f32>(0.0), vec4<f32>(1.0), (vec4<f32>(theta) >= params.k[2]) & (vec4<i32>(6, 7, 8, 9) < vec4<i32>(n)));
    let c1 = select(0.0, 1.0, theta >= params.k[0].w && n > 1);
    let c2 = c1 * a.x; let c3 = c2 * a.y; let c4 = c3 * a.z; let c5 = c4 * a.w;
    let c6 = c5 * b.x; let c7 = c6 * b.y; let c8 = c7 * b.z; let c9 = c8 * b.w;
    let i = i32(c1 + c2 + c3 + c4 + c5 + c6 + c7 + c8 + c9);
    let s = sony_segment(i);
    let y1 = sony_k(3 + i);
    if (theta >= y1) { // past the last knot: linear continuation
        let slope = s.y + (2.0 * s.z + 3.0 * s.w * h) * h;
        if (slope > 1e-9) { return f32(n) * h + (theta - y1) / slope; }
        return f32(n) * h;
    }
    // Newton on the segment's cubic, starting from the chord
    var dx = h * (theta - s.x) / max(y1 - s.x, 1e-12);
    for (var it: i32 = 0; it < 8; it = it + 1) {
        let f = s.x + (s.y + (s.z + s.w * dx) * dx) * dx - theta;
        let fp = s.y + (2.0 * s.z + 3.0 * s.w * dx) * dx;
        if (abs(fp) < 1e-12) { break; }
        let fix = f / fp;
        dx = clamp(dx - fix, 0.0, h);
        if (abs(fix) < 1e-7) { break; }
    }
    return f32(i) * h + dx;
}

fn undistort_point(pos: vec2<f32>) -> vec2<f32> {
    let n = sony_segments();
    let r = length(pos);
    // No lens curve: a pinhole, so the image radius is `tan θ`
    if (n == 0) {
        if (r < 1e-12) { return pos; }
        return pos * (atan(r) / r);
    }
    if (r < 1e-9) { return pos; }
    let theta = sony_angle_at(n, r);
    if (theta <= 0.0) { return vec2<f32>(-99999.0, -99999.0); }
    return pos * (theta / r);
}

fn distort_point(x: f32, y: f32, z: f32) -> vec2<f32> {
    let pos = vec2<f32>(x, y);
    let n = sony_segments();
    // No lens curve: a pinhole, which has no image of a ray at or past 90°
    if (n == 0) {
        if (z > 1e-9) { return pos / z; }
        return pos * 1e9;
    }
    let r = length(pos);
    if (r < 1e-12) { return vec2<f32>(0.0, 0.0); }
    let theta = atan2(r, z);
    return pos * (sony_radius_at(n, theta) / r);
}
