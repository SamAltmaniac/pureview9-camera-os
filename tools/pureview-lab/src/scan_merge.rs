//! Multi-Station 3D Scanner Merger (`pureview-lab scan-merge` / `pureview-scan-merge`).
//!
//! Combines 2+ Nokia 9 PureView `.lri` captures (or `*_3d/` station folders) into:
//!  - `merged_cloud.ply`  : unified metric binary PLY (voxel-fused + normal-oriented + denoised)
//!  - `transforms.json`   : Nerfstudio / 3D Gaussian Splatting (3DGS) camera poses + intrinsics
//!  - `merge_report.json` : per-station ICP RMSE, inliers, pose deltas, and bounding box (mm)
//!
//! Seeds each station's 6-DOF pose from `RigSensorHub` 9-DOF IMU quaternions + `bosch_bmp285`
//! barometer `ΔALT` priors (or turntable angle steps), then refines alignment with multi-scale
//! trimmed Point-to-Plane + Point-to-Point Gauss-Newton ICP parallelized with `rayon`.

use crate::stereo3d::{run_lri_3d_pipeline, Lri3dConfig};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Point3D {
    pub p: [f32; 3],
    pub n: [f32; 3],
    pub rgb: [u8; 3],
}

#[derive(Debug, Clone)]
pub struct RigidTransform {
    pub r: [[f64; 3]; 3],
    pub t: [f64; 3],
}

impl RigidTransform {
    pub fn identity() -> Self {
        Self {
            r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            t: [0.0, 0.0, 0.0],
        }
    }

    #[inline]
    pub fn apply_point(&self, p: [f32; 3]) -> [f32; 3] {
        let (x, y, z) = (p[0] as f64, p[1] as f64, p[2] as f64);
        [
            (self.r[0][0] * x + self.r[0][1] * y + self.r[0][2] * z + self.t[0]) as f32,
            (self.r[1][0] * x + self.r[1][1] * y + self.r[1][2] * z + self.t[1]) as f32,
            (self.r[2][0] * x + self.r[2][1] * y + self.r[2][2] * z + self.t[2]) as f32,
        ]
    }

    #[inline]
    pub fn apply_normal(&self, n: [f32; 3]) -> [f32; 3] {
        let (x, y, z) = (n[0] as f64, n[1] as f64, n[2] as f64);
        let nx = self.r[0][0] * x + self.r[0][1] * y + self.r[0][2] * z;
        let ny = self.r[1][0] * x + self.r[1][1] * y + self.r[1][2] * z;
        let nz = self.r[2][0] * x + self.r[2][1] * y + self.r[2][2] * z;
        let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-9);
        [(nx / len) as f32, (ny / len) as f32, (nz / len) as f32]
    }

    pub fn compose(&self, other: &RigidTransform) -> RigidTransform {
        // self * other
        let r = mat3_mul(self.r, other.r);
        let rt = mat3_vec(self.r, other.t);
        RigidTransform {
            r,
            t: [self.t[0] + rt[0], self.t[1] + rt[1], self.t[2] + rt[2]],
        }
    }

    pub fn to_mat4_rows(&self) -> [[f64; 4]; 4] {
        [
            [self.r[0][0], self.r[0][1], self.r[0][2], self.t[0]],
            [self.r[1][0], self.r[1][1], self.r[1][2], self.t[1]],
            [self.r[2][0], self.r[2][1], self.r[2][2], self.t[2]],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }
}

#[derive(Debug, Clone)]
pub struct ScanMergeConfig {
    pub inputs: Vec<PathBuf>,
    pub out_dir: PathBuf,
    pub voxel_mm: f32,
    pub max_corr_mm: f32,
    pub icp_iters: usize,
    pub turntable_step_deg: Option<f64>,
    pub use_imu_prior: bool,
    pub sor_k: usize,
    pub sor_std: f32,
    pub stereo_width: usize,
    pub planes: usize,
    pub cpu_only: bool,
}

