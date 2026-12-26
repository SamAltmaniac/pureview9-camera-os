use crate::dng::CalibrationDoc;
use crate::gpu::{GpuFrameWarper, WgpuContext};
use crate::stereo3d::{mat3_inv, mat3_mul};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde_json::json;
use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

// Verified factory-calibrated Nokia 9 PureView A1 IMX386 full-frame intrinsics (4032x3016)
pub const DEFAULT_FULL_W: usize = 4032;
pub const DEFAULT_FULL_H: usize = 3016;
pub const DEFAULT_FX: f64 = 3277.072021484375;
pub const DEFAULT_FY: f64 = 3277.072021484375;
pub const DEFAULT_CX: f64 = 2016.54736328125;
pub const DEFAULT_CY: f64 = 1478.5386962890625;
pub const DEFAULT_READOUT_MS: f64 = 14.5;

pub const PV9S_MAGIC: &[u8; 4] = b"PV9S";
pub const TYPE_VIDEO_CONFIG: u8 = 1;
pub const TYPE_VIDEO_FRAME: u8 = 2;
pub const TYPE_GYRO_BATCH: u8 = 4;
pub const TYPE_META_JSON: u8 = 5;

// ── Quaternion Math ──────────────────────────────────────────────────────────

pub type Quat = [f64; 4]; // [w, x, y, z]

