// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2024 Vladimir Pinchuk (https://github.com/VladimirP1), Adrian <adrian.eddy at gmail>

use serde::{ Deserialize, Serialize };
use std::ops::{ Add, Mul, Sub };

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CatmullRom<T> {
    points: Vec<(f64, T)>,
}

impl<T> CatmullRom<T> {
    pub fn new() -> CatmullRom<T>{
        CatmullRom { points: Vec::new() }
    }
    pub fn add_point(&mut self, position: f64, value: T) {
        self.points.push((position, value));
    }
    pub fn points(&self) -> &[(f64, T)] {
        &self.points
    }
}

impl<T: Mul<f64, Output = T> + Sub<T, Output = T> + Add<T, Output = T> + Copy> CatmullRom<T> {
    pub fn interpolate(&self, t: f64) -> Option<T> {
        if self.points.len() < 2 {
            return None;
        }

        // Outside of the sampled range hold the end values, like the reference implementation does
        if t <= self.points[0].0 { return Some(self.points[0].1); }
        if t >= self.points[self.points.len() - 1].0 { return Some(self.points[self.points.len() - 1].1); }

        let lower = self
            .search_lower_cp(t)
            .filter(|x| x + 1 < self.points.len())?;

        let lower_val = &self.points[lower];
        let next_val = &self.points[lower + 1];

        let k = Self::normalize(t, lower_val.0, next_val.0);

        let lower2_val = if lower <= 0 {
            lower_val.1 * 2.0 - next_val.1
        } else {
            self.points[lower - 1].1
        };
        let next2_val = if lower + 2 >= self.points.len() {
            next_val.1 * 2.0 - lower_val.1
        } else {
            self.points[lower + 2].1
        };

        Some(Self::catmull_rom(
            k,
            lower2_val,
            lower_val.1,
            next_val.1,
            next2_val
        ))
    }

    fn normalize(val: f64, start: f64, end: f64) -> f64 {
        (val - start) / (end - start)
    }

    fn search_lower_cp(&self, t: f64) -> Option<usize> {
        let len = self.points.len();
        if len < 2 || t.is_nan() {
            return None;
        }
        match self
            .points
            .binary_search_by(|key| key.0.partial_cmp(&t).unwrap())
        {
            Err(i) if i >= len => None,
            Err(0) => None,
            Err(i) => Some(i - 1),
            Ok(i) if i == len - 1 => None,
            Ok(i) => Some(i),
        }
    }

    fn catmull_rom(t: f64, x: T, a: T, b: T, y: T) -> T {
        ((((a * 3.0 - x) - b * 3.0) + y) * 0.5) * t * t * t
            + ((b - x) * 0.5) * t
            + a
            + (((b * 4.0 + a * -5.0 + x + x) - y) * 0.5) * t * t
    }
}

// ----------------------------------------------------------------
// ----------------------------------------------------------------

pub const MAX_GRID_SIZE: usize = 9;
pub const MESH_BLOCK_SIZE: usize = 9 + MAX_GRID_SIZE * MAX_GRID_SIZE * 2 + (MAX_GRID_SIZE*MAX_GRID_SIZE*4*2);
/// Inverse mesh block + focal plane data + forward mesh block (used to refine the inverse lookup)
pub const MAX_BUFFER_SIZE: usize = MESH_BLOCK_WITH_PATCHES * 2 + /*focal plane data*/20;

// afterwedd: the mesh as patches. `BivariateSpline::interpolate` takes a spline along each of the nine rows, and then makes
// one through the nine values it got, solving for its coefficients again for every point - every pixel, four times, in the
// kernel. A spline is linear in its knots' values, so between four nodes all of that is one bicubic polynomial, whose
// coefficients are the mesh's alone: they're made once, and a point takes the 32 of its patch
/// Where a block's patches are, past its row coefficients: at a multiple of four, as what follows them is
pub const MESH_PATCHES: usize = MESH_BLOCK_SIZE + 1;
/// The cells of the grid along a side
pub const MESH_CELLS: usize = MAX_GRID_SIZE - 1;
pub const MESH_BLOCK_WITH_PATCHES: usize = MESH_PATCHES + MESH_CELLS * MESH_CELLS * 32;