#[derive(Debug, Clone)]
pub struct StationData {
    pub name: String,
    pub points: Vec<Point3D>,
    pub imu_quat: Option<[f64; 4]>, // [qx, qy, qz, qw]
    pub delta_alt_m: Option<f64>,
    pub fused_image: Option<PathBuf>,
    pub intrinsics: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct IcpResult {
    pub transform: RigidTransform,
    pub rmse_mm: f64,
    pub inliers: usize,
    pub iterations: usize,
}

// ── Binary Little-Endian PLY I/O ─────────────────────────────────────────────

pub fn read_ply_points(path: &Path) -> Result<Vec<Point3D>> {
    let f = File::open(path).with_context(|| format!("Failed to open PLY {}", path.display()))?;
    let mut reader = BufReader::new(f);
    let mut vertex_count = 0usize;
    let mut is_binary_le = false;
    let mut has_normals = false;
    let mut has_color = false;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            bail!("Unexpected EOF while reading PLY header in {}", path.display());
        }
        let t = line.trim();
        if t.starts_with("format binary_little_endian") {
            is_binary_le = true;
        } else if let Some(rest) = t.strip_prefix("element vertex ") {
            vertex_count = rest.trim().parse().unwrap_or(0);
        } else if t == "property float nx" {
            has_normals = true;
        } else if t == "property uchar red" {
            has_color = true;
        } else if t == "end_header" {
            break;
        }
    }

    if !is_binary_le {
        bail!("Only binary_little_endian PLY is supported (got {})", path.display());
    }

    let stride = 12 + if has_normals { 12 } else { 0 } + if has_color { 3 } else { 0 };
    let mut buf = vec![0u8; vertex_count * stride];
    reader.read_exact(&mut buf)?;

    let mut pts = Vec::with_capacity(vertex_count);
    for i in 0..vertex_count {
        let base = i * stride;
        let x = f32::from_le_bytes(buf[base..base + 4].try_into().unwrap());
        let y = f32::from_le_bytes(buf[base + 4..base + 8].try_into().unwrap());
        let z = f32::from_le_bytes(buf[base + 8..base + 12].try_into().unwrap());
        let mut off = base + 12;
        let n = if has_normals {
            let nx = f32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
            let ny = f32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
            let nz = f32::from_le_bytes(buf[off + 8..off + 12].try_into().unwrap());
            off += 12;
            [nx, ny, nz]
        } else {
            [0.0, 0.0, -1.0]
        };
        let rgb = if has_color {
            [buf[off], buf[off + 1], buf[off + 2]]
        } else {
            [200, 200, 200]
        };
        if x.is_finite() && y.is_finite() && z.is_finite() {
            pts.push(Point3D {
                p: [x, y, z],
                n,
                rgb,
            });
        }
    }
    Ok(pts)
}

pub fn write_ply_points(path: &Path, points: &[Point3D]) -> Result<()> {
    let f = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut w = BufWriter::new(f);
    write!(
        w,
        "ply\n\
         format binary_little_endian 1.0\n\
         comment PureView 9 Camera OS Multi-Station 3D Scan (units: millimeters)\n\
         element vertex {}\n\
         property float x\n\
         property float y\n\
         property float z\n\
         property float nx\n\
         property float ny\n\
         property float nz\n\
         property uchar red\n\
         property uchar green\n\
         property uchar blue\n\
         end_header\n",
        points.len()
    )?;
    for pt in points {
        w.write_all(&pt.p[0].to_le_bytes())?;
        w.write_all(&pt.p[1].to_le_bytes())?;
        w.write_all(&pt.p[2].to_le_bytes())?;
        w.write_all(&pt.n[0].to_le_bytes())?;
        w.write_all(&pt.n[1].to_le_bytes())?;
        w.write_all(&pt.n[2].to_le_bytes())?;
        w.write_all(&pt.rgb)?;
    }
    w.flush()?;
    Ok(())
}

// ── Linear Algebra & Rotation Utilities ──────────────────────────────────────

fn mat3_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

fn mat3_transpose(a: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [
        [a[0][0], a[1][0], a[2][0]],
        [a[0][1], a[1][1], a[2][1]],
        [a[0][2], a[1][2], a[2][2]],
    ]
}

fn mat3_vec(a: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        a[0][0] * v[0] + a[0][1] * v[1] + a[0][2] * v[2],
        a[1][0] * v[0] + a[1][1] * v[1] + a[1][2] * v[2],
        a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2],
    ]
}

