use crate::dng::{
    percentile_f32, read_npz_u16, srgb_u8, unpack_lri, write_npy_f32_2d, write_png_gray16,
    write_png_gray8, write_png_rgb8, CalibrationDoc, ManifestFrame, RgbCanvas,
};
use crate::gpu::WgpuContext;
use crate::lri::{CameraCalibration, ColorCal};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

// Standard CIE XYZ (D50 PCS) -> linear sRGB matrix
const XYZ_D50_TO_SRGB: [[f64; 3]; 3] = [
    [3.1338561, -1.6168667, -0.4906146],
    [-0.9787684, 1.9161415, 0.0334540],
    [0.0719453, -0.2289914, 1.4052427],
];

// ── 3x3 Linear Algebra Helpers ───────────────────────────────────────────────

pub fn mat3_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

pub fn mat3_transpose(a: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [
        [a[0][0], a[1][0], a[2][0]],
        [a[0][1], a[1][1], a[2][1]],
        [a[0][2], a[1][2], a[2][2]],
    ]
}

pub fn mat3_vec(a: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        a[0][0] * v[0] + a[0][1] * v[1] + a[0][2] * v[2],
        a[1][0] * v[0] + a[1][1] * v[1] + a[1][2] * v[2],
        a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2],
    ]
}

pub fn mat3_inv(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
    let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
    let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
    let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
    let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
    let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
    let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    let inv_det = if det.abs() > 1e-12 { 1.0 / det } else { 1.0 };
    [
        [c00 * inv_det, c10 * inv_det, c20 * inv_det],
        [c01 * inv_det, c11 * inv_det, c21 * inv_det],
        [c02 * inv_det, c12 * inv_det, c22 * inv_det],
    ]
}

pub fn scale_k(k: [[f64; 3]; 3], sx: f64, sy: f64) -> [[f64; 3]; 3] {
    let mut ks = k;
    ks[0][0] *= sx;
    ks[0][2] *= sx;
    ks[1][1] *= sy;
    ks[1][2] *= sy;
    ks
}

pub fn homography_ref_to_src(
    k_ref: [[f64; 3]; 3],
    k_src: [[f64; 3]; 3],
    r_rel: [[f64; 3]; 3],
    t_rel: [f64; 3],
    z_mm: f64,
) -> [[f64; 3]; 3] {
    let inv_z = 1.0 / z_mm;
    let mut m = r_rel;
    m[0][2] += t_rel[0] * inv_z;
    m[1][2] += t_rel[1] * inv_z;
    m[2][2] += t_rel[2] * inv_z;
    mat3_mul(mat3_mul(k_src, m), mat3_inv(k_ref))
}

pub fn extract_k_r_t(cal: &CameraCalibration) -> Result<([[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> {
    let geo = cal
        .geometry
        .as_ref()
        .with_context(|| format!("Missing geometry for {}", cal.camera_id))?;
    let k = geo
        .focus_bundles
        .iter()
        .find_map(|b| b.k)
        .with_context(|| format!("Missing intrinsics K for {}", cal.camera_id))?;
    let (r, t) = geo
        .focus_bundles
        .iter()
        .find_map(|b| Some((b.r?, b.t?)))
        .unwrap_or(([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]));
    Ok((k, r, t))
}

// ── Radiometric Prep, Resizing, Colormap & Integral-Image Box Filter ─────────

pub fn turbo_colormap(x01: &[f32]) -> Vec<u8> {
    let mut out = vec![0u8; x01.len() * 3];
    for (i, &v) in x01.iter().enumerate() {
        let x = v.clamp(0.0, 1.0);
        let r = (0.13572138
            + x * (4.61539260
                + x * (-42.66032258
                    + x * (132.13108234 + x * (-152.94239396 + x * 59.28637943)))))
            .clamp(0.0, 1.0);
        let g = (0.09140261
            + x * (2.19418839
                + x * (4.84296658
                    + x * (-14.18503333 + x * (4.27729857 + x * 2.82956604)))))
            .clamp(0.0, 1.0);
        let b = (0.10667330
            + x * (12.64194608
                + x * (-60.58204836
                    + x * (110.36276771 + x * (-89.90310912 + x * 27.34824973)))))
            .clamp(0.0, 1.0);
        out[i * 3] = (r * 255.0 + 0.5) as u8;
        out[i * 3 + 1] = (g * 255.0 + 0.5) as u8;
        out[i * 3 + 2] = (b * 255.0 + 0.5) as u8;
    }
    out
}

fn parse_bayer_red_xy(bayer_str: &str) -> (usize, usize) {
    match bayer_str.to_ascii_uppercase().find('R') {
        Some(idx) => (idx % 2, idx / 2),
        None => (0, 0),
    }
}

pub fn demosaic_rgb_half(
    w: usize,
    h: usize,
    raw_u16: &[u16],
    bayer_str: &str,
    black: f32,
    white: f32,
    d65: Option<&ColorCal>,
) -> (usize, usize, Vec<f32>, Vec<f32>) {
    let hw = w / 2;
    let hh = h / 2;
    let inv_range = 1.0 / (white - black).max(1.0);
    let (rx, ry) = parse_bayer_red_xy(bayer_str);
    let bx = 1 - rx;
    let by = 1 - ry;

    let mut r_ch = vec![0.0f32; hw * hh];
    let mut g_ch = vec![0.0f32; hw * hh];
    let mut b_ch = vec![0.0f32; hw * hh];

    r_ch.par_chunks_mut(hw)
        .zip(g_ch.par_chunks_mut(hw))
        .zip(b_ch.par_chunks_mut(hw))
        .enumerate()
        .for_each(|(y, ((rr, gr), br))| {
            let y2 = y * 2;
            for x in 0..hw {
                let x2 = x * 2;
                rr[x] = ((raw_u16[(y2 + ry) * w + (x2 + rx)] as f32 - black) * inv_range).clamp(0.0, 1.0);
                br[x] = ((raw_u16[(y2 + by) * w + (x2 + bx)] as f32 - black) * inv_range).clamp(0.0, 1.0);
                let g1 = ((raw_u16[(y2 + ry) * w + (x2 + bx)] as f32 - black) * inv_range).clamp(0.0, 1.0);
                let g2 = ((raw_u16[(y2 + by) * w + (x2 + rx)] as f32 - black) * inv_range).clamp(0.0, 1.0);
                gr[x] = 0.5 * (g1 + g2);
            }
        });

    let (r_gain, b_gain) = match (d65.and_then(|c| c.rg_ratio), d65.and_then(|c| c.bg_ratio)) {
        (Some(rg), Some(bg)) if rg > 0.1 && rg < 3.0 && bg > 0.1 && bg < 3.0 => {
            (1.0 / rg as f32, 1.0 / bg as f32)
        }
        _ => {
            let rm: f64 = r_ch.iter().map(|&v| v as f64).sum::<f64>() / r_ch.len().max(1) as f64;
            let gm: f64 = g_ch.iter().map(|&v| v as f64).sum::<f64>() / g_ch.len().max(1) as f64;
            let bm: f64 = b_ch.iter().map(|&v| v as f64).sum::<f64>() / b_ch.len().max(1) as f64;
            (
                ((gm + 1e-5) / (rm + 1e-5)) as f32,
                ((gm + 1e-5) / (bm + 1e-5)) as f32,
            )
        }
    };

    // Row-normalized ForwardMatrix -> linear sRGB when valid
    let mut c2s = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    if let Some(fm) = d65.and_then(|c| c.forward_matrix) {
        let trace = fm[0][0] + fm[1][1] + fm[2][2];
        let all_fin = fm.iter().flatten().all(|v| v.is_finite());
        if all_fin && trace > 0.5 {
            let m = mat3_mul(XYZ_D50_TO_SRGB, fm);
            for i in 0..3 {
                let s = m[i][0] + m[i][1] + m[i][2];
                let d = if s.abs() > 1e-3 { s } else { 1.0 };
                for j in 0..3 {
                    c2s[i][j] = (m[i][j] / d) as f32;
                }
            }
        }
    }

    let mut srgb = vec![0.0f32; hw * hh * 3];
    let mut luma = vec![0.0f32; hw * hh];
    srgb.par_chunks_mut(hw * 3)
        .zip(luma.par_chunks_mut(hw))
        .enumerate()
        .for_each(|(y, (srow, lrow))| {
            let off = y * hw;
            for x in 0..hw {
                let cr = r_ch[off + x] * r_gain;
                let cg = g_ch[off + x];
                let cb = b_ch[off + x] * b_gain;
                let sr = (c2s[0][0] * cr + c2s[0][1] * cg + c2s[0][2] * cb).clamp(0.0, 2.0);
                let sg = (c2s[1][0] * cr + c2s[1][1] * cg + c2s[1][2] * cb).clamp(0.0, 2.0);
                let sb = (c2s[2][0] * cr + c2s[2][1] * cg + c2s[2][2] * cb).clamp(0.0, 2.0);
                srow[x * 3] = sr;
                srow[x * 3 + 1] = sg;
                srow[x * 3 + 2] = sb;
                lrow[x] = 0.2126 * sr + 0.7152 * sg + 0.0722 * sb;
            }
        });

    (hw, hh, srgb, luma)
}

pub fn downsample_mono_half(w: usize, h: usize, raw_u16: &[u16], black: f32, white: f32) -> (usize, usize, Vec<f32>) {
    let hw = w / 2;
    let hh = h / 2;
    let inv_range = 1.0 / (white - black).max(1.0);
    let mut luma = vec![0.0f32; hw * hh];
    luma.par_chunks_mut(hw).enumerate().for_each(|(y, row)| {
        let y2 = y * 2;
        for x in 0..hw {
            let x2 = x * 2;
            let a = ((raw_u16[y2 * w + x2] as f32 - black) * inv_range).clamp(0.0, 1.0);
            let b = ((raw_u16[y2 * w + x2 + 1] as f32 - black) * inv_range).clamp(0.0, 1.0);
            let c = ((raw_u16[(y2 + 1) * w + x2] as f32 - black) * inv_range).clamp(0.0, 1.0);
            let d = ((raw_u16[(y2 + 1) * w + x2 + 1] as f32 - black) * inv_range).clamp(0.0, 1.0);
            row[x] = 0.25 * (a + b + c + d);
        }
    });
    (hw, hh, luma)
}

pub fn resize_f32_2d(src: &[f32], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<f32> {
    if sw == tw && sh == th {
        return src.to_vec();
    }
    let mut out = vec![0.0f32; tw * th];
    let sx = sw as f32 / tw.max(1) as f32;
    let sy = sh as f32 / th.max(1) as f32;
    out.par_chunks_mut(tw).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let dy = fy - y0 as f32;
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let dx = fx - x0 as f32;
            let p00 = src[y0 * sw + x0];
            let p01 = src[y0 * sw + x1];
            let p10 = src[y1 * sw + x0];
            let p11 = src[y1 * sw + x1];
            row[x] = (p00 * (1.0 - dx) + p01 * dx) * (1.0 - dy) + (p10 * (1.0 - dx) + p11 * dx) * dy;
        }
    });
    out
}

#[inline]
fn reflect_idx(i: isize, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let mut v = i;
    let max = (n - 1) as isize;
    while v < 0 || v > max {
        if v < 0 {
            v = -v - 1;
        }
        if v > max {
            v = 2 * max - v + 1;
        }
    }
    v as usize
}

/// Exact O(N) 2D box mean filter using double-precision integral image with reflect padding.
pub fn box_mean_f32(img: &[f32], w: usize, h: usize, win: usize) -> Vec<f32> {
    if win <= 1 {
        return img.to_vec();
    }
    let rad = (win / 2) as isize;
    let pw = w + 2 * (win / 2);
    let ph = h + 2 * (win / 2);
    let stride = pw + 1;
    let mut ii = vec![0.0f64; (ph + 1) * stride];

    for py in 0..ph {
        let sy = reflect_idx(py as isize - rad, h);
        let mut row_sum = 0.0f64;
        let dst_row = (py + 1) * stride;
        let prev_row = py * stride;
        for px in 0..pw {
            let sx = reflect_idx(px as isize - rad, w);
            row_sum += img[sy * w + sx] as f64;
            ii[dst_row + px + 1] = ii[prev_row + px + 1] + row_sum;
        }
    }

    let inv_area = 1.0 / ((win * win) as f64);
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let r0 = y * stride;
        let r1 = (y + win) * stride;
        for x in 0..w {
            let s = ii[r1 + x + win] - ii[r0 + x + win] - ii[r1 + x] + ii[r0 + x];
            row[x] = (s * inv_area) as f32;
        }
    });
    out
}