pub fn quat_mul(a: Quat, b: Quat) -> Quat {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

pub fn quat_conj(q: Quat) -> Quat {
    [q[0], -q[1], -q[2], -q[3]]
}

pub fn quat_norm(q: Quat) -> Quat {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n < 1e-12 {
        [1.0, 0.0, 0.0, 0.0]
    } else {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    }
}

pub fn quat_from_rotvec(rv: [f64; 3]) -> Quat {
    let theta = (rv[0] * rv[0] + rv[1] * rv[1] + rv[2] * rv[2]).sqrt();
    if theta < 1e-9 {
        return [1.0, 0.5 * rv[0], 0.5 * rv[1], 0.5 * rv[2]];
    }
    let half = 0.5 * theta;
    let s = half.sin() / theta;
    [half.cos(), rv[0] * s, rv[1] * s, rv[2] * s]
}

pub fn quat_slerp(q0: Quat, q1: Quat, alpha: f64) -> Quat {
    let q0 = quat_norm(q0);
    let mut q1 = quat_norm(q1);
    let mut dot = q0[0] * q1[0] + q0[1] * q1[1] + q0[2] * q1[2] + q0[3] * q1[3];
    if dot < 0.0 {
        q1 = [-q1[0], -q1[1], -q1[2], -q1[3]];
        dot = -dot;
    }
    if dot > 0.9995 {
        return quat_norm([
            q0[0] + alpha * (q1[0] - q0[0]),
            q0[1] + alpha * (q1[1] - q0[1]),
            q0[2] + alpha * (q1[2] - q0[2]),
            q0[3] + alpha * (q1[3] - q0[3]),
        ]);
    }
    let theta_0 = dot.clamp(-1.0, 1.0).acos();
    let sin_t0 = theta_0.sin();
    let theta = theta_0 * alpha;
    let s0 = (theta_0 - theta).sin() / sin_t0;
    let s1 = theta.sin() / sin_t0;
    quat_norm([
        s0 * q0[0] + s1 * q1[0],
        s0 * q0[1] + s1 * q1[1],
        s0 * q0[2] + s1 * q1[2],
        s0 * q0[3] + s1 * q1[3],
    ])
}

pub fn quat_to_rotmat(q: Quat) -> [[f64; 3]; 3] {
    let [w, x, y, z] = quat_norm(q);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

// ── Factory Nokia 9 Intrinsics & Gyroflow Lens Profile Generator ─────────────

pub fn load_a1_intrinsics_from_calibration(path: &Path) -> Result<(usize, usize, f64, f64, f64, f64)> {
    let doc: CalibrationDoc = serde_json::from_str(&fs::read_to_string(path)?)?;
    let ref_id = &doc.reference_camera;
    let fr = doc.frames.iter().find(|f| &f.camera_id == ref_id);
    let full_w = fr.map(|f| f.width).unwrap_or(DEFAULT_FULL_W);
    let full_h = fr.map(|f| f.height).unwrap_or(DEFAULT_FULL_H);
    if let Some(cal) = doc.calibrations.get(ref_id) {
        if let Some(geo) = &cal.geometry {
            if let Some(k) = geo.focus_bundles.iter().find_map(|b| b.k) {
                return Ok((full_w, full_h, k[0][0], k[1][1], k[0][2], k[1][2]));
            }
        }
    }
    Ok((full_w, full_h, DEFAULT_FX, DEFAULT_FY, DEFAULT_CX, DEFAULT_CY))
}

pub fn scale_intrinsics_for_video(
    video_w: usize,
    video_h: usize,
    full_w: usize,
    full_h: usize,
    fx: f64,
    fy: f64,
    cx: f64,
    cy: f64,
) -> (f64, f64, f64, f64) {
    let sensor_aspect = full_w as f64 / full_h as f64;
    let video_aspect = video_w as f64 / video_h as f64;
    let (crop_w, crop_h, off_x, off_y) = if video_aspect >= sensor_aspect {
        let cw = full_w as f64;
        let ch = cw / video_aspect;
        (cw, ch, 0.0, 0.5 * (full_h as f64 - ch))
    } else {
        let ch = full_h as f64;
        let cw = ch * video_aspect;
        (cw, ch, 0.5 * (full_w as f64 - cw), 0.0)
    };
    let sx = video_w as f64 / crop_w;
    let sy = video_h as f64 / crop_h;
    (fx * sx, fy * sy, (cx - off_x) * sx, (cy - off_y) * sy)
}

pub fn build_nokia9_gyroflow_lens_profile(
    video_w: usize,
    video_h: usize,
    fps: f64,
    calibration_json: Option<&Path>,
    readout_ms: f64,
) -> serde_json::Value {
    let (fw, fh, fx0, fy0, cx0, cy0, cal_source) = match calibration_json {
        Some(p) if p.is_file() => match load_a1_intrinsics_from_calibration(p) {
            Ok((w, h, fx, fy, cx, cy)) => (
                w,
                h,
                fx,
                fy,
                cx,
                cy,
                format!("factory calibration ({})", p.file_name().unwrap_or_default().to_string_lossy()),
            ),
            Err(_) => (
                DEFAULT_FULL_W,
                DEFAULT_FULL_H,
                DEFAULT_FX,
                DEFAULT_FY,
                DEFAULT_CX,
                DEFAULT_CY,
                "Nokia 9 PureView AOP_sprout factory A1 IMX386 calibration".into(),
            ),
        },
        _ => (
            DEFAULT_FULL_W,
            DEFAULT_FULL_H,
            DEFAULT_FX,
            DEFAULT_FY,
            DEFAULT_CX,
            DEFAULT_CY,
            "Nokia 9 PureView AOP_sprout factory A1 IMX386 calibration".into(),
        ),
    };

    let (fx, fy, cx, cy) = scale_intrinsics_for_video(video_w, video_h, fw, fh, fx0, fy0, cx0, cy0);
    let r4 = |v: f64| (v * 10000.0).round() / 10000.0;

    json!({
        "name": format!("Nokia_9_PureView_AOP_sprout_A1_{video_w}x{video_h}"),
        "note": format!("Generated by pureview-lab stabilize from {cal_source} (rigid non-OIS lens)"),
        "calibrated_by": "PureView 9 Camera OS",
        "camera_brand": "Nokia",
        "camera_model": "9 PureView (AOP_sprout)",
        "lens_model": "ZEISS 27mm f/1.8 (A1 Rigid)",
        "camera_setting": format!("{video_w}x{video_h}@{fps:.0}fps"),
        "calib_dimension": {"w": video_w, "h": video_h},
        "orig_dimension": {"w": video_w, "h": video_h},
        "output_dimension": {"w": video_w, "h": video_h},
        "frame_readout_time": readout_ms,
        "gyro_lpf": 0.0,
        "input_horizontal_stretch": 1.0,
        "input_vertical_stretch": 1.0,
        "num_images": 1,
        "fps": fps,
        "official": false,
        "use_opencv_fisheye": false,
        "fisheye_params": {
            "RMS_error": 0.0,
            "camera_matrix": [
                [r4(fx), 0.0, r4(cx)],
                [0.0, r4(fy), r4(cy)],
                [0.0, 0.0, 1.0]
            ],
            "distortion_coeffs": [0.0, 0.0, 0.0, 0.0]
        },
        "use_opencv_standard": true,
        "calib_params": {},
        "identifier": format!("nokia-9-pureview-aop-sprout-a1-{video_w}x{video_h}"),
        "calibrator_version": "1.5.4",
        "date": "2026-12-26",
        "compatible_settings": [],
        "sync_settings": {
            "initial_offset": 0,
            "initial_offset_inv": false,
            "search_size": 3,
            "max_sync_points": 5,
            "every_nth_frame": 1,
            "time_per_syncpoint": 0.6,
            "do_autosync": true
        },
        "distortion_model": "opencv_standard",
        "digital_lens": null,
        "digital_lens_params": null,
        "interpolations": null,
        "focal_length": 27.0,
        "crop_factor": 1.0,
        "global_shutter": false
    })
}

// ── Live & Offline 200 Hz IMU Gyro Stabilizer ────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub struct ImuSample {
    pub t_sec: f64,
    pub gx: f64,
    pub gy: f64,
    pub gz: f64,
    pub ax: f64,
    pub ay: f64,
    pub az: f64,
}

pub fn parse_gcsv_str(text: &str) -> Vec<ImuSample> {
    let mut tscale = 1e-9f64;
    let mut gscale = 1.0f64;
    let mut ascale = 1.0f64;
    let mut samples = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() == 2 {
            match parts[0].trim() {
                "tscale" => {
                    if let Ok(v) = parts[1].trim().parse::<f64>() {
                        tscale = v;
                    }
                    continue;
                }
                "gscale" => {
                    if let Ok(v) = parts[1].trim().parse::<f64>() {
                        gscale = v;
                    }
                    continue;
                }
                "ascale" => {
                    if let Ok(v) = parts[1].trim().parse::<f64>() {
                        ascale = v;
                    }
                    continue;
                }
                _ => continue,
            }
        }
        if parts.len() >= 4 {
            if let (Ok(t_raw), Ok(gx), Ok(gy), Ok(gz)) = (
                parts[0].trim().parse::<f64>(),
                parts[1].trim().parse::<f64>(),
                parts[2].trim().parse::<f64>(),
                parts[3].trim().parse::<f64>(),
            ) {
                let ax = parts.get(4).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0) * ascale;
                let ay = parts.get(5).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0) * ascale;
                let az = parts.get(6).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0) * ascale;
                samples.push(ImuSample {
                    t_sec: t_raw * tscale,
                    gx: gx * gscale,
                    gy: gy * gscale,
                    gz: gz * gscale,
                    ax,
                    ay,
                    az,
                });
            }
        }
    }
    samples
}

#[allow(dead_code)]
pub struct LiveGyroStabilizer {
    pub width: usize,
    pub height: usize,
    pub smoothness: f64,
    pub zoom: f64,
    pub horizon_lock: bool,
    pub k: [[f64; 3]; 3],
    pub k_out_inv: [[f64; 3]; 3],
    last_ts_ns: Option<i64>,
    q_raw: Quat,
    q_smooth: Quat,
    history: VecDeque<(i64, Quat, Quat)>,
}