pub fn quat_xyzw_to_mat3(q: [f64; 4]) -> [[f64; 3]; 3] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3])
        .sqrt()
        .max(1e-12);
    let (x, y, z, w) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

fn rodrigues(rx: f64, ry: f64, rz: f64) -> [[f64; 3]; 3] {
    let theta = (rx * rx + ry * ry + rz * rz).sqrt();
    if theta < 1e-12 {
        return [[1.0, -rz, ry], [rz, 1.0, -rx], [-ry, rx, 1.0]];
    }
    let (ux, uy, uz) = (rx / theta, ry / theta, rz / theta);
    let c = theta.cos();
    let s = theta.sin();
    let t = 1.0 - c;
    [
        [t * ux * ux + c, t * ux * uy - s * uz, t * ux * uz + s * uy],
        [t * ux * uy + s * uz, t * uy * uy + c, t * uy * uz - s * ux],
        [t * ux * uz - s * uy, t * uy * uz + s * ux, t * uz * uz + c],
    ]
}

fn orthonormalize(r: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut c0 = [r[0][0], r[1][0], r[2][0]];
    let l0 = (c0[0] * c0[0] + c0[1] * c0[1] + c0[2] * c0[2]).sqrt().max(1e-12);
    for v in &mut c0 {
        *v /= l0;
    }
    let mut c1 = [r[0][1], r[1][1], r[2][1]];
    let d01 = c0[0] * c1[0] + c0[1] * c1[1] + c0[2] * c1[2];
    for i in 0..3 {
        c1[i] -= d01 * c0[i];
    }
    let l1 = (c1[0] * c1[0] + c1[1] * c1[1] + c1[2] * c1[2]).sqrt().max(1e-12);
    for v in &mut c1 {
        *v /= l1;
    }
    // c2 = c0 x c1
    let c2 = [
        c0[1] * c1[2] - c0[2] * c1[1],
        c0[2] * c1[0] - c0[0] * c1[2],
        c0[0] * c1[1] - c0[1] * c1[0],
    ];
    [
        [c0[0], c1[0], c2[0]],
        [c0[1], c1[1], c2[1]],
        [c0[2], c1[2], c2[2]],
    ]
}