pub fn zncc_prep(img: &[f32], w: usize, h: usize, win: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let mu = box_mean_f32(img, w, h, win);
    let sq: Vec<f32> = img.iter().map(|&v| v * v).collect();
    let mu2 = box_mean_f32(&sq, w, h, win);
    let mut std = vec![0.0f32; w * h];
    let mut norm = vec![0.0f32; w * h];
    for i in 0..(w * h) {
        let s = (mu2[i] - mu[i] * mu[i]).max(1e-6).sqrt();
        std[i] = s;
        norm[i] = (img[i] - mu[i]) / s;
    }
    (mu, std, norm)
}

#[inline]
fn bilinear_sample_2d(img: &[f32], w: usize, h: usize, u: f32, v: f32) -> f32 {
    let u0 = u.floor().clamp(0.0, (w - 1) as f32) as usize;
    let v0 = v.floor().clamp(0.0, (h - 1) as f32) as usize;
    let u1 = (u0 + 1).min(w - 1);
    let v1 = (v0 + 1).min(h - 1);
    let du = (u - u0 as f32).clamp(0.0, 1.0);
    let dv = (v - v0 as f32).clamp(0.0, 1.0);
    let p00 = img[v0 * w + u0];
    let p01 = img[v0 * w + u1];
    let p10 = img[v1 * w + u0];
    let p11 = img[v1 * w + u1];
    (p00 * (1.0 - du) + p01 * du) * (1.0 - dv) + (p10 * (1.0 - du) + p11 * du) * dv
}

// ── Multi-Core Rayon CPU Plane-Sweep Stereo ──────────────────────────────────