impl LiveGyroStabilizer {
    pub fn new(
        width: usize,
        height: usize,
        smoothness: f64,
        zoom: f64,
        horizon_lock: bool,
        calibration_json: Option<&Path>,
    ) -> Self {
        let (fx, fy, cx, cy) = match calibration_json {
            Some(p) if p.is_file() => match load_a1_intrinsics_from_calibration(p) {
                Ok((fw, fh, fx0, fy0, cx0, cy0)) => {
                    scale_intrinsics_for_video(width, height, fw, fh, fx0, fy0, cx0, cy0)
                }
                Err(_) => scale_intrinsics_for_video(
                    width,
                    height,
                    DEFAULT_FULL_W,
                    DEFAULT_FULL_H,
                    DEFAULT_FX,
                    DEFAULT_FY,
                    DEFAULT_CX,
                    DEFAULT_CY,
                ),
            },
            _ => scale_intrinsics_for_video(
                width,
                height,
                DEFAULT_FULL_W,
                DEFAULT_FULL_H,
                DEFAULT_FX,
                DEFAULT_FY,
                DEFAULT_CX,
                DEFAULT_CY,
            ),
        };
        let zoom = zoom.max(1.0);
        let k = [[fx, 0.0, cx], [0.0, fy, cy], [0.0, 0.0, 1.0]];
        let k_out = [[fx * zoom, 0.0, cx], [0.0, fy * zoom, cy], [0.0, 0.0, 1.0]];
        Self {
            width,
            height,
            smoothness: smoothness.clamp(0.05, 0.99),
            zoom,
            horizon_lock,
            k,
            k_out_inv: mat3_inv(k_out),
            last_ts_ns: None,
            q_raw: [1.0, 0.0, 0.0, 0.0],
            q_smooth: [1.0, 0.0, 0.0, 0.0],
            history: VecDeque::with_capacity(2048),
        }
    }

    pub fn ingest_sample(&mut self, ts_ns: i64, gx: f64, gy: f64, gz: f64, ax: f64, ay: f64, az: f64) {
        let Some(prev) = self.last_ts_ns else {
            self.last_ts_ns = Some(ts_ns);
            self.history.push_back((ts_ns, self.q_raw, self.q_smooth));
            return;
        };
        let dt = (ts_ns - prev) as f64 * 1e-9;
        self.last_ts_ns = Some(ts_ns);
        if dt <= 0.0 || dt > 0.25 {
            return;
        }

        // Map Android sensor axes -> landscape rear camera optical axes (X=right, Y=down, Z=forward)
        let omega = [gy * dt, -gx * dt, -gz * dt];
        let dq = quat_from_rotvec(omega);
        self.q_raw = quat_norm(quat_mul(self.q_raw, dq));

        let tau_sec = 0.05 + 0.95 * self.smoothness * self.smoothness;
        let alpha = 1.0 - (-dt / tau_sec).exp();
        let mut q_target = self.q_raw;
        if self.horizon_lock {
            let g_norm = (ax * ax + ay * ay + az * az).sqrt();
            if g_norm > 6.0 && g_norm < 14.0 {
                let roll_rad = ay.atan2(ax) - std::f64::consts::FRAC_PI_2;
                let q_level = quat_from_rotvec([0.0, 0.0, -0.04 * roll_rad]);
                q_target = quat_norm(quat_mul(q_target, q_level));
            }
        }
        self.q_smooth = quat_slerp(self.q_smooth, q_target, alpha);
        if self.history.len() >= 2000 {
            self.history.pop_front();
        }
        self.history.push_back((ts_ns, self.q_raw, self.q_smooth));
    }

    pub fn ingest_batch_csv(&mut self, text: &str) -> usize {
        let mut count = 0;
        for line in text.lines() {
            let parts: Vec<&str> = line.trim().split(',').collect();
            if parts.len() < 4 {
                continue;
            }
            if let (Ok(ts_ns), Ok(gx), Ok(gy), Ok(gz)) = (
                parts[0].parse::<i64>(),
                parts[1].parse::<f64>(),
                parts[2].parse::<f64>(),
                parts[3].parse::<f64>(),
            ) {
                let ax = parts.get(4).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let ay = parts.get(5).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let az = parts.get(6).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                self.ingest_sample(ts_ns, gx, gy, gz, ax, ay, az);
                count += 1;
            }
        }
        count
    }

    pub fn correction_homography_for_frame(&self, frame_ts_ns: Option<i64>) -> [[f64; 3]; 3] {
        let Some(&last) = self.history.back() else {
            return mat3_mul(self.k, self.k_out_inv);
        };
        let (_, q_raw, q_smooth) = match frame_ts_ns {
            None => last,
            Some(ts) => {
                let mut best = last;
                let mut best_dt = (best.0 - ts).abs();
                for &item in self.history.iter().rev() {
                    let dt = (item.0 - ts).abs();
                    if dt <= best_dt {
                        best = item;
                        best_dt = dt;
                    } else {
                        break;
                    }
                }
                best
            }
        };
        let q_out_to_in = quat_mul(q_raw, quat_conj(q_smooth));
        let r_out_to_in = quat_to_rotmat(q_out_to_in);
        mat3_mul(mat3_mul(self.k, r_out_to_in), self.k_out_inv)
    }
}

/// Zero-phase-lag bidirectional offline orientation trajectory for `.gcsv` clips.
pub struct OfflineGyroTrack {
    pub k: [[f64; 3]; 3],
    pub k_out_inv: [[f64; 3]; 3],
    t0: f64,
    times: Vec<f64>,
    q_raw: Vec<Quat>,
    q_smooth: Vec<Quat>,
}