fn solve_6x6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> Option<[f64; 6]> {
    for col in 0..6 {
        let mut pivot = col;
        let mut max_v = a[col][col].abs();
        for row in (col + 1)..6 {
            let v = a[row][col].abs();
            if v > max_v {
                max_v = v;
                pivot = row;
            }
        }
        if max_v < 1e-12 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for row in (col + 1)..6 {
            let factor = a[row][col] / diag;
            if factor.abs() < 1e-15 {
                continue;
            }
            for k in col..6 {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0f64; 6];
    for i in (0..6).rev() {
        let mut s = b[i];
        for j in (i + 1)..6 {
            s -= a[i][j] * x[j];
        }
        x[i] = s / a[i][i];
    }
    Some(x)
}

fn cloud_centroid(pts: &[Point3D]) -> [f64; 3] {
    if pts.is_empty() {
        return [0.0; 3];
    }
    let mut s = [0.0f64; 3];
    for pt in pts {
        s[0] += pt.p[0] as f64;
        s[1] += pt.p[1] as f64;
        s[2] += pt.p[2] as f64;
    }
    let inv = 1.0 / pts.len() as f64;
    [s[0] * inv, s[1] * inv, s[2] * inv]
}

// ── Spatial Hash Grid for Fast Nearest Neighbor Search ───────────────────────

struct SpatialGrid<'a> {
    pts: &'a [Point3D],
    cell_size: f32,
    inv_cell: f32,
    cells: HashMap<(i32, i32, i32), Vec<usize>>,
}

impl<'a> SpatialGrid<'a> {
    fn new(pts: &'a [Point3D], cell_size: f32) -> Self {
        let cs = cell_size.max(0.25);
        let inv_cell = 1.0 / cs;
        let mut cells: HashMap<(i32, i32, i32), Vec<usize>> = HashMap::with_capacity(pts.len() / 2);
        for (i, pt) in pts.iter().enumerate() {
            let key = (
                (pt.p[0] * inv_cell).floor() as i32,
                (pt.p[1] * inv_cell).floor() as i32,
                (pt.p[2] * inv_cell).floor() as i32,
            );
            cells.entry(key).or_default().push(i);
        }
        Self {
            pts,
            cell_size: cs,
            inv_cell,
            cells,
        }
    }

    fn nearest_within(&self, q: [f32; 3], max_dist: f32) -> Option<(usize, f32)> {
        let cx = (q[0] * self.inv_cell).floor() as i32;
        let cy = (q[1] * self.inv_cell).floor() as i32;
        let cz = (q[2] * self.inv_cell).floor() as i32;
        let r = ((max_dist / self.cell_size).ceil() as i32).clamp(1, 2);
        let mut best_d2 = max_dist * max_dist;
        let mut best_idx = None;

        for dx in -r..=r {
            for dy in -r..=r {
                for dz in -r..=r {
                    if let Some(bucket) = self.cells.get(&(cx + dx, cy + dy, cz + dz)) {
                        for &idx in bucket {
                            let tp = self.pts[idx].p;
                            let ex = tp[0] - q[0];
                            let ey = tp[1] - q[1];
                            let ez = tp[2] - q[2];
                            let d2 = ex * ex + ey * ey + ez * ez;
                            if d2 < best_d2 {
                                best_d2 = d2;
                                best_idx = Some(idx);
                            }
                        }
                    }
                }
            }
        }
        best_idx.map(|idx| (idx, best_d2))
    }
}

// ── Multi-Scale Trimmed Point-to-Plane + Point-to-Point ICP ──────────────────

pub fn voxel_downsample(pts: &[Point3D], voxel_mm: f32) -> Vec<Point3D> {
    if voxel_mm <= 0.0 || pts.is_empty() {
        return pts.to_vec();
    }
    let inv = 1.0 / voxel_mm;
    let mut acc: HashMap<(i32, i32, i32), ([f64; 3], [f64; 3], [f64; 3], usize)> =
        HashMap::with_capacity(pts.len() / 2);

    for pt in pts {
        let key = (
            (pt.p[0] * inv).floor() as i32,
            (pt.p[1] * inv).floor() as i32,
            (pt.p[2] * inv).floor() as i32,
        );
        let e = acc.entry(key).or_insert(([0.0; 3], [0.0; 3], [0.0; 3], 0));
        e.0[0] += pt.p[0] as f64;
        e.0[1] += pt.p[1] as f64;
        e.0[2] += pt.p[2] as f64;
        e.1[0] += pt.n[0] as f64;
        e.1[1] += pt.n[1] as f64;
        e.1[2] += pt.n[2] as f64;
        e.2[0] += pt.rgb[0] as f64;
        e.2[1] += pt.rgb[1] as f64;
        e.2[2] += pt.rgb[2] as f64;
        e.3 += 1;
    }

    acc.into_values()
        .map(|(ps, ns, cs, cnt)| {
            let inv_c = 1.0 / cnt as f64;
            let nl = (ns[0] * ns[0] + ns[1] * ns[1] + ns[2] * ns[2])
                .sqrt()
                .max(1e-9);
            Point3D {
                p: [(ps[0] * inv_c) as f32, (ps[1] * inv_c) as f32, (ps[2] * inv_c) as f32],
                n: [(ns[0] / nl) as f32, (ns[1] / nl) as f32, (ns[2] / nl) as f32],
                rgb: [
                    (cs[0] * inv_c).round().clamp(0.0, 255.0) as u8,
                    (cs[1] * inv_c).round().clamp(0.0, 255.0) as u8,
                    (cs[2] * inv_c).round().clamp(0.0, 255.0) as u8,
                ],
            }
        })
        .collect()
}

/// Multi-scale trimmed Point-to-Plane + Point-to-Point Gauss-Newton ICP.
pub fn icp_align(
    target: &[Point3D],
    source: &[Point3D],
    init: RigidTransform,
    max_corr_mm: f32,
    total_iters: usize,
) -> IcpResult {
    let mut tf = init;
    let stages = [
        (max_corr_mm, (total_iters / 3).max(6), (max_corr_mm * 0.25).clamp(2.0, 8.0)),
        (max_corr_mm * 0.5, (total_iters / 3).max(8), (max_corr_mm * 0.12).clamp(1.2, 4.0)),
        (max_corr_mm * 0.25, (total_iters / 3).max(10), (max_corr_mm * 0.06).clamp(0.8, 2.5)),
    ];

    let mut last_rmse = f64::INFINITY;
    let mut last_inliers = 0usize;
    let mut executed_iters = 0usize;

    for (corr_dist, iters, ds_voxel) in stages {
        let tgt_ds = if target.len() > 20_000 {
            voxel_downsample(target, ds_voxel)
        } else {
            target.to_vec()
        };
        let src_ds = if source.len() > 12_000 {
            voxel_downsample(source, ds_voxel)
        } else {
            source.to_vec()
        };
        let grid = SpatialGrid::new(&tgt_ds, corr_dist);

        for _ in 0..iters {
            executed_iters += 1;
            let mut corrs: Vec<(usize, usize, f32)> = src_ds
                .par_iter()
                .enumerate()
                .filter_map(|(si, sp)| {
                    let tp = tf.apply_point(sp.p);
                    let (ti, d2) = grid.nearest_within(tp, corr_dist)?;
                    // Soft normal compatibility filter when normals are valid
                    let sn = tf.apply_normal(sp.n);
                    let tn = tgt_ds[ti].n;
                    let ndot = sn[0] * tn[0] + sn[1] * tn[1] + sn[2] * tn[2];
                    if ndot < 0.25 {
                        return None;
                    }
                    Some((si, ti, d2))
                })
                .collect();

            if corrs.len() < 24 {
                break;
            }

            // Trimmed ICP: keep best 82% of correspondences to reject non-overlapping faces
            corrs.sort_unstable_by(|a, b| a.2.total_cmp(&b.2));
            let keep = ((corrs.len() as f64) * 0.82).round() as usize;
            corrs.truncate(keep.max(24));

            // Hybrid Point-to-Plane (weight 0.85) + Point-to-Point (weight 0.15) Gauss-Newton
            let mut ata = [[0.0f64; 6]; 6];
            let mut atb = [0.0f64; 6];
            let mut sq_err = 0.0f64;

            for &(si, ti, d2) in &corrs {
                sq_err += d2 as f64;
                let p = tf.apply_point(src_ds[si].p);
                let q = tgt_ds[ti].p;
                let n = tgt_ds[ti].n;
                let (px, py, pz) = (p[0] as f64, p[1] as f64, p[2] as f64);
                let (qx, qy, qz) = (q[0] as f64, q[1] as f64, q[2] as f64);
                let (nx, ny, nz) = (n[0] as f64, n[1] as f64, n[2] as f64);

                // Point-to-plane residual: r = (q - p) . n
                let r_plane = (qx - px) * nx + (qy - py) * ny + (qz - pz) * nz;
                // J_plane = [ (p x n)^T, n^T ]
                let jp = [
                    py * nz - pz * ny,
                    pz * nx - px * nz,
                    px * ny - py * nx,
                    nx,
                    ny,
                    nz,
                ];
                let wp = 0.85;
                for r in 0..6 {
                    atb[r] += wp * jp[r] * r_plane;
                    for c in 0..6 {
                        ata[r][c] += wp * jp[r] * jp[c];
                    }
                }

                // Point-to-point stabilizer (prevents sliding along planar surfaces)
                let wpt = 0.15;
                let diff = [qx - px, qy - py, qz - pz];
                let j_rows = [
                    [0.0, pz, -py, 1.0, 0.0, 0.0],
                    [-pz, 0.0, px, 0.0, 1.0, 0.0],
                    [py, -px, 0.0, 0.0, 0.0, 1.0],
                ];
                for axis in 0..3 {
                    let jr = j_rows[axis];
                    let res = diff[axis];
                    for r in 0..6 {
                        atb[r] += wpt * jr[r] * res;
                        for c in 0..6 {
                            ata[r][c] += wpt * jr[r] * jr[c];
                        }
                    }
                }
            }

            // Levenberg-Marquardt damping for numerical stability
            for d in 0..6 {
                ata[d][d] += 1e-3 * (corrs.len() as f64);
            }

            last_inliers = corrs.len();
            last_rmse = (sq_err / corrs.len() as f64).sqrt();

            let Some(delta) = solve_6x6(ata, atb) else {
                break;
            };
            let dr = rodrigues(delta[0], delta[1], delta[2]);
            let dt = [delta[3], delta[4], delta[5]];
            let step = RigidTransform { r: dr, t: dt };
            tf = step.compose(&tf);
            tf.r = orthonormalize(tf.r);

            let rot_norm = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
            let trans_norm = (delta[3] * delta[3] + delta[4] * delta[4] + delta[5] * delta[5]).sqrt();
            if rot_norm < 1e-5 && trans_norm < 0.02 {
                break;
            }
        }
    }

    IcpResult {
        transform: tf,
        rmse_mm: last_rmse,
        inliers: last_inliers,
        iterations: executed_iters,
    }
}

/// Statistical Outlier Removal (SOR) using the spatial hash grid.
pub fn statistical_outlier_removal(pts: &[Point3D], k: usize, std_mul: f32, search_mm: f32) -> Vec<Point3D> {
    if k == 0 || pts.len() < k + 4 {
        return pts.to_vec();
    }
    let grid = SpatialGrid::new(pts, search_mm.max(2.0));
    let mean_dists: Vec<f32> = pts
        .par_iter()
        .enumerate()
        .map(|(i, pt)| {
            let cx = (pt.p[0] * grid.inv_cell).floor() as i32;
            let cy = (pt.p[1] * grid.inv_cell).floor() as i32;
            let cz = (pt.p[2] * grid.inv_cell).floor() as i32;
            let mut dlist = Vec::with_capacity(k * 2);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(bucket) = grid.cells.get(&(cx + dx, cy + dy, cz + dz)) {
                            for &idx in bucket {
                                if idx == i {
                                    continue;
                                }
                                let q = pts[idx].p;
                                let d2 = (q[0] - pt.p[0]).powi(2)
                                    + (q[1] - pt.p[1]).powi(2)
                                    + (q[2] - pt.p[2]).powi(2);
                                dlist.push(d2.sqrt());
                            }
                        }
                    }
                }
            }
            if dlist.is_empty() {
                return f32::INFINITY;
            }
            dlist.sort_unstable_by(|a, b| a.total_cmp(b));
            let take = dlist.len().min(k);
            dlist[..take].iter().sum::<f32>() / take as f32
        })
        .collect();

    let finite: Vec<f32> = mean_dists.iter().copied().filter(|d| d.is_finite()).collect();
    if finite.is_empty() {
        return pts.to_vec();
    }
    let mu = finite.iter().map(|&d| d as f64).sum::<f64>() / finite.len() as f64;
    let var = finite
        .iter()
        .map(|&d| (d as f64 - mu).powi(2))
        .sum::<f64>()
        / finite.len() as f64;
    let thresh = (mu + (std_mul as f64) * var.sqrt()) as f32;

    pts.iter()
        .zip(mean_dists.iter())
        .filter(|(_, &d)| d <= thresh)
        .map(|(&pt, _)| pt)
        .collect()
}