pub fn plane_sweep_cpu(
    w: usize,
    h: usize,
    ref_norm: &[f32],
    ref_std: &[f32],
    src_norms: &[Vec<f32>],
    homographies_per_plane: &[Vec<[[f32; 3]; 3]>],
    min_depth_mm: f64,
    max_depth_mm: f64,
    win: usize,
) -> (Vec<f32>, Vec<f32>) {
    let npix = w * h;
    let n_planes = homographies_per_plane.len();
    let n_src = src_norms.len();
    let k_keep = if n_src > 2 { n_src - 1 } else { n_src.max(1) };

    // Compute all depth planes in parallel across CPU cores!
    let plane_costs: Vec<Vec<f32>> = homographies_per_plane
        .par_iter()
        .map(|plane_hs| {
            let mut per_view: Vec<Vec<f32>> = Vec::with_capacity(n_src);
            for (si, hm) in plane_hs.iter().enumerate() {
                let s_norm = &src_norms[si];
                let mut prod = vec![0.0f32; npix];
                let mut oob = vec![false; npix];
                for y in 0..h {
                    let yf = y as f32;
                    let row = y * w;
                    for x in 0..w {
                        let xf = x as f32;
                        let denom = (hm[2][0] * xf + hm[2][1] * yf + hm[2][2]).max(1e-6);
                        let us = (hm[0][0] * xf + hm[0][1] * yf + hm[0][2]) / denom;
                        let vs = (hm[1][0] * xf + hm[1][1] * yf + hm[1][2]) / denom;
                        let idx = row + x;
                        if us < 1.0 || us > (w as f32 - 2.0) || vs < 1.0 || vs > (h as f32 - 2.0) {
                            oob[idx] = true;
                        }
                        let warped = bilinear_sample_2d(s_norm, w, h, us, vs);
                        prod[idx] = ref_norm[idx] * warped;
                    }
                }
                let zncc = box_mean_f32(&prod, w, h, win);
                let mut c = vec![0.0f32; npix];
                for i in 0..npix {
                    c[i] = if oob[i] { 1.5 } else { 1.0 - zncc[i].clamp(-1.0, 1.0) };
                }
                per_view.push(c);
            }

            let mut agg = vec![0.0f32; npix];
            let mut tmp = [0.0f32; 8];
            for i in 0..npix {
                for si in 0..n_src {
                    tmp[si] = per_view[si][i];
                }
                if n_src > 2 {
                    tmp[..n_src].sort_unstable_by(|a, b| a.total_cmp(b));
                    let s: f32 = tmp[..k_keep].iter().sum();
                    agg[i] = s / (k_keep as f32);
                } else {
                    let s: f32 = tmp[..n_src].iter().sum();
                    agg[i] = s / (n_src.max(1) as f32);
                }
            }
            box_mean_f32(&agg, w, h, win)
        })
        .collect();

    let inv_min = 1.0 / max_depth_mm;
    let inv_max = 1.0 / min_depth_mm;

    let mut depth_map = vec![0.0f32; npix];
    let mut conf_map = vec![0.0f32; npix];

    depth_map
        .par_iter_mut()
        .zip(conf_map.par_iter_mut())
        .enumerate()
        .for_each(|(i, (d_out, c_out))| {
            let mut best_idx = 0usize;
            let mut min_cost = f32::INFINITY;
            let mut sum_cost = 0.0f32;
            for pi in 0..n_planes {
                let c = plane_costs[pi][i];
                sum_cost += c;
                if c < min_cost {
                    min_cost = c;
                    best_idx = pi;
                }
            }
            let mut sub_idx = best_idx as f64;
            if best_idx > 0 && best_idx + 1 < n_planes {
                let c0 = plane_costs[best_idx - 1][i];
                let c1 = min_cost;
                let c2 = plane_costs[best_idx + 1][i];
                let denom = (c0 - 2.0 * c1 + c2).max(1e-5);
                let delta = (0.5 * (c0 - c2) / denom).clamp(-0.5, 0.5) as f64;
                sub_idx += delta;
            }
            let frac = sub_idx / (n_planes.saturating_sub(1).max(1) as f64);
            let inv_d = inv_max + frac * (inv_min - inv_max);
            *d_out = (1.0 / inv_d.max(1e-6)) as f32;

            let mean_cost = sum_cost / (n_planes.max(1) as f32);
            let uniqueness = ((mean_cost - min_cost) / (mean_cost + 1e-4)).clamp(0.0, 1.0);
            let texture = (ref_std[i] / 0.025).clamp(0.0, 1.0);
            let match_q = (1.0 - min_cost).clamp(0.0, 1.0);
            *c_out = (match_q * uniqueness * texture).clamp(0.0, 1.0);
        });

    (depth_map, conf_map)
}

// ── Edge-Preserving Confidence-Weighted Guided Depth Refinement ──────────────

fn guided_filter_f32(guide: &[f32], src: &[f32], w: usize, h: usize, radius: usize, eps: f32) -> Vec<f32> {
    let win = 2 * radius + 1;
    let npix = w * h;
    let mean_i = box_mean_f32(guide, w, h, win);
    let mean_p = box_mean_f32(src, w, h, win);
    let ii: Vec<f32> = guide.iter().map(|&g| g * g).collect();
    let ip: Vec<f32> = guide.iter().zip(src.iter()).map(|(&g, &p)| g * p).collect();
    let corr_i = box_mean_f32(&ii, w, h, win);
    let corr_ip = box_mean_f32(&ip, w, h, win);

    let mut a = vec![0.0f32; npix];
    let mut b = vec![0.0f32; npix];
    for i in 0..npix {
        let var_i = (corr_i[i] - mean_i[i] * mean_i[i]).max(0.0);
        let cov_ip = corr_ip[i] - mean_i[i] * mean_p[i];
        let ai = cov_ip / (var_i + eps);
        a[i] = ai;
        b[i] = mean_p[i] - ai * mean_i[i];
    }
    let mean_a = box_mean_f32(&a, w, h, win);
    let mean_b = box_mean_f32(&b, w, h, win);
    (0..npix).map(|i| mean_a[i] * guide[i] + mean_b[i]).collect()
}

fn make_odd(n: usize, min_v: usize, max_v: usize) -> usize {
    let c = n.clamp(min_v, max_v);
    if c % 2 == 1 { c } else { c + 1 }
}

pub fn refine_depth_guided(
    depth_mm: &[f32],
    conf: &[f32],
    guide_luma: &[f32],
    w: usize,
    h: usize,
    min_depth_mm: f64,
    max_depth_mm: f64,
) -> Vec<f32> {
    let npix = w * h;
    let dmin = min_depth_mm as f32;
    let dmax = max_depth_mm as f32;

    let inv_d: Vec<f32> = depth_mm.iter().map(|&d| 1.0 / d.clamp(dmin, dmax)).collect();

    // Scale-aware texture energy from guide_luma so pitch-black/flat regions
    // (e.g. dark screens, blank walls) don't anchor noisy stereo matches.
    let g_p99 = percentile_f32(guide_luma, 99.0).max(1e-3);
    let g_norm: Vec<f32> = guide_luma.iter().map(|&g| (g / g_p99).clamp(0.0, 1.0)).collect();
    let tex_win = make_odd((w as f32 * 0.012).round() as usize, 5, 19);
    let (_, g_std, _) = zncc_prep(&g_norm, w, h, tex_win);

    let w0: Vec<f32> = (0..npix)
        .map(|i| {
            let c_term = ((conf[i] - 0.08) / 0.30).clamp(0.0, 1.0);
            let t_term = ((g_std[i] - 0.008) / 0.035).clamp(0.15, 1.0);
            let w_val = c_term * t_term;
            w_val * w_val
        })
        .collect();

    let mut filled = inv_d.clone();
    let mut w_cur = w0.clone();

    // Scale-aware multi-scale confidence-weighted propagation pyramid
    let wf = w as f32;
    let pyr_wins = [
        make_odd((wf * 0.14).round() as usize, 45, 181),
        make_odd((wf * 0.07).round() as usize, 25, 95),
        make_odd((wf * 0.035).round() as usize, 15, 49),
        make_odd((wf * 0.017).round() as usize, 9, 25),
    ];

    for win in pyr_wins {
        let fw: Vec<f32> = filled.iter().zip(w_cur.iter()).map(|(&f, &w)| f * w).collect();
        let num = box_mean_f32(&fw, w, h, win);
        let den = box_mean_f32(&w_cur, w, h, win);
        for i in 0..npix {
            let valid = den[i] > 1e-5;
            let interp = if valid { num[i] / den[i].max(1e-5) } else { filled[i] };
            let blend = (w0[i] * 2.5).clamp(0.0, 1.0);
            filled[i] = blend * inv_d[i] + (1.0 - blend) * interp;
            if valid && w_cur[i] < 0.12 {
                w_cur[i] = 0.12;
            }
        }
    }

    // Two-pass scale-aware edge-preserving guided filter:
    // Pass 1 (broad): smooths flat/textureless interiors to eliminate orange-peel normals.
    // Pass 2 (crisp): snaps depth discontinuities cleanly onto high-contrast guide edges.
    let rad_broad = (w / 55).clamp(9, 25);
    let rad_fine = (w / 110).clamp(5, 13);
    let broad_inv = guided_filter_f32(&g_norm, &filled, w, h, rad_broad, 1.5e-3);
    let refined_inv = guided_filter_f32(&g_norm, &broad_inv, w, h, rad_fine, 6e-4);

    let inv_lo = 1.0 / dmax;
    let inv_hi = 1.0 / dmin;
    (0..npix)
        .map(|i| {
            // Only anchor truly high-confidence textured pixels back to raw inv_d;
            // keep low-texture interiors glass-smooth from the guided filter.
            let anchor = (((conf[i] - 0.35) / 0.35).clamp(0.0, 1.0) * w0[i]).clamp(0.0, 0.75);
            let fi = (anchor * inv_d[i] + (1.0 - anchor) * refined_inv[i]).clamp(inv_lo, inv_hi);
            1.0 / fi
        })
        .collect()
}