impl OfflineGyroTrack {
    pub fn from_samples(
        samples: &[ImuSample],
        width: usize,
        height: usize,
        smoothness: f64,
        zoom: f64,
        horizon_lock: bool,
        calibration_json: Option<&Path>,
    ) -> Result<Self> {
        if samples.len() < 2 {
            bail!("GCSV log has fewer than 2 IMU samples");
        }
        let stab = LiveGyroStabilizer::new(width, height, smoothness, zoom, horizon_lock, calibration_json);
        let n = samples.len();
        let mut q_raw = vec![[1.0, 0.0, 0.0, 0.0]; n];
        let mut times = Vec::with_capacity(n);
        let t0 = samples[0].t_sec;
        times.push(0.0);

        for i in 1..n {
            let dt = (samples[i].t_sec - samples[i - 1].t_sec).clamp(0.0, 0.25);
            times.push(samples[i].t_sec - t0);
            let s = samples[i];
            let dq = quat_from_rotvec([s.gy * dt, -s.gx * dt, -s.gz * dt]);
            q_raw[i] = quat_norm(quat_mul(q_raw[i - 1], dq));
        }

        // Zero-phase-lag bidirectional SLERP smoothing (forward + backward)
        let sm = smoothness.clamp(0.05, 0.99);
        let tau = 0.05 + 0.95 * sm * sm;
        let mut q_fwd = q_raw.clone();
        for i in 1..n {
            let dt = (times[i] - times[i - 1]).clamp(0.0, 0.25);
            let alpha = 1.0 - (-dt / tau).exp();
            let mut tgt = q_raw[i];
            if horizon_lock {
                let s = samples[i];
                let gn = (s.ax * s.ax + s.ay * s.ay + s.az * s.az).sqrt();
                if gn > 6.0 && gn < 14.0 {
                    let roll = s.ay.atan2(s.ax) - std::f64::consts::FRAC_PI_2;
                    tgt = quat_norm(quat_mul(tgt, quat_from_rotvec([0.0, 0.0, -0.04 * roll])));
                }
            }
            q_fwd[i] = quat_slerp(q_fwd[i - 1], tgt, alpha);
        }

        let mut q_bwd = q_fwd.clone();
        for i in (0..n - 1).rev() {
            let dt = (times[i + 1] - times[i]).clamp(0.0, 0.25);
            let alpha = 1.0 - (-dt / tau).exp();
            q_bwd[i] = quat_slerp(q_bwd[i + 1], q_fwd[i], alpha);
        }

        Ok(Self {
            k: stab.k,
            k_out_inv: stab.k_out_inv,
            t0,
            times,
            q_raw,
            q_smooth: q_bwd,
        })
    }

    pub fn homography_at_time_sec(&self, t_rel: f64) -> [[f64; 3]; 3] {
        let idx = match self
            .times
            .binary_search_by(|v| v.total_cmp(&t_rel))
        {
            Ok(i) => i,
            Err(i) => i.min(self.times.len() - 1),
        };
        let q_out_to_in = quat_mul(self.q_raw[idx], quat_conj(self.q_smooth[idx]));
        let r = quat_to_rotmat(q_out_to_in);
        mat3_mul(mat3_mul(self.k, r), self.k_out_inv)
    }

    pub fn duration_sec(&self) -> f64 {
        let _ = self.t0;
        *self.times.last().unwrap_or(&0.0)
    }
}

// ── GPU (wgpu Vulkan) & Rayon CPU Frame Warper ───────────────────────────────

pub struct FrameWarper {
    pub width: usize,
    pub height: usize,
    pub backend: String,
    gpu: Option<GpuFrameWarper>,
}

impl FrameWarper {
    pub fn new(width: usize, height: usize, device: &str) -> Self {
        let req = device.to_ascii_lowercase();
        if req != "cpu" {
            if let Some(ctx) = WgpuContext::try_new() {
                let name = format!("wgpu-vulkan [{}]", ctx.adapter_name);
                let gfw = GpuFrameWarper::new(Arc::new(ctx), width, height);
                return Self {
                    width,
                    height,
                    backend: name,
                    gpu: Some(gfw),
                };
            }
        }
        Self {
            width,
            height,
            backend: format!("cpu-rayon ({}T)", rayon::current_num_threads()),
            gpu: None,
        }
    }

    pub fn warp_rgb24(&mut self, src: &[u8], h_mat: [[f64; 3]; 3], out: &mut [u8]) -> Result<()> {
        if let Some(g) = &mut self.gpu {
            return g.warp_rgb24(src, h_mat, out);
        }
        warp_rgb24_cpu(src, self.width, self.height, h_mat, out);
        Ok(())
    }
}