/// The mesh block `block` with its patches, `[0]` with it: the ones of a grid of 9 x 9 nodes, which every camera's is, and
/// any other block as it is. A patch is `C[axis][p][q]`, 2 x 4 x 4, of `x^p y^q` from the cell's first node, the cells row
/// by row
pub fn with_patches(block: &[f64]) -> Vec<f64> {
    const N: usize = MAX_GRID_SIZE;
    const K: usize = 2 * MESH_CELLS * 4; // the splines along the columns: of each axis, cell of a row, and power of x
    let mut out = Vec::with_capacity(MESH_BLOCK_WITH_PATCHES);
    out.extend_from_slice(block);
    if block.len() != MESH_BLOCK_SIZE || block[1] != N as f64 || block[2] != N as f64 || !(block[4] > 0.0) { return out; }

    let h = block[4] / (N - 1) as f64;
    // Their values at the rows, and `BivariateSpline::cubic_spline_coefficients` of all of them at once
    let mut a = [[0f64; K]; N];
    for (j, a) in a.iter_mut().enumerate() {
        for axis in 0..2 { for i in 0..MESH_CELLS { for p in 0..4 {
            a[(axis * MESH_CELLS + i) * 4 + p] = block[9 + N * N * 2 + (axis * N + j) * N * 4 + p * N + i];
        } } }
    }
    let (mut mu, mut z, mut b, mut c, mut d) = ([0f64; N], [[0f64; K]; N], [[0f64; K]; N], [[0f64; K]; N], [[0f64; K]; N]);
    for i in 1..N - 1 {
        mu[i] = 1.0 / (4.0 - mu[i - 1]);
        for k in 0..K { z[i][k] = (3.0 / h * (a[i + 1][k] - 2.0 * a[i][k] + a[i - 1][k]) / h - z[i - 1][k]) * mu[i]; }
    }
    for j in (0..N - 1).rev() {
        for k in 0..K {
            c[j][k] = z[j][k] - mu[j] * c[j + 1][k];
            b[j][k] = (a[j + 1][k] - a[j][k]) / h - h / 3.0 * (c[j + 1][k] + 2.0 * c[j][k]);
            d[j][k] = (c[j + 1][k] - c[j][k]) / (3.0 * h);
        }
    }

    out.resize(MESH_PATCHES, 0.0);
    for j in 0..MESH_CELLS { for i in 0..MESH_CELLS { for axis in 0..2 { for p in 0..4 {
        let k = (axis * MESH_CELLS + i) * 4 + p;
        out.extend([a[j][k], b[j][k], c[j][k], d[j][k]]);
    } } } }
    out[0] = out.len() as f64;
    out
}
/// Whether a block has its patches (`with_patches`)
pub fn has_patches(block: &[f64]) -> bool { block.len() >= MESH_BLOCK_WITH_PATCHES && block[0] == MESH_BLOCK_WITH_PATCHES as f64 }