// ── Depth-Guided 5-Sensor L-RGB Computational Fusion ─────────────────────────

fn warp_luma_by_depth(
    src: &[f32],
    depth_mm: &[f32],
    w: usize,
    h: usize,
    k_ref: [[f64; 3]; 3],
    k_src: [[f64; 3]; 3],
    r_rel: [[f64; 3]; 3],
    t_rel: [f64; 3],
) -> (Vec<f32>, Vec<bool>) {
    let mut warped = vec![0.0f32; w * h];
    let mut valid = vec![false; w * h];
    let (fx_r, fy_r, cx_r, cy_r) = (k_ref[0][0], k_ref[1][1], k_ref[0][2], k_ref[1][2]);
    let (fx_s, fy_s, cx_s, cy_s) = (k_src[0][0], k_src[1][1], k_src[0][2], k_src[1][2]);

    warped
        .par_chunks_mut(w)
        .zip(valid.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (wrow, vrow))| {
            let yd = y as f64;
            let row = y * w;
            for x in 0..w {
                let z = depth_mm[row + x] as f64;
                let xr = (x as f64 - cx_r) * z / fx_r;
                let yr = (yd - cy_r) * z / fy_r;
                let xs = r_rel[0][0] * xr + r_rel[0][1] * yr + r_rel[0][2] * z + t_rel[0];
                let ys = r_rel[1][0] * xr + r_rel[1][1] * yr + r_rel[1][2] * z + t_rel[1];
                let zs = (r_rel[2][0] * xr + r_rel[2][1] * yr + r_rel[2][2] * z + t_rel[2]).max(1e-3);
                let us = (fx_s * xs / zs + cx_s) as f32;
                let vs = (fy_s * ys / zs + cy_s) as f32;
                vrow[x] = us >= 1.0 && us <= (w as f32 - 2.0) && vs >= 1.0 && vs <= (h as f32 - 2.0);
                wrow[x] = bilinear_sample_2d(src, w, h, us, vs);
            }
        });
    (warped, valid)
}

fn warp_rgb_by_depth(
    src_rgb: &[f32],
    depth_mm: &[f32],
    w: usize,
    h: usize,
    k_ref: [[f64; 3]; 3],
    k_src: [[f64; 3]; 3],
    r_rel: [[f64; 3]; 3],
    t_rel: [f64; 3],
) -> (Vec<f32>, Vec<bool>) {
    let mut warped = vec![0.0f32; w * h * 3];
    let mut valid = vec![false; w * h];
    let (fx_r, fy_r, cx_r, cy_r) = (k_ref[0][0], k_ref[1][1], k_ref[0][2], k_ref[1][2]);
    let (fx_s, fy_s, cx_s, cy_s) = (k_src[0][0], k_src[1][1], k_src[0][2], k_src[1][2]);

    warped
        .par_chunks_mut(w * 3)
        .zip(valid.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (wrow, vrow))| {
            let yd = y as f64;
            let row = y * w;
            for x in 0..w {
                let z = depth_mm[row + x] as f64;
                let xr = (x as f64 - cx_r) * z / fx_r;
                let yr = (yd - cy_r) * z / fy_r;
                let xs = r_rel[0][0] * xr + r_rel[0][1] * yr + r_rel[0][2] * z + t_rel[0];
                let ys = r_rel[1][0] * xr + r_rel[1][1] * yr + r_rel[1][2] * z + t_rel[1];
                let zs = (r_rel[2][0] * xr + r_rel[2][1] * yr + r_rel[2][2] * z + t_rel[2]).max(1e-3);
                let us = (fx_s * xs / zs + cx_s) as f32;
                let vs = (fy_s * ys / zs + cy_s) as f32;
                vrow[x] = us >= 1.0 && us <= (w as f32 - 2.0) && vs >= 1.0 && vs <= (h as f32 - 2.0);

                let u0 = us.floor().clamp(0.0, (w - 1) as f32) as usize;
                let v0 = vs.floor().clamp(0.0, (h - 1) as f32) as usize;
                let u1 = (u0 + 1).min(w - 1);
                let v1 = (v0 + 1).min(h - 1);
                let du = (us - u0 as f32).clamp(0.0, 1.0);
                let dv = (vs - v0 as f32).clamp(0.0, 1.0);
                let i00 = (v0 * w + u0) * 3;
                let i01 = (v0 * w + u1) * 3;
                let i10 = (v1 * w + u0) * 3;
                let i11 = (v1 * w + u1) * 3;
                for c in 0..3 {
                    let top = src_rgb[i00 + c] * (1.0 - du) + src_rgb[i01 + c] * du;
                    let bot = src_rgb[i10 + c] * (1.0 - du) + src_rgb[i11 + c] * du;
                    wrow[x * 3 + c] = top * (1.0 - dv) + bot * dv;
                }
            }
        });
    (warped, valid)
}

fn robust_affine_match(src: &[f32], ref_img: &[f32], mask: &[bool]) -> Vec<f32> {
    let mut s_vals = Vec::new();
    let mut r_vals = Vec::new();
    let step = (src.len() / 120_000).max(1);
    for i in (0..src.len()).step_by(step) {
        if mask[i] {
            s_vals.push(src[i]);
            r_vals.push(ref_img[i]);
        }
    }
    if s_vals.is_empty() {
        return src.to_vec();
    }
    let s_lo = percentile_f32(&s_vals, 15.0);
    let s_hi = percentile_f32(&s_vals, 90.0);
    let r_lo = percentile_f32(&r_vals, 15.0);
    let r_hi = percentile_f32(&r_vals, 90.0);
    if (s_hi - s_lo) < 1e-4 || (r_hi - r_lo) < 1e-4 {
        let scale = (percentile_f32(&r_vals, 50.0) + 1e-5) / (percentile_f32(&s_vals, 50.0) + 1e-5);
        return src.iter().map(|&v| (v * scale).clamp(0.0, 2.0)).collect();
    }
    let gain = ((r_hi - r_lo) / (s_hi - s_lo)).clamp(0.15, 6.0);
    let offset = r_lo - gain * s_lo;
    src.iter().map(|&v| (v * gain + offset).clamp(0.0, 2.0)).collect()
}