pub fn warp_rgb24_cpu(src: &[u8], w: usize, h: usize, hm: [[f64; 3]; 3], out: &mut [u8]) {
    let h00 = hm[0][0] as f32;
    let h01 = hm[0][1] as f32;
    let h02 = hm[0][2] as f32;
    let h10 = hm[1][0] as f32;
    let h11 = hm[1][1] as f32;
    let h12 = hm[1][2] as f32;
    let h20 = hm[2][0] as f32;
    let h21 = hm[2][1] as f32;
    let h22 = hm[2][2] as f32;

    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        for x in 0..w {
            let xf = x as f32;
            let denom = (h20 * xf + h21 * yf + h22).max(1e-6);
            let u = (h00 * xf + h01 * yf + h02) / denom;
            let v = (h10 * xf + h11 * yf + h12) / denom;

            let u0 = u.floor().clamp(0.0, (w - 1) as f32) as usize;
            let v0 = v.floor().clamp(0.0, (h - 1) as f32) as usize;
            let u1 = (u0 + 1).min(w - 1);
            let v1 = (v0 + 1).min(h - 1);
            let du = (u - u0 as f32).clamp(0.0, 1.0);
            let dv = (v - v0 as f32).clamp(0.0, 1.0);
            let w00 = (1.0 - du) * (1.0 - dv);
            let w01 = du * (1.0 - dv);
            let w10 = (1.0 - du) * dv;
            let w11 = du * dv;

            let i00 = (v0 * w + u0) * 3;
            let i01 = (v0 * w + u1) * 3;
            let i10 = (v1 * w + u0) * 3;
            let i11 = (v1 * w + u1) * 3;
            let o = x * 3;
            for c in 0..3 {
                let val = src[i00 + c] as f32 * w00
                    + src[i01 + c] as f32 * w01
                    + src[i10 + c] as f32 * w10
                    + src[i11 + c] as f32 * w11;
                row[o + c] = (val + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    });
}

// ── FFmpeg / FFprobe Helpers & Offline Stabilizer (`pureview-stabilize`) ─────

fn which_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn probe_video_stream(clip_path: &Path) -> (usize, usize, f64) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,avg_frame_rate",
            "-of",
            "json",
        ])
        .arg(clip_path)
        .output();

    if let Ok(res) = out {
        if res.status.success() {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&res.stdout) {
                if let Some(st) = v.get("streams").and_then(|s| s.get(0)) {
                    let w = st.get("width").and_then(|x| x.as_u64()).unwrap_or(3840) as usize;
                    let h = st.get("height").and_then(|x| x.as_u64()).unwrap_or(2160) as usize;
                    let rate = st
                        .get("avg_frame_rate")
                        .and_then(|x| x.as_str())
                        .unwrap_or("30/1");
                    let fps = if let Some((a, b)) = rate.split_once('/') {
                        a.parse::<f64>().unwrap_or(30.0) / b.parse::<f64>().unwrap_or(1.0).max(1.0)
                    } else {
                        rate.parse::<f64>().unwrap_or(30.0)
                    };
                    let fps = if fps <= 1.0 || fps > 240.0 { 30.0 } else { fps };
                    return (w, h, fps);
                }
            }
        }
    }
    (3840, 2160, 30.0)
}

pub fn detect_preferred_video_encoder() -> (&'static str, Vec<String>) {
    if Path::new("/dev/nvidia0").exists() {
        if let Ok(out) = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
        {
            let txt = String::from_utf8_lossy(&out.stdout);
            if txt.contains("hevc_nvenc") {
                return (
                    "hevc_nvenc",
                    vec![
                        "-c:v".into(),
                        "hevc_nvenc".into(),
                        "-preset".into(),
                        "p5".into(),
                        "-rc".into(),
                        "vbr".into(),
                        "-cq".into(),
                        "18".into(),
                        "-b:v".into(),
                        "0".into(),
                    ],
                );
            }
            if txt.contains("h264_nvenc") {
                return (
                    "h264_nvenc",
                    vec![
                        "-c:v".into(),
                        "h264_nvenc".into(),
                        "-preset".into(),
                        "p5".into(),
                        "-rc".into(),
                        "vbr".into(),
                        "-cq".into(),
                        "18".into(),
                        "-b:v".into(),
                        "0".into(),
                    ],
                );
            }
        }
    }
    (
        "libx265",
        vec![
            "-c:v".into(),
            "libx265".into(),
            "-preset".into(),
            "medium".into(),
            "-crf".into(),
            "18".into(),
        ],
    )
}

pub struct StabilizeClipOpts<'a> {
    pub engine: &'a str,
    pub gcsv_path: Option<&'a Path>,
    pub calibration_json: Option<&'a Path>,
    pub device: &'a str,
    pub smoothness: f64,
    pub vidstab_smoothing: u32,
    pub zoom: f64,
    pub zoom_limit: f64,
    pub horizon_lock: bool,
    pub no_hwdec: bool,
    pub dry_run: bool,
}