/// What a block with patches gives at `(x, y)`, as `BivariateSpline::interpolate` of both axes, with its derivatives by `x`
/// and by `y`. Past the first and the last row it goes on straight, and past a row's ends as the row's last polynomials do
pub fn interpolate_patches(block: &[f64], size: (f64, f64), x: f64, y: f64) -> [(f64, f64); 3] {
    const N: f64 = MESH_CELLS as f64;
    let i = ((N * x / size.0) as usize).min(MESH_CELLS - 1);
    let dx = x - size.0 * i as f64 / N;
    let inside = y.max(0.0).min(size.1);
    let j = ((N * inside / size.1) as usize).min(MESH_CELLS - 1);
    let dy = inside - size.1 * j as f64 / N;
    let past = y - inside;
    let patch: &[f64; 32] = block[MESH_PATCHES + (j * MESH_CELLS + i) * 32..][..32].try_into().unwrap();
    let axis = |c: &[f64]| -> [f64; 3] {
        // By y, and its derivative by x
        let r: [f64; 4] = std::array::from_fn(|q| c[q] + dx * (c[4 + q] + dx * (c[8 + q] + dx * c[12 + q])));
        let rx: [f64; 4] = std::array::from_fn(|q| c[4 + q] + dx * (2.0 * c[8 + q] + dx * 3.0 * c[12 + q]));
        let at = |r: &[f64; 4]| r[0] + dy * (r[1] + dy * (r[2] + dy * r[3]));
        let slope = |r: &[f64; 4]| r[1] + dy * (2.0 * r[2] + dy * 3.0 * r[3]);
        [at(&r) + slope(&r) * past, at(&rx) + slope(&rx) * past, slope(&r)]
    };
    let (vx, vy) = (axis(&patch[..16]), axis(&patch[16..]));
    [(vx[0], vy[0]), (vx[1], vy[1]), (vx[2], vy[2])]
}
pub struct BivariateSpline {
    grid_size: (usize, usize)
}

impl BivariateSpline {
    pub fn new(width: usize, height: usize) -> Self {
        assert!(width <= MAX_GRID_SIZE && height <= MAX_GRID_SIZE, "Grid size is too large");
        Self { grid_size: (width, height) }
    }

    pub fn cubic_spline_coefficients(mesh: &[f64], step: usize, offset: usize, size: f64, n: usize, a: &mut [f64], b: &mut [f64], c: &mut [f64], d: &mut [f64], alpha: &mut [f64], mu: &mut [f64], z: &mut [f64]) {
        let h = size / (n - 1) as f64;
        let inv_h = 1.0 / h;
        let three_inv_h = 3.0 * inv_h;
        let h_over_3 = h / 3.0;
        let inv_3h = 1.0 / (3.0 * h);
        for i in 0..n { a[i] = mesh[(i + offset) * step]; }
        for i in 1..n - 1 { alpha[i] = three_inv_h * (a[i + 1] - 2.0 * a[i] + a[i - 1]); }

        mu[0] = 0.0;
        z[0] = 0.0;

        for i in 1..n - 1 {
            mu[i] = 1.0 / (4.0 - mu[i - 1]);
            z[i] = (alpha[i] * inv_h - z[i - 1]) * mu[i];
        }

        c[n - 1] = 0.0;

        for j in (0..n - 1).rev() {
            c[j] = z[j] - mu[j] * c[j + 1];
            b[j] = (a[j + 1] - a[j]) * inv_h - h_over_3 * (c[j + 1] + 2.0 * c[j]);
            d[j] = (c[j + 1] - c[j]) * inv_3h;
        }
    }

    fn cubic_spline_interpolate(a: &[f64], b: &[f64], c: &[f64], d: &[f64], n: usize, x: f64, size: f64) -> f64 {
        if x <= 0.0 {
            return a[0] + b[0] * x;
        }
        if x >= size {
            let h = size / (n - 1) as f64;
            return a[n - 1] + cubic_slope(b[n - 2], c[n - 2], d[n - 2], h) * (x - size);
        }

        let i = (n - 2).min(((n as f64 - 1.0) * x / size) as usize).max(0);
        let dx = x - size * i as f64 / (n - 1) as f64;
        cubic(a[i], b[i], c[i], d[i], dx)
    }