pub fn compute_5cam_lrgb_fusion(
    w: usize,
    h: usize,
    ref_rgb: &[f32],
    ref_luma: &[f32],
    depth_mm: &[f32],
    k_ref: [[f64; 3]; 3],
    mono_sources: &[(&[f32], [[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])],
    rgb_sources: &[(&[f32], [[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])],
    conf_map: Option<&[f32]>,
) -> (Vec<f32>, Vec<f32>) {
    let npix = w * h;
    let conf_w: Vec<f32> = match conf_map {
        Some(c) => c.iter().map(|&v| (v * 3.0 + 0.15).clamp(0.15, 1.0)).collect(),
        None => vec![1.0f32; npix],
    };

    let fused_mono = if !mono_sources.is_empty() {
        let mut acc_luma: Vec<f32> = ref_luma.iter().map(|&v| v * 0.50).collect();
        let mut acc_w = vec![0.50f32; npix];
        for &(mono_img, k_s, r_s, t_s) in mono_sources {
            let (wm_raw, vmask) = warp_luma_by_depth(mono_img, depth_mm, w, h, k_ref, k_s, r_s, t_s);
            let wm = robust_affine_match(&wm_raw, ref_luma, &vmask);
            for i in 0..npix {
                if vmask[i] {
                    let diff = (wm[i] - ref_luma[i]).abs() / (ref_luma[i] + 0.03).max(0.03);
                    let w_pix = (-6.0 * diff * diff).exp() * conf_w[i] * 1.6;
                    acc_luma[i] += wm[i] * w_pix;
                    acc_w[i] += w_pix;
                }
            }
        }
        (0..npix).map(|i| acc_luma[i] / acc_w[i].max(1e-5)).collect()
    } else {
        ref_luma.to_vec()
    };

    let mut chroma_rgb = ref_rgb.to_vec();
    let mut chroma_w = vec![1.0f32; npix];
    for &(s_rgb, k_s, r_s, t_s) in rgb_sources {
        let (wr, vmask) = warp_rgb_by_depth(s_rgb, depth_mm, w, h, k_ref, k_s, r_s, t_s);
        for i in 0..npix {
            if vmask[i] {
                let wr_l = 0.2126 * wr[i * 3] + 0.7152 * wr[i * 3 + 1] + 0.0722 * wr[i * 3 + 2];
                let diff = (wr_l - ref_luma[i]).abs() / (ref_luma[i] + 0.03).max(0.03);
                let w_pix = (-6.0 * diff * diff).exp() * conf_w[i];
                chroma_rgb[i * 3] += wr[i * 3] * w_pix;
                chroma_rgb[i * 3 + 1] += wr[i * 3 + 1] * w_pix;
                chroma_rgb[i * 3 + 2] += wr[i * 3 + 2] * w_pix;
                chroma_w[i] += w_pix;
            }
        }
    }

    let mut fused_lrgb = vec![0.0f32; npix * 3];
    for i in 0..npix {
        let cw = chroma_w[i].max(1e-5);
        let cr = chroma_rgb[i * 3] / cw;
        let cg = chroma_rgb[i * 3 + 1] / cw;
        let cb = chroma_rgb[i * 3 + 2] / cw;
        let cl = (0.2126 * cr + 0.7152 * cg + 0.0722 * cb).max(1e-4);
        let sat_gate = (cl / (cl + 0.012)).clamp(0.0, 1.0);
        let fl = fused_mono[i];
        fused_lrgb[i * 3] = ((sat_gate * (cr / cl) + (1.0 - sat_gate)) * fl).clamp(0.0, 2.0);
        fused_lrgb[i * 3 + 1] = ((sat_gate * (cg / cl) + (1.0 - sat_gate)) * fl).clamp(0.0, 2.0);
        fused_lrgb[i * 3 + 2] = ((sat_gate * (cb / cl) + (1.0 - sat_gate)) * fl).clamp(0.0, 2.0);
    }
    (fused_lrgb, fused_mono)
}

// ── 3D Back-Projection, Surface Normals & Binary PLY Exporter ────────────────

pub fn compute_normals_and_xyz(depth_mm: &[f32], w: usize, h: usize, k: [[f64; 3]; 3]) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let npix = w * h;
    let fx = k[0][0] as f32;
    let fy = k[1][1] as f32;
    let cx = k[0][2] as f32;
    let cy = k[1][2] as f32;

    let mut xyz = vec![[0.0f32; 3]; npix];
    for y in 0..h {
        let yf = y as f32;
        for x in 0..w {
            let i = y * w + x;
            let z = depth_mm[i];
            xyz[i] = [(x as f32 - cx) * z / fx, (yf - cy) * z / fy, z];
        }
    }

    let mut normals = vec![[0.0f32, 0.0, -1.0]; npix];
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        let dv_scale = if y == 0 || y + 1 == h { 1.0 } else { 0.5 };
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let du_scale = if x == 0 || x + 1 == w { 1.0 } else { 0.5 };
            let a = xyz[y * w + xp];
            let b = xyz[y * w + xm];
            let du = [(a[0] - b[0]) * du_scale, (a[1] - b[1]) * du_scale, (a[2] - b[2]) * du_scale];
            let c = xyz[yp * w + x];
            let d = xyz[ym * w + x];
            let dv = [(c[0] - d[0]) * dv_scale, (c[1] - d[1]) * dv_scale, (c[2] - d[2]) * dv_scale];
            // cross(dv, du)
            let mut nx = dv[1] * du[2] - dv[2] * du[1];
            let mut ny = dv[2] * du[0] - dv[0] * du[2];
            let mut nz = dv[0] * du[1] - dv[1] * du[0];
            let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
            nx /= len;
            ny /= len;
            nz /= len;
            if nz > 0.0 {
                nx = -nx;
                ny = -ny;
                nz = -nz;
            }
            normals[y * w + x] = [nx, ny, nz];
        }
    }
    (xyz, normals)
}

pub fn write_binary_ply(
    out_path: &Path,
    xyz_mm: &[[f32; 3]],
    normals: &[[f32; 3]],
    rgb_u8: &[u8],
    valid_mask: &[bool],
    units: &str,
) -> Result<usize> {
    let scale = if units == "m" { 0.001f32 } else { 1.0f32 };
    let count = valid_mask.iter().filter(|&&v| v).count();
    let header = format!(
        "ply\n\
format binary_little_endian 1.0\n\
comment Generated by pureview-lab 3d (units={units})\n\
element vertex {count}\n\
property float x\n\
property float y\n\
property float z\n\
property float nx\n\
property float ny\n\
property float nz\n\
property uchar red\n\
property uchar green\n\
property uchar blue\n\
end_header\n"
    );

    let mut out = BufWriter::new(File::create(out_path)?);
    out.write_all(header.as_bytes())?;
    for i in 0..valid_mask.len() {
        if !valid_mask[i] {
            continue;
        }
        let p = xyz_mm[i];
        let n = normals[i];
        out.write_all(&(p[0] * scale).to_le_bytes())?;
        out.write_all(&(p[1] * scale).to_le_bytes())?;
        out.write_all(&(p[2] * scale).to_le_bytes())?;
        out.write_all(&n[0].to_le_bytes())?;
        out.write_all(&n[1].to_le_bytes())?;
        out.write_all(&n[2].to_le_bytes())?;
        out.write_all(&[rgb_u8[i * 3], rgb_u8[i * 3 + 1], rgb_u8[i * 3 + 2]])?;
    }
    out.flush()?;
    Ok(count)
}