pub fn stabilize_clip(clip_path: &Path, out_path: Option<&Path>, opts: &StabilizeClipOpts<'_>) -> Result<PathBuf> {
    if !clip_path.is_file() {
        bail!("Clip not found: {}", clip_path.display());
    }
    let resolved_gcsv = opts
        .gcsv_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| clip_path.with_extension("gcsv"));
    let stem = clip_path.file_stem().unwrap_or_default().to_string_lossy();
    let resolved_out = out_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| clip_path.with_file_name(format!("{stem}_stab.mkv")));

    let use_engine = match opts.engine {
        "auto" => {
            if resolved_gcsv.is_file() {
                "gyro"
            } else {
                "vidstab"
            }
        }
        other => other,
    };

    let (w, h, fps) = probe_video_stream(clip_path);
    println!(
        "[*] pureview-lab stabilize | clip={} ({}x{}@{:.1}) | engine={}",
        clip_path.file_name().unwrap_or_default().to_string_lossy(),
        w,
        h,
        fps,
        use_engine
    );

    match use_engine {
        "gyro" => {
            if !resolved_gcsv.is_file() {
                bail!(
                    "Built-in gyro stabilizer requires matching IMU sidecar {}; pass --engine vidstab for optical fallback.",
                    resolved_gcsv.display()
                );
            }
            let samples = parse_gcsv_str(&fs::read_to_string(&resolved_gcsv)?);
            let track = OfflineGyroTrack::from_samples(
                &samples,
                w,
                h,
                opts.smoothness,
                opts.zoom,
                opts.horizon_lock,
                opts.calibration_json,
            )?;
            let mut warper = FrameWarper::new(w, h, opts.device);
            let (enc_name, enc_args) = detect_preferred_video_encoder();
            println!(
                "[*] Built-in 100% Free Rust+wgpu 200Hz Gyro Stabilizer | backend={} | encoder={} | samples={} ({:.1}s) | horizon_lock={}",
                warper.backend,
                enc_name,
                samples.len(),
                track.duration_sec(),
                opts.horizon_lock
            );
            if opts.dry_run {
                println!(
                    "[DRY-RUN] Decode {} ({}x{}@{:.2}) -> {} homography warp (zoom={:.2}x) -> {} ({})",
                    clip_path.display(),
                    w,
                    h,
                    fps,
                    warper.backend,
                    opts.zoom,
                    enc_name,
                    resolved_out.display()
                );
                return Ok(resolved_out);
            }

            let mut dec_args = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
            if Path::new("/dev/nvidia0").exists() && !opts.no_hwdec {
                dec_args.extend(["-hwaccel".into(), "cuda".into()]);
            }
            dec_args.extend([
                "-i".into(),
                clip_path.display().to_string(),
                "-pix_fmt".into(),
                "rgb24".into(),
                "-f".into(),
                "rawvideo".into(),
                "pipe:1".into(),
            ]);

            let mut enc_cmd_args = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-y".into(),
                "-f".into(),
                "rawvideo".into(),
                "-pix_fmt".into(),
                "rgb24".into(),
                "-s".into(),
                format!("{w}x{h}"),
                "-r".into(),
                format!("{fps:.3}"),
                "-i".into(),
                "pipe:0".into(),
                "-i".into(),
                clip_path.display().to_string(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "1:a?".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ];
            enc_cmd_args.extend(enc_args);
            enc_cmd_args.extend([
                "-c:a".into(),
                "copy".into(),
                resolved_out.display().to_string(),
            ]);

            let mut decoder = Command::new("ffmpeg")
                .args(&dec_args)
                .stdout(Stdio::piped())
                .spawn()
                .context("Failed to spawn ffmpeg decoder")?;
            let mut encoder = Command::new("ffmpeg")
                .args(&enc_cmd_args)
                .stdin(Stdio::piped())
                .spawn()
                .context("Failed to spawn ffmpeg encoder")?;

            let mut dec_out = decoder.stdout.take().unwrap();
            let mut enc_in = encoder.stdin.take().unwrap();
            let frame_bytes = w * h * 3;
            let mut in_buf = vec![0u8; frame_bytes];
            let mut out_buf = vec![0u8; frame_bytes];
            let mut n_frames = 0usize;
            let t0 = Instant::now();

            loop {
                if dec_out.read_exact(&mut in_buf).is_err() {
                    break;
                }
                let t_rel = n_frames as f64 / fps;
                let hm = track.homography_at_time_sec(t_rel);
                warper.warp_rgb24(&in_buf, hm, &mut out_buf)?;
                enc_in.write_all(&out_buf)?;
                n_frames += 1;
                if n_frames % 60 == 0 {
                    let dt = t0.elapsed().as_secs_f64().max(1e-3);
                    println!(
                        "  [*] Stabilized {} frames ({:.1} fps, {})",
                        n_frames,
                        n_frames as f64 / dt,
                        warper.backend
                    );
                }
            }
            drop(enc_in);
            let _ = decoder.wait();
            let status = encoder.wait()?;
            if !status.success() {
                bail!("ffmpeg encoder exited with status {status}");
            }
            let dt = t0.elapsed().as_secs_f64().max(1e-3);
            println!(
                "[+] Stabilized {} frames in {:.2}s ({:.1} fps, {} / {}) -> {}",
                n_frames,
                dt,
                n_frames as f64 / dt,
                warper.backend,
                enc_name,
                resolved_out.display()
            );
            Ok(resolved_out)
        }
        "gyroflow" => {
            if !which_exists("gyroflow") {
                bail!("External `gyroflow` CLI not found on PATH; use default `--engine gyro` (100% free Rust+wgpu) instead!");
            }
            if !resolved_gcsv.is_file() {
                bail!("Gyroflow requires matching IMU sidecar {}", resolved_gcsv.display());
            }
            let profile = build_nokia9_gyroflow_lens_profile(w, h, fps, opts.calibration_json, DEFAULT_READOUT_MS);
            let prof_path = std::env::temp_dir().join(format!("pv9_lens_{w}x{h}.json"));
            fs::write(&prof_path, serde_json::to_string_pretty(&profile)?)?;
            let preset = json!({
                "version": 2,
                "stabilization": {
                    "fov": 1.0,
                    "method": "Default",
                    "smoothing_params": [{"name": "smoothness", "value": opts.smoothness}],
                    "adaptive_zoom_window": 4.0,
                    "adaptive_zoom_method": 1,
                    "max_zoom": opts.zoom_limit,
                    "use_gravity_vectors": opts.horizon_lock,
                    "horizon_lock_amount": if opts.horizon_lock { 100.0 } else { 0.0 },
                    "horizon_lock_roll": 0.0
                },
                "output": {
                    "output_path": resolved_out.display().to_string(),
                    "use_gpu": true,
                    "bitrate": 80.0
                }
            });
            let cmd = vec![
                clip_path.display().to_string(),
                "--gyro-file".into(),
                resolved_gcsv.display().to_string(),
                "--lens-profile".into(),
                prof_path.display().to_string(),
                "--preset".into(),
                preset.to_string(),
                "--overwrite".into(),
            ];
            if opts.dry_run {
                println!("[DRY-RUN] gyroflow {}", cmd.join(" "));
            } else {
                let st = Command::new("gyroflow").args(&cmd).status()?;
                if !st.success() {
                    bail!("gyroflow exited with {st}");
                }
            }
            let _ = fs::remove_file(&prof_path);
            println!("[+] Stabilized (Gyroflow CLI) -> {}", resolved_out.display());
            Ok(resolved_out)
        }
        _ => {
            let (enc_name, enc_args) = detect_preferred_video_encoder();
            println!(
                "[*] FFmpeg vidstab 2-pass | encoder={} | smoothing={}",
                enc_name, opts.vidstab_smoothing
            );
            let trf_path = std::env::temp_dir().join(format!("pv9_vs_{}.trf", std::process::id()));
            let hwdec: Vec<String> = if Path::new("/dev/nvidia0").exists() && !opts.no_hwdec {
                vec!["-hwaccel".into(), "cuda".into()]
            } else {
                vec![]
            };
            let mut pass1 = vec!["-hide_banner".into(), "-y".into()];
            pass1.extend(hwdec.clone());
            pass1.extend([
                "-i".into(),
                clip_path.display().to_string(),
                "-vf".into(),
                format!(
                    "vidstabdetect=shakiness=7:accuracy=9:stepsize=12:result={}",
                    trf_path.display()
                ),
                "-f".into(),
                "null".into(),
                "-".into(),
            ]);

            let mut pass2 = vec!["-hide_banner".into(), "-y".into()];
            pass2.extend(hwdec);
            pass2.extend([
                "-i".into(),
                clip_path.display().to_string(),
                "-vf".into(),
                format!(
                    "vidstabtransform=input={}:smoothing={}:optzoom=1:maxangle=0.15:zoom=0:interpol=bicubic,unsharp=5:5:0.5:3:3:0.25",
                    trf_path.display(),
                    opts.vidstab_smoothing
                ),
            ]);
            pass2.extend(enc_args);
            pass2.extend([
                "-c:a".into(),
                "copy".into(),
                resolved_out.display().to_string(),
            ]);

            if opts.dry_run {
                println!("[DRY-RUN] Pass 1: ffmpeg {}", pass1.join(" "));
                println!("[DRY-RUN] Pass 2: ffmpeg {}", pass2.join(" "));
            } else {
                let s1 = Command::new("ffmpeg").args(&pass1).status()?;
                if !s1.success() {
                    let _ = fs::remove_file(&trf_path);
                    bail!("ffmpeg vidstabdetect failed: {s1}");
                }
                let s2 = Command::new("ffmpeg").args(&pass2).status()?;
                let _ = fs::remove_file(&trf_path);
                if !s2.success() {
                    bail!("ffmpeg vidstabtransform failed: {s2}");
                }
            }
            println!(
                "[+] Stabilized (FFmpeg vidstab/{}) -> {}",
                enc_name,
                resolved_out.display()
            );
            Ok(resolved_out)
        }
    }
}