// ── Station Loading & End-to-End Multi-Station Pipeline ──────────────────────

fn load_or_build_station(path: &Path, cfg: &ScanMergeConfig) -> Result<StationData> {
    let station_dir = if path.is_dir() {
        path.to_path_buf()
    } else if path.extension().and_then(|e| e.to_str()) == Some("lri") {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("scan");
        let target_dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{stem}_3d"));
        if !target_dir.join("pointcloud.ply").exists() {
            println!("[*] Running pureview-lab 3d on {}...", path.display());
            run_lri_3d_pipeline(
                path,
                Some(&target_dir),
                &Lri3dConfig {
                    device: if cfg.cpu_only {
                        "cpu".into()
                    } else {
                        "auto".into()
                    },
                    stereo_width: cfg.stereo_width,
                    planes: cfg.planes,
                    min_depth_mm: 150.0,
                    max_depth_mm: 5000.0,
                    window: 7,
                    conf_thresh: 0.14,
                    ply_units: "mm".into(),
                },
            )?;
        }
        target_dir
    } else {
        bail!("Unsupported station input: {} (expected *_3d/ dir or .lri file)", path.display());
    };

    let ply_path = station_dir.join("pointcloud.ply");
    let points = read_ply_points(&ply_path)?;
    if points.is_empty() {
        bail!("Station {} has 0 valid 3D points", station_dir.display());
    }

    let mut imu_quat = None;
    let mut delta_alt_m = None;
    let mut intrinsics = None;
    let station_json = station_dir.join("scan_station.json");
    if station_json.exists() {
        if let Ok(txt) = fs::read_to_string(&station_json) {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                if let Some(q) = v
                    .get("pose")
                    .and_then(|p| p.get("quat"))
                    .and_then(|a| a.as_array())
                {
                    if q.len() == 4 {
                        imu_quat = Some([
                            q[0].as_f64().unwrap_or(0.0),
                            q[1].as_f64().unwrap_or(0.0),
                            q[2].as_f64().unwrap_or(0.0),
                            q[3].as_f64().unwrap_or(1.0),
                        ]);
                    }
                }
                delta_alt_m = v
                    .get("pose")
                    .and_then(|p| p.get("deltaAltitudeM"))
                    .and_then(|x| x.as_f64());
                intrinsics = v.get("intrinsics").cloned();
            }
        }
    }

    let fused = station_dir.join("fused_lrgb.png");
    let fused_image = if fused.exists() { Some(fused) } else { None };
    let name = station_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("station")
        .to_string();

    Ok(StationData {
        name,
        points,
        imu_quat,
        delta_alt_m,
        fused_image,
        intrinsics,
    })
}