fn render_comparison_board(
    single_rgb: &RgbCanvas,
    fused_lrgb: &RgbCanvas,
    depth_vis: &RgbCanvas,
    normals_img: &RgbCanvas,
    meta_line: &str,
    out_path: &Path,
) -> Result<()> {
    let tile_w = 720usize;
    let tile_h = 540usize;
    let hdr_h = 30usize;
    let pad = 12usize;
    let cw = 2 * tile_w + 3 * pad;
    let ch = 2 * (tile_h + hdr_h) + 3 * pad + 38;

    let mut board = RgbCanvas::new(cw, ch, [11, 14, 23]);
    board.fill_rect(0, 0, cw as i32, 34, [18, 24, 38]);
    board.draw_text(14, 13, meta_line, [0, 240, 255], 1);

    let panels: [(&str, &RgbCanvas, [u8; 3]); 4] = [
        ("1. SINGLE RGB SENSOR (A1 - REFERENCE)", single_rgb, [255, 0, 110]),
        ("2. 5-SENSOR L-RGB FUSION (3X MONO LUMA + 2X RGB CHROMA)", fused_lrgb, [0, 255, 159]),
        ("3. METRIC 2D LIGHT-FIELD DEPTH MAP (TURBO: NEAR=RED -> FAR=BLUE)", depth_vis, [255, 230, 0]),
        ("4. 3D SURFACE NORMALS (25.8MM HEXAGONAL STEREO)", normals_img, [0, 240, 255]),
    ];

    for (i, (lbl, img, col)) in panels.iter().enumerate() {
        let c = i % 2;
        let r = i / 2;
        let x0 = pad + c * (tile_w + pad);
        let y0 = 38 + pad + r * (tile_h + hdr_h + pad);
        board.stroke_rect(
            x0 as i32 - 2,
            y0 as i32 - 2,
            (x0 + tile_w) as i32 + 2,
            (y0 + hdr_h + tile_h) as i32 + 2,
            *col,
            2,
        );
        board.fill_rect(x0 as i32, y0 as i32, (x0 + tile_w) as i32, (y0 + hdr_h) as i32, [20, 26, 42]);
        board.draw_text(x0 as i32 + 8, y0 as i32 + 11, lbl, *col, 1);
        let resized = img.resize_bilinear(tile_w, tile_h);
        board.blit(&resized, x0, y0 + hdr_h);
    }

    board.save_png(out_path)
}

// ── End-to-End 5-Camera 3D Pipeline ──────────────────────────────────────────

pub struct Lri3dConfig {
    pub device: String,
    pub stereo_width: usize,
    pub planes: usize,
    pub min_depth_mm: f64,
    pub max_depth_mm: f64,
    pub window: usize,
    pub conf_thresh: f32,
    pub ply_units: String,
}

#[derive(Debug, Serialize)]
pub struct ScanStationOutputs {
    pub pointcloud: String,
    pub depth_npy: String,
    pub depth_16bit_mm: String,
    pub depth_vis: String,
    pub normals: String,
    pub confidence: String,
    pub fused_lrgb: String,
    pub fused_mono3: String,
    pub fusion_compare: String,
}

#[derive(Debug, Serialize)]
pub struct ScanStation {
    pub source: String,
    pub backend: String,
    pub reference_camera: String,
    pub source_cameras: Vec<String>,
    pub stereo_resolution: [usize; 2],
    pub fusion_resolution: [usize; 2],
    pub planes: usize,
    pub depth_range_mm: [f64; 2],
    pub median_confident_depth_mm: f64,
    pub disparity_focus_mm: Option<f64>,
    pub pointcloud_points: usize,
    pub pointcloud_units: String,
    pub elapsed_sec: f64,
    pub pose_sidecar: Option<serde_json::Value>,
    pub outputs: ScanStationOutputs,
}

struct PreparedSensor {
    meta: ManifestFrame,
    luma_half: Vec<f32>,
    srgb_half: Option<Vec<f32>>,
    w_half: usize,
    h_half: usize,
    k_half: [[f64; 3]; 3],
    r: [[f64; 3]; 3],
    t: [f64; 3],
    is_mono: bool,
}