// ── Real-Time Live PV9S Gyro Stabilizer (`pureview-live-stab`) ───────────────

pub fn read_pv9s_packet<R: Read>(r: &mut R) -> Result<(u8, u16, i64, Vec<u8>)> {
    let mut hdr = [0u8; 22];
    r.read_exact(&mut hdr)?;
    if &hdr[0..4] != PV9S_MAGIC {
        bail!("Invalid PV9S magic: {:?}", &hdr[0..4]);
    }
    let ptype = hdr[5];
    let flags = u16::from_be_bytes([hdr[6], hdr[7]]);
    let ts_ns = i64::from_be_bytes(hdr[10..18].try_into().unwrap());
    let plen = u32::from_be_bytes(hdr[18..22].try_into().unwrap()) as usize;
    let mut payload = vec![0u8; plen];
    if plen > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok((ptype, flags, ts_ns, payload))
}

pub struct LiveStabOpts {
    pub host: String,
    pub port: u16,
    pub adb: bool,
    pub codec: String,
    pub width: usize,
    pub height: usize,
    pub fps: u32,
    pub device: String,
    pub buffer_frames: usize,
    pub smoothness: f64,
    pub zoom: f64,
    pub horizon_lock: bool,
    pub calibration: Option<PathBuf>,
    pub v4l2: Option<String>,
    pub preview: bool,
    pub record: Option<PathBuf>,
    pub no_hwdec: bool,
}