pub fn run_scan_merge(cfg: &ScanMergeConfig) -> Result<()> {
    if cfg.inputs.len() < 2 {
        bail!("pureview-scan-merge requires at least 2 stations (.lri files or *_3d/ directories)");
    }
    let t0 = Instant::now();
    fs::create_dir_all(&cfg.out_dir)?;

    let mut stations = Vec::with_capacity(cfg.inputs.len());
    for inp in &cfg.inputs {
        stations.push(load_or_build_station(inp, cfg)?);
    }

    println!(
        "[*] pureview-lab scan-merge | stations={} | voxel={:.2}mm | max_corr={:.1}mm | imu_prior={}",
        stations.len(),
        cfg.voxel_mm,
        cfg.max_corr_mm,
        cfg.use_imu_prior
    );

    let r_imu_0 = stations[0].imu_quat.map(quat_xyzw_to_mat3);
    let alt_0 = stations[0].delta_alt_m;
    let c0 = cloud_centroid(&stations[0].points);

    let mut accumulated: Vec<Point3D> = stations[0].points.clone();
    let mut poses: Vec<RigidTransform> = Vec::with_capacity(stations.len());
    poses.push(RigidTransform::identity());
    let mut report_stations: Vec<Value> = vec![json!({
        "index": 0,
        "name": stations[0].name,
        "points": stations[0].points.len(),
        "rmseMm": 0.0,
        "inliers": stations[0].points.len(),
        "poseSeed": "reference",
        "transformMatrix": poses[0].to_mat4_rows(),
    })];

    for idx in 1..stations.len() {
        let st = &stations[idx];
        let ci = cloud_centroid(&st.points);

        // Compute initial rotation & translation seed
        let (r_init, seed_label) = if let Some(step_deg) = cfg.turntable_step_deg {
            let rad = (step_deg * idx as f64).to_radians();
            // Rotation around camera Y-axis (vertical axis in OpenCV/camera frame)
            let c = rad.cos();
            let s = rad.sin();
            ([[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]], "turntable")
        } else if cfg.use_imu_prior {
            if let (Some(r0), Some(qi)) = (r_imu_0, st.imu_quat) {
                let ri = quat_xyzw_to_mat3(qi);
                (mat3_mul(mat3_transpose(r0), ri), "imu_9dof")
            } else {
                (RigidTransform::identity().r, "identity")
            }
        } else {
            (RigidTransform::identity().r, "identity")
        };

        let rc = mat3_vec(r_init, ci);
        let mut t_init = [c0[0] - rc[0], c0[1] - rc[1], c0[2] - rc[2]];
        if cfg.use_imu_prior && cfg.turntable_step_deg.is_none() {
            if let (Some(a0), Some(ai)) = (alt_0, st.delta_alt_m) {
                let dy_mm = -(ai - a0) * 1000.0;
                if dy_mm.abs() > 15.0 && dy_mm.abs() < 1500.0 {
                    t_init[1] = dy_mm;
                }
            }
        }

        let init_tf = RigidTransform {
            r: r_init,
            t: t_init,
        };
        let icp = icp_align(&accumulated, &st.points, init_tf, cfg.max_corr_mm, cfg.icp_iters);
        println!(
            "  [+] Station #{idx} ({}) | seed={seed_label} | inliers={} | RMSE={:.2} mm ({} iters)",
            st.name, icp.inliers, icp.rmse_mm, icp.iterations
        );

        let transformed: Vec<Point3D> = st
            .points
            .par_iter()
            .map(|pt| Point3D {
                p: icp.transform.apply_point(pt.p),
                n: icp.transform.apply_normal(pt.n),
                rgb: pt.rgb,
            })
            .collect();

        accumulated.extend_from_slice(&transformed);
        // Keep the reference target compact while preserving geometry for subsequent stations
        if accumulated.len() > 150_000 {
            accumulated = voxel_downsample(&accumulated, cfg.voxel_mm * 0.75);
        }

        report_stations.push(json!({
            "index": idx,
            "name": st.name,
            "points": st.points.len(),
            "rmseMm": icp.rmse_mm,
            "inliers": icp.inliers,
            "iterations": icp.iterations,
            "poseSeed": seed_label,
            "transformMatrix": icp.transform.to_mat4_rows(),
        }));
        poses.push(icp.transform);
    }

    let raw_total = accumulated.len();
    let fused = voxel_downsample(&accumulated, cfg.voxel_mm);
    let cleaned = if cfg.sor_k > 0 {
        statistical_outlier_removal(&fused, cfg.sor_k, cfg.sor_std, cfg.voxel_mm * 4.0)
    } else {
        fused
    };

    let ply_out = cfg.out_dir.join("merged_cloud.ply");
    write_ply_points(&ply_out, &cleaned)?;

    // Compute bounding box (mm)
    let (mut bmin, mut bmax) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for pt in &cleaned {
        for a in 0..3 {
            bmin[a] = bmin[a].min(pt.p[a]);
            bmax[a] = bmax[a].max(pt.p[a]);
        }
    }

    // Export Nerfstudio / 3D Gaussian Splatting (3DGS) transforms.json
    let frames: Vec<Value> = stations
        .iter()
        .zip(poses.iter())
        .map(|(st, tf)| {
            // Convert mm -> meters for standard 3DGS / Nerfstudio coordinates
            let mut m = tf.to_mat4_rows();
            m[0][3] /= 1000.0;
            m[1][3] /= 1000.0;
            m[2][3] /= 1000.0;
            json!({
                "file_path": st.fused_image.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
                "station": st.name,
                "transform_matrix": m,
            })
        })
        .collect();

    let transforms_json = json!({
        "camera_model": "OPENCV",
        "units": "meters",
        "intrinsics_ref": stations[0].intrinsics,
        "ply_file_path": "merged_cloud.ply",
        "frames": frames,
    });
    fs::write(
        cfg.out_dir.join("transforms.json"),
        serde_json::to_string_pretty(&transforms_json)?,
    )?;

    let report = json!({
        "stations": report_stations,
        "rawAccumulatedPoints": raw_total,
        "mergedPoints": cleaned.len(),
        "voxelMm": cfg.voxel_mm,
        "boundingBoxMm": {
            "min": bmin,
            "max": bmax,
            "size": [bmax[0] - bmin[0], bmax[1] - bmin[1], bmax[2] - bmin[2]],
        },
        "elapsedSec": t0.elapsed().as_secs_f64(),
    });
    fs::write(
        cfg.out_dir.join("merge_report.json"),
        serde_json::to_string_pretty(&report)?,
    )?;

    println!(
        "[+] Merged {} stations -> {} points ({:.1}x{:.1}x{:.1} mm) in {:.2}s",
        stations.len(),
        cleaned.len(),
        (bmax[0] - bmin[0]).max(0.0),
        (bmax[1] - bmin[1]).max(0.0),
        (bmax[2] - bmin[2]).max(0.0),
        t0.elapsed().as_secs_f64()
    );
    println!("    Cloud:      {}", ply_out.display());
    println!("    3DGS Poses: {}", cfg.out_dir.join("transforms.json").display());
    Ok(())
}