pub fn run_lri_3d_pipeline(input_path: &Path, out_dir: Option<&Path>, cfg: &Lri3dConfig) -> Result<ScanStation> {
    let t_start = Instant::now();
    let req_dev = cfg.device.to_ascii_lowercase();
    let gpu_ctx = if req_dev == "cpu" {
        None
    } else {
        let ctx = WgpuContext::try_new();
        if ctx.is_none() && (req_dev == "gpu" || req_dev == "wgpu" || req_dev == "cuda") {
            eprintln!("[WARN] --device {req_dev} requested but no Vulkan GPU adapter found; falling back to rayon CPU.");
        }
        ctx
    };
    let backend = match &gpu_ctx {
        Some(c) => format!("wgpu-vulkan [{}]", c.adapter_name),
        None => format!("cpu-rayon ({}T)", rayon::current_num_threads()),
    };

    let mut pose_sidecar: Option<serde_json::Value> = None;
    let (work_dir, final_out): (PathBuf, PathBuf) = if input_path.is_file()
        && input_path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("lri"))
            .unwrap_or(false)
    {
        let stem = input_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let unpacked_dir = input_path.with_file_name(format!("{stem}_unpacked"));
        if !unpacked_dir.join("calibration.json").is_file() || !unpacked_dir.join("raw_stack.npz").is_file() {
            println!("[*] Unpacking {} first...", input_path.display());
            unpack_lri(input_path, &unpacked_dir, false, false, true, true)?;
        }
        let pose_path = input_path.with_file_name(format!(
            "{}.pose.json",
            input_path.file_name().unwrap_or_default().to_string_lossy()
        ));
        if pose_path.is_file() {
            pose_sidecar = serde_json::from_str(&fs::read_to_string(&pose_path)?).ok();
        }
        let fout = out_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| input_path.with_file_name(format!("{stem}_3d")));
        (unpacked_dir, fout)
    } else {
        let fout = out_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| input_path.join("3d_lab"));
        (input_path.to_path_buf(), fout)
    };

    let cal_path = work_dir.join("calibration.json");
    let npz_path = work_dir.join("raw_stack.npz");
    if !cal_path.is_file() || !npz_path.is_file() {
        bail!(
            "Expected calibration.json and raw_stack.npz in {}. Run `pureview-lab unpack <file.lri> --save-npz` or pass the .lri directly.",
            work_dir.display()
        );
    }

    let cal_doc: CalibrationDoc = serde_json::from_str(&fs::read_to_string(&cal_path)?)?;
    let raw_npz = read_npz_u16(&npz_path)?;

    if pose_sidecar.is_none() && !cal_doc.source_lri.is_empty() {
        let src_p = Path::new(&cal_doc.source_lri);
        if let Some(fname) = src_p.file_name() {
            let cand = src_p.with_file_name(format!("{}.pose.json", fname.to_string_lossy()));
            if cand.is_file() {
                pose_sidecar = serde_json::from_str(&fs::read_to_string(&cand)?).ok();
            }
        }
    }

    let mut frames_by_cid: BTreeMap<String, ManifestFrame> = BTreeMap::new();
    for fr in &cal_doc.frames {
        if !frames_by_cid.contains_key(&fr.camera_id) || fr.frame_index == 0 {
            frames_by_cid.insert(fr.camera_id.clone(), fr.clone());
        }
    }
    let ref_cid = if frames_by_cid.contains_key(&cal_doc.reference_camera) {
        cal_doc.reference_camera.clone()
    } else {
        frames_by_cid
            .keys()
            .next()
            .cloned()
            .context("No camera frames found in calibration.json")?
    };

    println!(
        "[*] pureview-lab 3d | backend={} | ref={} | sensors={} | planes={} [{:.0}..{:.0} mm]",
        backend,
        ref_cid,
        frames_by_cid.len(),
        cfg.planes,
        cfg.min_depth_mm,
        cfg.max_depth_mm
    );

    // 1. Radiometrically prepare all 5 sensors at half-res (2016x1508)
    let mut prepared: BTreeMap<String, PreparedSensor> = BTreeMap::new();
    for (cid, fr) in &frames_by_cid {
        let (rh, rw, raw) = raw_npz
            .get(&fr.stem)
            .with_context(|| format!("Missing {} in raw_stack.npz", fr.stem))?;
        let black = fr.stats.black_level as f32;
        let white = fr.stats.white_level as f32;
        let cal_entry = cal_doc
            .calibrations
            .get(cid)
            .with_context(|| format!("Missing calibration for {cid}"))?;
        let (k_full, r_cam, t_cam) = extract_k_r_t(cal_entry)?;

        let (w_half, h_half, srgb_half, luma_half) = if fr.is_mono {
            let (wh, hh, l) = downsample_mono_half(*rw, *rh, raw, black, white);
            (wh, hh, None, l)
        } else {
            let d65 = cal_entry.color.iter().find(|c| c.illuminant == "D65");
            let (wh, hh, srgb, l) = demosaic_rgb_half(*rw, *rh, raw, &fr.bayer_pattern, black, white, d65);
            (wh, hh, Some(srgb), l)
        };

        let k_half = scale_k(k_full, w_half as f64 / fr.width as f64, h_half as f64 / fr.height as f64);
        prepared.insert(
            cid.clone(),
            PreparedSensor {
                meta: fr.clone(),
                luma_half,
                srgb_half,
                w_half,
                h_half,
                k_half,
                r: r_cam,
                t: t_cam,
                is_mono: fr.is_mono,
            },
        );
    }

    let ref_p = prepared.get(&ref_cid).unwrap();
    let w_half = ref_p.w_half;
    let h_half = ref_p.h_half;
    let r_ref = ref_p.r;
    let t_ref = ref_p.t;

    // 2. Stereo working resolution & plane-sweep homographies
    let sw = cfg.stereo_width.min(w_half);
    let sh = ((h_half as f64) * (sw as f64 / w_half as f64)).round() as usize;
    let sx_s = sw as f64 / w_half as f64;
    let sy_s = sh as f64 / h_half as f64;
    let k_ref_s = scale_k(ref_p.k_half, sx_s, sy_s);
    let ref_luma_s = resize_f32_2d(&ref_p.luma_half, w_half, h_half, sw, sh);

    let mut src_imgs_s: Vec<Vec<f32>> = Vec::new();
    let mut src_geom_s: Vec<([[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> = Vec::new();
    let mut src_ids: Vec<String> = Vec::new();
    for (cid, p) in &prepared {
        if cid == &ref_cid {
            continue;
        }
        let r_rel = mat3_mul(p.r, mat3_transpose(r_ref));
        let rt_ref = mat3_vec(r_rel, t_ref);
        let t_rel = [p.t[0] - rt_ref[0], p.t[1] - rt_ref[1], p.t[2] - rt_ref[2]];
        let k_s_s = scale_k(p.k_half, sx_s, sy_s);
        src_imgs_s.push(resize_f32_2d(&p.luma_half, p.w_half, p.h_half, sw, sh));
        src_geom_s.push((k_s_s, r_rel, t_rel));
        src_ids.push(cid.clone());
    }

    let base_win = if cfg.window % 2 == 1 { cfg.window } else { cfg.window + 1 };
    let win = if sw > 850 {
        make_odd(((base_win as f64) * (sw as f64 / 800.0)).round() as usize, base_win, 19)
    } else {
        base_win
    };
    let (_, ref_std, ref_norm) = zncc_prep(&ref_luma_s, sw, sh, win);
    let src_norms: Vec<Vec<f32>> = src_imgs_s
        .par_iter()
        .map(|s| zncc_prep(s, sw, sh, win).2)
        .collect();

    let inv_max = 1.0 / cfg.min_depth_mm;
    let inv_min = 1.0 / cfg.max_depth_mm;
    let homographies_per_plane: Vec<Vec<[[f32; 3]; 3]>> = (0..cfg.planes)
        .map(|pi| {
            let frac = pi as f64 / cfg.planes.saturating_sub(1).max(1) as f64;
            let z_mm = 1.0 / (inv_max + frac * (inv_min - inv_max));
            src_geom_s
                .iter()
                .map(|&(k_s, r_s, t_s)| {
                    let h64 = homography_ref_to_src(k_ref_s, k_s, r_s, t_s, z_mm);
                    [
                        [h64[0][0] as f32, h64[0][1] as f32, h64[0][2] as f32],
                        [h64[1][0] as f32, h64[1][1] as f32, h64[1][2] as f32],
                        [h64[2][0] as f32, h64[2][1] as f32, h64[2][2] as f32],
                    ]
                })
                .collect()
        })
        .collect();

    let t0 = Instant::now();
    let (depth_raw_s, conf_s) = if let Some(ctx) = &gpu_ctx {
        match ctx.run_plane_sweep_stereo(
            sw,
            sh,
            win,
            &ref_norm,
            &ref_std,
            &src_norms,
            &homographies_per_plane,
            cfg.min_depth_mm,
            cfg.max_depth_mm,
        ) {
            Ok(res) => res,
            Err(err) => {
                eprintln!("[WARN] GPU stereo dispatch failed ({err}); falling back to rayon CPU.");
                plane_sweep_cpu(
                    sw,
                    sh,
                    &ref_norm,
                    &ref_std,
                    &src_norms,
                    &homographies_per_plane,
                    cfg.min_depth_mm,
                    cfg.max_depth_mm,
                    win,
                )
            }
        }
    } else {
        plane_sweep_cpu(
            sw,
            sh,
            &ref_norm,
            &ref_std,
            &src_norms,
            &homographies_per_plane,
            cfg.min_depth_mm,
            cfg.max_depth_mm,
            win,
        )
    };
    let depth_s = refine_depth_guided(&depth_raw_s, &conf_s, &ref_luma_s, sw, sh, cfg.min_depth_mm, cfg.max_depth_mm);
    let t_stereo = t0.elapsed().as_secs_f64();
    println!(
        "  [+] 5-camera plane-sweep + guided edge refinement ({}x{} x {} planes, src={:?}) done in {:.2}s",
        sw, sh, cfg.planes, src_ids, t_stereo
    );

    // 3. Upsample refined metric depth & confidence to half-res (2016x1508) for 5-sensor L-RGB fusion
    let depth_half = resize_f32_2d(&depth_s, sw, sh, w_half, h_half);
    let conf_half = resize_f32_2d(&conf_s, sw, sh, w_half, h_half);

    let mut mono_sources: Vec<(&[f32], [[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> = Vec::new();
    let mut rgb_sources: Vec<(&[f32], [[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> = Vec::new();
    for (cid, p) in &prepared {
        if cid == &ref_cid {
            continue;
        }
        let r_rel = mat3_mul(p.r, mat3_transpose(r_ref));
        let rt_ref = mat3_vec(r_rel, t_ref);
        let t_rel = [p.t[0] - rt_ref[0], p.t[1] - rt_ref[1], p.t[2] - rt_ref[2]];
        if p.is_mono {
            mono_sources.push((&p.luma_half, p.k_half, r_rel, t_rel));
        } else if let Some(srgb) = &p.srgb_half {
            rgb_sources.push((srgb, p.k_half, r_rel, t_rel));
        }
    }

    let fallback_ref_srgb: Vec<f32>;
    let ref_srgb_half: &[f32] = match &ref_p.srgb_half {
        Some(s) => s,
        None => {
            fallback_ref_srgb = ref_p.luma_half.iter().flat_map(|&v| [v, v, v]).collect();
            &fallback_ref_srgb
        }
    };

    let t1 = Instant::now();
    let (fused_lrgb, fused_mono) = compute_5cam_lrgb_fusion(
        w_half,
        h_half,
        ref_srgb_half,
        &ref_p.luma_half,
        &depth_half,
        ref_p.k_half,
        &mono_sources,
        &rgb_sources,
        Some(&conf_half),
    );
    let t_fuse = t1.elapsed().as_secs_f64();
    println!("  [+] 5-sensor L-RGB + 3-mono fusion ({}x{}) done in {:.2}s", w_half, h_half, t_fuse);

    let p99 = percentile_f32(&fused_lrgb, 99.5);
    let gain = 0.92 / p99.max(0.05);
    let single_u8: Vec<u8> = ref_srgb_half.iter().map(|&v| srgb_u8(v * gain)).collect();
    let fused_u8: Vec<u8> = fused_lrgb.iter().map(|&v| srgb_u8(v * gain)).collect();
    let mono_gain = 0.92 / percentile_f32(&fused_mono, 99.5).max(0.05);
    let mono3_u8: Vec<u8> = fused_mono.iter().map(|&v| srgb_u8(v * mono_gain)).collect();

    let single_canvas = RgbCanvas::from_rgb(w_half, h_half, single_u8);
    let fused_canvas = RgbCanvas::from_rgb(w_half, h_half, fused_u8);
    let fused_s_canvas = fused_canvas.resize_bilinear(sw, sh);

    // 4. 3D Point Cloud + Surface Normals at stereo resolution
    let (xyz_s, normals_s) = compute_normals_and_xyz(&depth_s, sw, sh, k_ref_s);

    let border = (win / 2 + 1).max(4);
    let mut valid_pts = vec![false; sw * sh];
    for y in border..(sh.saturating_sub(border)) {
        for x in border..(sw.saturating_sub(border)) {
            let i = y * sw + x;
            let z = depth_s[i];
            let dz_dx = 0.5 * (depth_s[y * sw + x + 1] - depth_s[y * sw + x - 1]);
            let dz_dy = 0.5 * (depth_s[(y + 1) * sw + x] - depth_s[(y - 1) * sw + x]);
            let grad_z = (dz_dx * dz_dx + dz_dy * dz_dy).sqrt();
            if conf_s[i] >= cfg.conf_thresh
                && grad_z < 0.08 * z
                && (z as f64) > cfg.min_depth_mm * 1.02
                && (z as f64) < cfg.max_depth_mm * 0.98
            {
                valid_pts[i] = true;
            }
        }
    }

    let inv_vis: Vec<f32> = depth_s
        .iter()
        .map(|&d| 1.0 / d.clamp(cfg.min_depth_mm as f32, cfg.max_depth_mm as f32))
        .collect();
    let valid_inv: Vec<f32> = inv_vis
        .iter()
        .zip(valid_pts.iter())
        .filter_map(|(&v, &ok)| if ok { Some(v) } else { None })
        .collect();
    let (mut lo, mut hi) = if !valid_inv.is_empty() {
        (percentile_f32(&valid_inv, 2.0), percentile_f32(&valid_inv, 98.0))
    } else {
        ((1.0 / cfg.max_depth_mm) as f32, (1.0 / cfg.min_depth_mm) as f32)
    };
    if hi <= lo + 1e-7 {
        lo = (1.0 / cfg.max_depth_mm) as f32;
        hi = (1.0 / cfg.min_depth_mm) as f32;
    }
    let norm_vis: Vec<f32> = inv_vis.iter().map(|&v| (v - lo) / (hi - lo)).collect();
    let depth_vis_u8 = turbo_colormap(&norm_vis);
    let normals_u8: Vec<u8> = normals_s
        .iter()
        .flat_map(|n| {
            [
                ((n[0] * 0.5 + 0.5) * 255.0).clamp(0.0, 255.0) as u8,
                ((n[1] * 0.5 + 0.5) * 255.0).clamp(0.0, 255.0) as u8,
                ((n[2] * 0.5 + 0.5) * 255.0).clamp(0.0, 255.0) as u8,
            ]
        })
        .collect();
    let depth_u16: Vec<u16> = depth_s.iter().map(|&d| d.round().clamp(0.0, 65535.0) as u16).collect();
    let conf_u8: Vec<u8> = conf_s.iter().map(|&c| (c * 255.0).clamp(0.0, 255.0) as u8).collect();

    // 5. Save all 10 deliverables
    fs::create_dir_all(&final_out)?;
    write_npy_f32_2d(&final_out.join("depth_mm.npy"), sh, sw, &depth_s)?;
    write_png_gray16(&final_out.join("depth_16bit_mm.png"), sw, sh, &depth_u16)?;
    write_png_rgb8(&final_out.join("depth_vis.png"), sw, sh, &depth_vis_u8)?;
    write_png_gray8(&final_out.join("confidence.png"), sw, sh, &conf_u8)?;
    write_png_rgb8(&final_out.join("normals.png"), sw, sh, &normals_u8)?;
    fused_canvas.save_png(&final_out.join("fused_lrgb.png"))?;
    write_png_gray8(&final_out.join("fused_mono3.png"), w_half, h_half, &mono3_u8)?;

    let ply_path = final_out.join("pointcloud.ply");
    let n_pts = write_binary_ply(&ply_path, &xyz_s, &normals_s, &fused_s_canvas.data, &valid_pts, &cfg.ply_units)?;

    let valid_depths: Vec<f32> = depth_s
        .iter()
        .zip(valid_pts.iter())
        .filter_map(|(&d, &ok)| if ok { Some(d) } else { None })
        .collect();
    let med_depth = if !valid_depths.is_empty() {
        percentile_f32(&valid_depths, 50.0) as f64
    } else {
        percentile_f32(&depth_s, 50.0) as f64
    };
    let elapsed = t_start.elapsed().as_secs_f64();

    let depth_vis_canvas = RgbCanvas::from_rgb(sw, sh, depth_vis_u8);
    let normals_canvas = RgbCanvas::from_rgb(sw, sh, normals_u8);
    let work_name = work_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "scan".into());
    let meta_line = format!(
        "AOP-09 RUST 3D LAB [{}] :: {} | MEDIAN={:.0}MM | PTS={} | {:.2}S",
        backend.to_ascii_uppercase(),
        work_name,
        med_depth,
        n_pts,
        elapsed
    );
    render_comparison_board(
        &single_canvas,
        &fused_canvas,
        &depth_vis_canvas,
        &normals_canvas,
        &meta_line,
        &final_out.join("fusion_compare.png"),
    )?;

    let station = ScanStation {
        source: input_path.display().to_string(),
        backend: backend.clone(),
        reference_camera: ref_cid,
        source_cameras: src_ids,
        stereo_resolution: [sw, sh],
        fusion_resolution: [w_half, h_half],
        planes: cfg.planes,
        depth_range_mm: [cfg.min_depth_mm, cfg.max_depth_mm],
        median_confident_depth_mm: (med_depth * 10.0).round() / 10.0,
        disparity_focus_mm: ref_p.meta.disparity_focus_mm,
        pointcloud_points: n_pts,
        pointcloud_units: cfg.ply_units.clone(),
        elapsed_sec: (elapsed * 100.0).round() / 100.0,
        pose_sidecar,
        outputs: ScanStationOutputs {
            pointcloud: "pointcloud.ply".into(),
            depth_npy: "depth_mm.npy".into(),
            depth_16bit_mm: "depth_16bit_mm.png".into(),
            depth_vis: "depth_vis.png".into(),
            normals: "normals.png".into(),
            confidence: "confidence.png".into(),
            fused_lrgb: "fused_lrgb.png".into(),
            fused_mono3: "fused_mono3.png".into(),
            fusion_compare: "fusion_compare.png".into(),
        },
    };
    fs::write(
        final_out.join("scan_station.json"),
        serde_json::to_string_pretty(&station)?,
    )?;

    println!(
        "[+] Median confident depth: {:.1} mm (ASIC AF disparity_focus_mm={:?})",
        med_depth, ref_p.meta.disparity_focus_mm
    );
    println!("[+] Wrote {} colored 3D points -> {}", n_pts, ply_path.display());
    println!(
        "[+] Wrote 2x2 studio review board -> {}",
        final_out.join("fusion_compare.png").display()
    );
    println!("[+] Total elapsed: {:.2}s ({})", elapsed, backend);
    Ok(station)
}