pub fn run_live_stabilizer(opts: &LiveStabOpts) -> Result<()> {
    if opts.adb {
        let spec = format!("tcp:{}", opts.port);
        let _ = Command::new("adb").args(["forward", &spec, &spec]).status();
    }

    println!(
        "[*] pureview-lab live-stab | connecting to PV9S {}:{} (buffer={}f, zoom={:.2}x)",
        opts.host, opts.port, opts.buffer_frames, opts.zoom
    );
    let mut sock = TcpStream::connect((opts.host.as_str(), opts.port))
        .with_context(|| format!("Failed to connect to PV9S {}:{}", opts.host, opts.port))?;
    let _ = sock.set_read_timeout(Some(Duration::from_secs(30)));

    let stabilizer = Arc::new(Mutex::new(LiveGyroStabilizer::new(
        opts.width,
        opts.height,
        opts.smoothness,
        opts.zoom,
        opts.horizon_lock,
        opts.calibration.as_deref(),
    )));
    let mut warper = FrameWarper::new(opts.width, opts.height, &opts.device);
    println!(
        "[+] Warp backend: {} | Output: {}x{}@{}fps | Horizon Lock: {}",
        warper.backend, opts.width, opts.height, opts.fps, opts.horizon_lock
    );

    let mut dec_args = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    if Path::new("/dev/nvidia0").exists() && !opts.no_hwdec {
        dec_args.extend(["-hwaccel".into(), "cuda".into()]);
    }
    dec_args.extend([
        "-f".into(),
        if opts.codec == "h264" { "h264".into() } else { "hevc".into() },
        "-i".into(),
        "pipe:0".into(),
        "-vf".into(),
        format!("scale={}:{}", opts.width, opts.height),
        "-pix_fmt".into(),
        "rgb24".into(),
        "-f".into(),
        "rawvideo".into(),
        "pipe:1".into(),
    ]);
    let mut decoder = Command::new("ffmpeg")
        .args(&dec_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("Failed to spawn ffmpeg decoder")?;

    let mut sinks: Vec<Child> = Vec::new();
    if let Some(dev) = &opts.v4l2 {
        let c = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                &format!("{}x{}", opts.width, opts.height),
                "-r",
                &opts.fps.to_string(),
                "-i",
                "pipe:0",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "v4l2",
                dev,
            ])
            .stdin(Stdio::piped())
            .spawn()?;
        println!("[+] Stabilized virtual webcam -> {dev}");
        sinks.push(c);
    }

    if let Some(rec) = &opts.record {
        let (enc_name, enc_args) = detect_preferred_video_encoder();
        let mut args = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgb24".into(),
            "-s".into(),
            format!("{}x{}", opts.width, opts.height),
            "-r".into(),
            opts.fps.to_string(),
            "-i".into(),
            "pipe:0".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ];
        args.extend(enc_args);
        args.push(rec.display().to_string());
        let c = Command::new("ffmpeg").args(&args).stdin(Stdio::piped()).spawn()?;
        println!("[+] Recording stabilized live clip ({enc_name}) -> {}", rec.display());
        sinks.push(c);
    }

    if opts.preview && which_exists("mpv") {
        let c = Command::new("mpv")
            .args([
                "--no-cache",
                "--untimed",
                "--profile=low-latency",
                "--demuxer=rawvideo",
                &format!("--demuxer-rawvideo-w={}", opts.width),
                &format!("--demuxer-rawvideo-h={}", opts.height),
                "--demuxer-rawvideo-mp-format=rgb24",
                &format!("--demuxer-rawvideo-fps={}", opts.fps),
                "--title=PureView 9 Live Rust+wgpu Gyro Stabilized",
                "-",
            ])
            .stdin(Stdio::piped())
            .spawn()?;
        println!("[+] Stabilized live preview window -> mpv");
        sinks.push(c);
    }

    if sinks.is_empty() {
        println!("[WARN] No output sink specified (--v4l2, --preview, or --record); running benchmark mode.");
    }

    let stop = Arc::new(AtomicBool::new(false));
    let frame_ts_queue: Arc<Mutex<VecDeque<i64>>> = Arc::new(Mutex::new(VecDeque::with_capacity(128)));

    let mut dec_stdin = decoder.stdin.take().unwrap();
    let stop_r = stop.clone();
    let stab_r = stabilizer.clone();
    let tsq_r = frame_ts_queue.clone();

    let reader_handle = thread::spawn(move || {
        while !stop_r.load(Ordering::Relaxed) {
            match read_pv9s_packet(&mut sock) {
                Ok((ptype, _flags, ts_ns, payload)) => match ptype {
                    TYPE_GYRO_BATCH => {
                        let txt = String::from_utf8_lossy(&payload);
                        if let Ok(mut s) = stab_r.lock() {
                            s.ingest_batch_csv(&txt);
                        }
                    }
                    TYPE_VIDEO_CONFIG | TYPE_VIDEO_FRAME => {
                        if ptype == TYPE_VIDEO_FRAME {
                            if let Ok(mut q) = tsq_r.lock() {
                                if q.len() >= 128 {
                                    q.pop_front();
                                }
                                q.push_back(ts_ns);
                            }
                        }
                        if dec_stdin.write_all(&payload).is_err() {
                            break;
                        }
                        let _ = dec_stdin.flush();
                    }
                    TYPE_META_JSON => {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) {
                            if v.get("width").is_some() {
                                println!(
                                    "[i] Phone stream meta: {} {}x{}@{}",
                                    v.get("profile").and_then(|x| x.as_str()).unwrap_or("?"),
                                    v.get("width").and_then(|x| x.as_u64()).unwrap_or(0),
                                    v.get("height").and_then(|x| x.as_u64()).unwrap_or(0),
                                    v.get("fps").and_then(|x| x.as_u64()).unwrap_or(0)
                                );
                            }
                        }
                    }
                    _ => {}
                },
                Err(e) => {
                    if !stop_r.load(Ordering::Relaxed) {
                        eprintln!("[WARN] PV9S reader stopped: {e}");
                    }
                    break;
                }
            }
        }
        stop_r.store(true, Ordering::Relaxed);
    });

    let mut dec_stdout = decoder.stdout.take().unwrap();
    let frame_bytes = opts.width * opts.height * 3;
    let mut ring: VecDeque<(Vec<u8>, Option<i64>)> = VecDeque::new();
    let mut out_buf = vec![0u8; frame_bytes];
    let mut n_frames = 0usize;
    let t0 = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let mut raw = vec![0u8; frame_bytes];
        if dec_stdout.read_exact(&mut raw).is_err() {
            break;
        }
        let fts = frame_ts_queue.lock().ok().and_then(|mut q| q.pop_front());
        ring.push_back((raw, fts));
        if ring.len() <= opts.buffer_frames {
            continue;
        }
        let (src_frame, src_ts) = ring.pop_front().unwrap();
        let h_warp = stabilizer
            .lock()
            .unwrap()
            .correction_homography_for_frame(src_ts);
        warper.warp_rgb24(&src_frame, h_warp, &mut out_buf)?;
        for sink in &mut sinks {
            if let Some(stdin) = sink.stdin.as_mut() {
                let _ = stdin.write_all(&out_buf);
            }
        }
        n_frames += 1;
        if n_frames % 90 == 0 {
            let dt = t0.elapsed().as_secs_f64().max(1e-3);
            println!(
                "[*] Live Rust+wgpu Gyro Stab: {} frames ({:.1} fps, backend={})",
                n_frames,
                n_frames as f64 / dt,
                warper.backend
            );
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = decoder.kill();
    let _ = decoder.wait();
    for mut s in sinks {
        let _ = s.kill();
        let _ = s.wait();
    }
    let _ = reader_handle.join();
    Ok(())
}