    pub fn interpolate(&self, size_x: f64, size_y: f64, mesh: &[f64], mesh_offset: usize, x: f64, y: f64) -> f64 {
        let mut intermediate_values = [0.0; MAX_GRID_SIZE];
        let mut a = [0.0; MAX_GRID_SIZE];
        let mut b = [0.0; MAX_GRID_SIZE];
        let mut c = [0.0; MAX_GRID_SIZE];
        let mut d = [0.0; MAX_GRID_SIZE];
        let mut alpha = [0.0; MAX_GRID_SIZE - 1];
        let mut mu = [0.0; MAX_GRID_SIZE];
        let mut z = [0.0; MAX_GRID_SIZE];

        let n_x = self.grid_size.0; // 9
        let n_y = self.grid_size.1; // 9

        let i = (n_x - 2).min(((n_x as f64 - 1.0) * x / size_x) as usize).max(0);
        let dx = x - size_x * i as f64 / (n_x - 1) as f64;
        let dx2 = dx * dx;

        let grid = MAX_GRID_SIZE;          // 9
        let raw_mesh_len = n_x * n_y * 2;  // x,y pairs
        let block = grid * 4;              // per-row stride for (a,b,c,d), each length 9

        let coeff_base = 9 + raw_mesh_len + (mesh_offset * n_y * block);
        let offs = coeff_base + i;

        for j in 0..n_y {
            let row_base = offs + j * block;
            intermediate_values[j] =
                mesh[row_base + (grid * 0)]
                + mesh[row_base + (grid * 1)] * dx
                + mesh[row_base + (grid * 2)] * dx2
                + mesh[row_base + (grid * 3)] * dx2 * dx;
        }

        Self::cubic_spline_coefficients(&intermediate_values, 1, 0, size_y, n_y, &mut a, &mut b, &mut c, &mut d, &mut alpha, &mut mu, &mut z);
        Self::cubic_spline_interpolate(&a, &b, &c, &d, n_y, y, size_y)
    }
}

/// Value of the segment cubic `a + b·dx + c·dx² + d·dx³`, in the form the mesh kernels evaluate it
#[inline]
fn cubic(a: f64, b: f64, c: f64, d: f64, dx: f64) -> f64 {
    a + b * dx + c * dx * dx + d * dx * dx * dx
}
/// Its slope `b + 2c·dx + 3d·dx²`
#[inline]
fn cubic_slope(b: f64, c: f64, d: f64, dx: f64) -> f64 {
    b + 2.0 * c * dx + 3.0 * d * dx * dx
}

/// Natural cubic spline through the knots `xs` (strictly increasing, any spacing) with the values `ys`: zero second
/// derivative at both ends, continued linearly with the end slopes outside the knots. These are the boundary
/// conditions of `BivariateSpline::cubic_spline_coefficients`, the uniform-spacing special case the mesh kernels
/// mirror, and on uniform knots the two agree to rounding (see the tests). Anything built from both, like the Sony
/// lens curve and its inverse (`distortion_models::sony`), therefore meets without a kink
#[derive(Debug, Clone)]
pub struct NaturalSpline {
    xs: Vec<f64>,
    a: Vec<f64>,
    b: Vec<f64>,
    c: Vec<f64>,
    d: Vec<f64>,
}
impl NaturalSpline {
    /// `None` with fewer than two knots, mismatched lengths, or knots that are not strictly increasing
    pub fn new(xs: &[f64], ys: &[f64]) -> Option<Self> {
        let n = xs.len();
        if n < 2 || ys.len() != n || xs.windows(2).any(|w| !(w[1] > w[0])) { return None; }
        let h: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        // Thomas algorithm on the tridiagonal system for c (half the second derivative at the knots), c_0 = c_{n-1} = 0
        let (mut mu, mut z) = (vec![0.0; n], vec![0.0; n]);
        for i in 1..n - 1 {
            let alpha = 3.0 * ((ys[i + 1] - ys[i]) / h[i] - (ys[i] - ys[i - 1]) / h[i - 1]);
            let l = 2.0 * (h[i - 1] + h[i]) - h[i - 1] * mu[i - 1];
            mu[i] = h[i] / l;
            z[i] = (alpha - h[i - 1] * z[i - 1]) / l;
        }
        let (mut b, mut c, mut d) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        for j in (0..n - 1).rev() {
            c[j] = z[j] - mu[j] * c[j + 1];
            b[j] = (ys[j + 1] - ys[j]) / h[j] - h[j] * (c[j + 1] + 2.0 * c[j]) / 3.0;
            d[j] = (c[j + 1] - c[j]) / (3.0 * h[j]);
        }
        Some(Self { xs: xs.to_vec(), a: ys.to_vec(), b, c, d })
    }
    /// Value at `t`
    pub fn at(&self, t: f64) -> f64 {
        let n = self.xs.len();
        if t <= self.xs[0] {
            return self.a[0] + self.b[0] * (t - self.xs[0]);
        }
        if t >= self.xs[n - 1] {
            let h = self.xs[n - 1] - self.xs[n - 2];
            return self.a[n - 1] + cubic_slope(self.b[n - 2], self.c[n - 2], self.d[n - 2], h) * (t - self.xs[n - 1]);
        }
        let i = self.xs.partition_point(|&k| k <= t).saturating_sub(1).min(n - 2);
        cubic(self.a[i], self.b[i], self.c[i], self.d[i], t - self.xs[i])
    }
    /// Half the second derivative at every knot (`c_i`), zero at both ends
    pub fn c(&self) -> &[f64] {
        &self.c
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;

    /// A camera's mesh: the nodes of a barrel distortion, some of it off centre
    fn block(k: f64) -> Vec<f64> {
        const N: usize = MAX_GRID_SIZE;
        let size = (4240.0, 2392.0);
        let mut m = vec![MESH_BLOCK_SIZE as f64, N as f64, N as f64, size.0, size.1, 0.0, 0.0, 0.0, 0.0];
        for j in 0..N { for i in 0..N {
            let (x, y) = (size.0 * i as f64 / 8.0, size.1 * j as f64 / 8.0);
            let (u, v) = ((x - 2100.0) / 2400.0, (y - 1250.0) / 2400.0);
            let r2 = u * u + v * v;
            m.extend([x + u * k * r2 * (1.0 + 0.3 * r2) + 3.0 * (y * 0.004).sin(), y + v * k * r2 + 2.0 * (x * 0.003).cos()]);
        } }
        for axis in 0..2 { for j in 0..N {
            let (mut a, mut b, mut c, mut d, mut alpha, mut mu, mut z) = ([0.0; N], [0.0; N], [0.0; N], [0.0; N], [0.0; N - 1], [0.0; N], [0.0; N]);
            BivariateSpline::cubic_spline_coefficients(&m[9 + axis..9 + N * N * 2], 2, j * N, size.0, N, &mut a, &mut b, &mut c, &mut d, &mut alpha, &mut mu, &mut z);
            for v in [a, b, c, d] { m.extend(v); }
        } }
        assert_eq!(m.len(), MESH_BLOCK_SIZE);
        m
    }

    #[test]
    fn the_patches_are_the_spline_of_splines() {
        let size = (4240.0, 2392.0);
        for k in [-180.0, 35.0] {
            let block = block(k);
            let patched = with_patches(&block);
            assert!(has_patches(&patched) && patched[1..MESH_BLOCK_SIZE] == block[1..] && patched.len() % 4 == 0);
            let spline = BivariateSpline::new(9, 9);
            // Over the sensor and past its edges
            for j in 0..=60 { for i in 0..=60 {
                let (x, y) = (size.0 * (i as f64 / 50.0 - 0.1), size.1 * (j as f64 / 50.0 - 0.1));
                let expected = (spline.interpolate(size.0, size.1, &block, 0, x, y), spline.interpolate(size.0, size.1, &block, 1, x, y));
                let [v, by_x, by_y] = interpolate_patches(&patched, size, x, y);
                assert!((v.0 - expected.0).abs() < 1e-8 && (v.1 - expected.1).abs() < 1e-8, "{x} {y}: {v:?} {expected:?}");
                // The derivatives, by differences
                let e = 0.01;
                let at = |x, y| interpolate_patches(&patched, size, x, y)[0];
                for (d, (a, b)) in [(by_x, (at(x + e, y), at(x - e, y))), (by_y, (at(x, y + e), at(x, y - e)))] {
                    assert!((d.0 - (a.0 - b.0) / (2.0 * e)).abs() < 1e-5 && (d.1 - (a.1 - b.1) / (2.0 * e)).abs() < 1e-5);
                }
            } }
        }
        // A block of another grid stays as it is
        assert_eq!(with_patches(&[9.0; 9]), vec![9.0; 9]);
    }
}
