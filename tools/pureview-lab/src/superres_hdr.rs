//! Phase A Computational Photography Lab — Part 1:
//!  1. `pureview-lab superres` (`pureview-lri-superres`):
//!     3-Sensor Simultaneous Monochrome Drizzle Super-Resolution (24–48 MP native B&W)
//!     + 16-bit Linear Adobe DNG 1.4 (`superres_mono.dng`) + 16-bit Linear RGB TIFF/DNG
//!     (`lrgb_master_16bit.tif`) + 32-bit float linear PFM (`lrgb_master_linear.pfm`).
//!  2. `pureview-lab hdr` (`pureview-lri-hdr`):
//!     Zero-Ghosting Single-Shot Staggered-EV HDR Radiance Reconstruction (`.hdr` RGBE + ACES)
//!     AND Multi-Shot L-RGB Astrophotography Stacker (sub-pixel phase/shift alignment +
//!     sigma-clipped stacking across all `N × 5` raw sensors).

use crate::dng::{
    percentile_f32, pick_d65_color, read_npz_u16, srgb_u8, unpack_lri, write_dng, write_png_gray8,
    write_png_rgb8, CalibrationDoc, DngParams,
};
use crate::stereo3d::{
    demosaic_rgb_half, downsample_mono_half, extract_k_r_t, mat3_mul, mat3_transpose, mat3_vec,
    resize_f32_2d, run_lri_3d_pipeline, scale_k, Lri3dConfig,
};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

// ── Shared Phase A Loaders & Linear Master Writers ───────────────────────────

/// Read a 2D little-endian float32 `.npy` array (such as `depth_mm.npy`).
pub fn read_npy_f32_2d(path: &Path) -> Result<(usize, usize, Vec<f32>)> {
    let mut f = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    if buf.len() < 12 || &buf[0..6] != b"\x93NUMPY" {
        bail!("Invalid NPY magic in {}", path.display());
    }
    let major = buf[6];
    let (hdr_len, data_off) = if major == 1 {
        let l = u16::from_le_bytes([buf[8], buf[9]]) as usize;
        (l, 10 + l)
    } else {
        let l = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
        (l, 12 + l)
    };
    let hdr = std::str::from_utf8(&buf[data_off - hdr_len..data_off])?;
    let shape_start = hdr
        .find("'shape': (")
        .or_else(|| hdr.find("\"shape\": ("))
        .context("Missing shape in NPY header")?;
    let rest = &hdr[shape_start + 10..];
    let shape_end = rest.find(')').context("Unterminated shape tuple")?;
    let dims: Vec<usize> = rest[..shape_end]
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect();
    if dims.len() != 2 {
        bail!("Expected 2D NPY array, got {:?}", dims);
    }
    let (h, w) = (dims[0], dims[1]);
    let raw = &buf[data_off..];
    if raw.len() < h * w * 4 {
        bail!("Truncated NPY float32 payload in {}", path.display());
    }
    let mut out = Vec::with_capacity(h * w);
    for ch in raw[..h * w * 4].chunks_exact(4) {
        out.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
    }
    Ok((h, w, out))
}

/// Write a 3-channel 16-bit uncompressed Linear RGB TIFF (opens cleanly in Darktable, RawTherapee, GIMP, Blender).
pub fn write_tiff_rgb16(path: &Path, w: usize, h: usize, rgb_u16: &[u16]) -> Result<()> {
    assert_eq!(rgb_u16.len(), w * h * 3);
    let data_bytes = (rgb_u16.len() * 2) as u32;
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    let add_u16 = |e: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u16]| {
        let mut b = Vec::with_capacity(vals.len() * 2);
        for &v in vals {
            b.extend_from_slice(&v.to_le_bytes());
        }
        e.push((tag, 3, vals.len() as u32, b));
    };
    let add_u32 = |e: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u32]| {
        let mut b = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            b.extend_from_slice(&v.to_le_bytes());
        }
        e.push((tag, 4, vals.len() as u32, b));
    };

    add_u32(&mut entries, 256, &[w as u32]); // ImageWidth
    add_u32(&mut entries, 257, &[h as u32]); // ImageLength
    add_u16(&mut entries, 258, &[16, 16, 16]); // BitsPerSample
    add_u16(&mut entries, 259, &[1]); // Compression = None
    add_u16(&mut entries, 262, &[2]); // PhotometricInterpretation = RGB
    add_u32(&mut entries, 273, &[0]); // StripOffsets placeholder
    add_u16(&mut entries, 277, &[3]); // SamplesPerPixel = 3
    add_u32(&mut entries, 278, &[h as u32]); // RowsPerStrip
    add_u32(&mut entries, 279, &[data_bytes]); // StripByteCounts
    add_u16(&mut entries, 284, &[1]); // PlanarConfiguration = Chunky

    entries.sort_by_key(|e| e.0);
    let ifd_start = 8u32;
    let ifd_size = 2 + entries.len() as u32 * 12 + 4;
    let mut extra = Vec::new();
    let mut extra_base = ifd_start + ifd_size;
    if extra_base % 2 == 1 {
        extra_base += 1;
    }

    let mut strip_offset_idx = None;
    let mut packed_entries = Vec::with_capacity(entries.len());
    for (idx, (tag, typ, count, bytes)) in entries.into_iter().enumerate() {
        if tag == 273 {
            strip_offset_idx = Some(idx);
        }
        if bytes.len() <= 4 {
            let mut val = [0u8; 4];
            val[..bytes.len()].copy_from_slice(&bytes);
            packed_entries.push((tag, typ, count, val));
        } else {
            let off = extra_base + extra.len() as u32;
            extra.extend_from_slice(&bytes);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
            packed_entries.push((tag, typ, count, off.to_le_bytes()));
        }
    }

    let mut pixel_offset = extra_base + extra.len() as u32;
    if pixel_offset % 4 != 0 {
        let pad = 4 - (pixel_offset % 4);
        extra.extend(std::iter::repeat(0u8).take(pad as usize));
        pixel_offset += pad;
    }
    if let Some(si) = strip_offset_idx {
        packed_entries[si].3 = pixel_offset.to_le_bytes();
    }

    let f = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut out = BufWriter::new(f);
    out.write_all(b"II")?;
    out.write_all(&42u16.to_le_bytes())?;
    out.write_all(&ifd_start.to_le_bytes())?;
    out.write_all(&(packed_entries.len() as u16).to_le_bytes())?;
    for (tag, typ, count, val) in packed_entries {
        out.write_all(&tag.to_le_bytes())?;
        out.write_all(&typ.to_le_bytes())?;
        out.write_all(&count.to_le_bytes())?;
        out.write_all(&val)?;
    }
    out.write_all(&0u32.to_le_bytes())?; // next IFD = 0
    if (ifd_start + ifd_size) < extra_base {
        out.write_all(&[0u8])?;
    }
    out.write_all(&extra)?;
    for &v in rgb_u16 {
        out.write_all(&v.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}

/// Write a 32-bit float linear RGB Portable FloatMap (`.pfm`, supported natively by Blender, Darktable, GIMP, OpenCV).
pub fn write_pfm_rgb32(path: &Path, w: usize, h: usize, rgb_f32: &[f32]) -> Result<()> {
    assert_eq!(rgb_f32.len(), w * h * 3);
    let f = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut out = BufWriter::new(f);
    write!(out, "PF\n{w} {h}\n-1.0\n")?;
    // PFM stores rows bottom-to-top
    for y in (0..h).rev() {
        let row = &rgb_f32[y * w * 3..(y + 1) * w * 3];
        for &v in row {
            out.write_all(&v.max(0.0).to_le_bytes())?;
        }
    }
    out.flush()?;
    Ok(())
}

/// Write a standard 32-bit Radiance `.hdr` (RGBE) file (supported by Blender, Darktable, LuminanceHDR, Photoshop).
pub fn write_radiance_hdr(path: &Path, w: usize, h: usize, rgb_f32: &[f32]) -> Result<()> {
    assert_eq!(rgb_f32.len(), w * h * 3);
    let f = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut out = BufWriter::new(f);
    write!(
        out,
        "#?RADIANCE\nSOFTWARE=PureView 9 Camera OS (pureview-lab hdr)\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n"
    )?;
    let mut rgbe = [0u8; 4];
    for px in rgb_f32.chunks_exact(3) {
        let r = px[0].max(0.0);
        let g = px[1].max(0.0);
        let b = px[2].max(0.0);
        let max_v = r.max(g).max(b);
        if max_v < 1e-32 {
            rgbe = [0, 0, 0, 0];
        } else {
            let exp = max_v.log2().floor() as i32 + 1;
            let scale = 256.0 / (2.0_f32.powi(exp));
            rgbe[0] = (r * scale).clamp(0.0, 255.0) as u8;
            rgbe[1] = (g * scale).clamp(0.0, 255.0) as u8;
            rgbe[2] = (b * scale).clamp(0.0, 255.0) as u8;
            rgbe[3] = (exp + 128).clamp(0, 255) as u8;
        }
        out.write_all(&rgbe)?;
    }
    out.flush()?;
    Ok(())
}

/// ACES Filmic tone-mapping curve (linear HDR -> display-referred [0, 1] linear -> sRGB u8).
#[inline]
pub fn aces_tonemap(x: f32) -> f32 {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    let v = x.max(0.0);
    ((v * (a * v + b)) / (v * (c * v + d) + e)).clamp(0.0, 1.0)
}

/// Ensure an input `.lri` (or `_unpacked/` / `_3d/` folder) has both unpacked raw stacks
/// and a metric `depth_mm.npy`, returning `(unpacked_dir, depth_dir, CalibrationDoc, raw_arrays)`.
pub fn ensure_unpacked_and_depth(
    input: &Path,
    stereo_width: usize,
    planes: usize,
    cpu_only: bool,
) -> Result<(PathBuf, PathBuf, CalibrationDoc, BTreeMap<String, (usize, usize, Vec<u16>)>)> {
    let (unpacked_dir, depth_dir) = if input.is_file() {
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("capture");
        let parent = input.parent().unwrap_or_else(|| Path::new("."));
        let udir = parent.join(format!("{stem}_unpacked"));
        let ddir = parent.join(format!("{stem}_3d"));
        if !udir.join("raw_stack.npz").exists() || !udir.join("calibration.json").exists() {
            println!("[*] Unpacking {} -> {}...", input.display(), udir.display());
            unpack_lri(input, &udir, false, false, true, true)?;
        }
        if !ddir.join("depth_mm.npy").exists() {
            println!("[*] Computing 5-cam metric depth -> {}...", ddir.display());
            run_lri_3d_pipeline(
                &udir,
                Some(&ddir),
                &Lri3dConfig {
                    device: if cpu_only { "cpu".into() } else { "auto".into() },
                    stereo_width,
                    planes,
                    min_depth_mm: 150.0,
                    max_depth_mm: 5000.0,
                    window: 7,
                    conf_thresh: 0.14,
                    ply_units: "mm".into(),
                },
            )?;
        }
        (udir, ddir)
    } else if input.join("raw_stack.npz").exists() {
        let name = input
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("capture");
        let base = name.strip_suffix("_unpacked").unwrap_or(name);
        let ddir = input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{base}_3d"));
        if !ddir.join("depth_mm.npy").exists() {
            run_lri_3d_pipeline(
                input,
                Some(&ddir),
                &Lri3dConfig {
                    device: if cpu_only { "cpu".into() } else { "auto".into() },
                    stereo_width,
                    planes,
                    min_depth_mm: 150.0,
                    max_depth_mm: 5000.0,
                    window: 7,
                    conf_thresh: 0.14,
                    ply_units: "mm".into(),
                },
            )?;
        }
        (input.to_path_buf(), ddir)
    } else if input.join("depth_mm.npy").exists() {
        let name = input
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("capture");
        let base = name.strip_suffix("_3d").unwrap_or(name);
        let udir = input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{base}_unpacked"));
        if !udir.join("raw_stack.npz").exists() {
            bail!(
                "Found depth in {} but missing sibling {} with raw_stack.npz; pass the .lri file directly",
                input.display(),
                udir.display()
            );
        }
        (udir, input.to_path_buf())
    } else {
        bail!(
            "Unsupported input {} (expected .lri file, *_unpacked/ dir, or *_3d/ dir)",
            input.display()
        );
    };

    let cal_txt = fs::read_to_string(unpacked_dir.join("calibration.json"))?;
    let cal: CalibrationDoc = serde_json::from_str(&cal_txt)?;
    let raw_arrays = read_npz_u16(&unpacked_dir.join("raw_stack.npz"))?;
    Ok((unpacked_dir, depth_dir, cal, raw_arrays))
}

#[inline]
pub fn bilinear_sample(img: &[f32], w: usize, h: usize, u: f32, v: f32) -> f32 {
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

#[inline]
pub fn bilinear_sample_rgb(img: &[f32], w: usize, h: usize, u: f32, v: f32) -> [f32; 3] {
    let u0 = u.floor().clamp(0.0, (w - 1) as f32) as usize;
    let v0 = v.floor().clamp(0.0, (h - 1) as f32) as usize;
    let u1 = (u0 + 1).min(w - 1);
    let v1 = (v0 + 1).min(h - 1);
    let du = (u - u0 as f32).clamp(0.0, 1.0);
    let dv = (v - v0 as f32).clamp(0.0, 1.0);
    let i00 = (v0 * w + u0) * 3;
    let i01 = (v0 * w + u1) * 3;
    let i10 = (v1 * w + u0) * 3;
    let i11 = (v1 * w + u1) * 3;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let top = img[i00 + c] * (1.0 - du) + img[i01 + c] * du;
        let bot = img[i10 + c] * (1.0 - du) + img[i11 + c] * du;
        out[c] = top * (1.0 - dv) + bot * dv;
    }
    out
}

// ── A1: 3-Sensor Monochrome Super-Resolution + 16-bit Linear DNG/TIFF/PFM ────

pub struct SuperResConfig {
    pub input: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub scale: f32, // 1.5 -> ~27.4 MP, 2.0 -> ~48.6 MP
    pub sharpen: f32,
    pub stereo_width: usize,
    pub planes: usize,
    pub cpu_only: bool,
}

pub fn run_superres(cfg: &SuperResConfig) -> Result<PathBuf> {
    let t0 = Instant::now();
    let scale = cfg.scale.clamp(1.0, 2.0);
    let (unpacked_dir, depth_dir, cal, raw_arrays) =
        ensure_unpacked_and_depth(&cfg.input, cfg.stereo_width, cfg.planes, cfg.cpu_only)?;

    let out_dir = cfg.out_dir.clone().unwrap_or_else(|| {
        let base = unpacked_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("capture")
            .strip_suffix("_unpacked")
            .unwrap_or("capture");
        unpacked_dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{base}_superres"))
    });
    fs::create_dir_all(&out_dir)?;

    let (dh, dw, depth_raw) = read_npy_f32_2d(&depth_dir.join("depth_mm.npy"))?;
    let ref_cid = cal.reference_camera.clone();
    let ref_cal = cal
        .calibrations
        .get(&ref_cid)
        .with_context(|| format!("Missing ref calibration {ref_cid}"))?;
    let (k_ref_full, r_ref, t_ref) = extract_k_r_t(ref_cal)?;

    // Gather reference RGB frame (full-res dims) & all full-res filterless monochrome frames
    let ref_frame = cal
        .frames
        .iter()
        .find(|f| f.camera_id == ref_cid)
        .context("Missing reference frame in calibration.json")?;
    let (ref_h_full, ref_w_full, ref_raw_u16) = raw_arrays
        .get(&ref_frame.stem)
        .with_context(|| format!("Missing {} in raw_stack.npz", ref_frame.stem))?;

    let w_full = *ref_w_full;
    let h_full = *ref_h_full;
    let sr_w = ((w_full as f32) * scale).round() as usize;
    let sr_h = ((h_full as f32) * scale).round() as usize;
    let k_ref_sr = scale_k(k_ref_full, sr_w as f64 / w_full as f64, sr_h as f64 / h_full as f64);

    println!(
        "[*] pureview-lab superres | ref={ref_cid} | native={}x{} -> superres={}x{} ({:.1} MP, scale={:.2}x)",
        w_full,
        h_full,
        sr_w,
        sr_h,
        (sr_w * sr_h) as f64 / 1e6,
        scale
    );

    // Upsample metric depth to super-res grid
    let depth_sr = resize_f32_2d(&depth_raw, dw, dh, sr_w, sr_h);

    // Build normalized reference luma & chroma from half-res demosaiced RGB
    let d65 = pick_d65_color(Some(ref_cal));
    let (w_half, h_half, ref_srgb_half, ref_luma_half) = demosaic_rgb_half(
        w_full,
        h_full,
        ref_raw_u16,
        &ref_frame.bayer_pattern,
        ref_frame.stats.black_level as f32,
        ref_frame.stats.white_level as f32,
        d65,
    );

    // Collect full-res monochrome sensors (normalized [0, 1]) + relative 3D geometry
    let mut mono_cams: Vec<(String, usize, usize, Vec<f32>, [[f64; 3]; 3], [[f64; 3]; 3], [f64; 3])> =
        Vec::new();
    for f in &cal.frames {
        if !f.is_mono {
            continue;
        }
        let Some((fh, fw, raw_u16)) = raw_arrays.get(&f.stem) else {
            continue;
        };
        let Some(c_cal) = cal.calibrations.get(&f.camera_id) else {
            continue;
        };
        let Ok((k_s, r_s, t_s)) = extract_k_r_t(c_cal) else {
            continue;
        };
        let black = f.stats.black_level as f32;
        let inv_r = 1.0 / (f.stats.white_level as f32 - black).max(1.0);
        let norm: Vec<f32> = raw_u16
            .par_iter()
            .map(|&v| ((v as f32 - black) * inv_r).clamp(0.0, 1.0))
            .collect();
        let r_rel = mat3_mul(r_s, mat3_transpose(r_ref));
        let rt_ref = mat3_vec(r_rel, t_ref);
        let t_rel = [t_s[0] - rt_ref[0], t_s[1] - rt_ref[1], t_s[2] - rt_ref[2]];
        mono_cams.push((f.camera_id.clone(), *fw, *fh, norm, k_s, r_rel, t_rel));
    }

    if mono_cams.is_empty() {
        bail!("No monochrome sensors found in capture for 3-sensor monochrome super-resolution");
    }

    // Photometric gain-match each mono sensor to reference median so exposure differences vanish
    let ref_med = percentile_f32(&ref_luma_half, 50.0).max(1e-4);
    let mono_gains: Vec<f32> = mono_cams
        .iter()
        .map(|(_, _, _, img, _, _, _)| {
            let sample: Vec<f32> = img.iter().step_by(37).copied().collect();
            let med = percentile_f32(&sample, 50.0).max(1e-4);
            (ref_med / med).clamp(0.25, 4.0)
        })
        .collect();

    // Sub-pixel Drizzle / Lanczos-like Gaussian gather across all 3 full-res monochrome sensors
    // directly on the super-res grid (exact 3D back-projection through metric depth_sr!).
    let (fx_r, fy_r, cx_r, cy_r) = (k_ref_sr[0][0], k_ref_sr[1][1], k_ref_sr[0][2], k_ref_sr[1][2]);
    let mut sr_mono = vec![0.0f32; sr_w * sr_h];

    sr_mono.par_chunks_mut(sr_w).enumerate().for_each(|(y, row)| {
        let yd = y as f64;
        let base_off = y * sr_w;
        // Reference luma guidance coordinate on half-res grid
        let v_ref_h = ((y as f32 + 0.5) * (h_half as f32 / sr_h as f32) - 0.5)
            .clamp(0.0, (h_half - 1) as f32);

        for x in 0..sr_w {
            let z = depth_sr[base_off + x] as f64;
            let xr = (x as f64 - cx_r) * z / fx_r;
            let yr = (yd - cy_r) * z / fy_r;
            let u_ref_h = ((x as f32 + 0.5) * (w_half as f32 / sr_w as f32) - 0.5)
                .clamp(0.0, (w_half - 1) as f32);
            let ref_l = bilinear_sample(&ref_luma_half, w_half, h_half, u_ref_h, v_ref_h);

            let mut acc = ref_l * 0.20;
            let mut acc_w = 0.20f32;

            for (mi, (_, mw, mh, mimg, k_s, r_rel, t_rel)) in mono_cams.iter().enumerate() {
                let xs = r_rel[0][0] * xr + r_rel[0][1] * yr + r_rel[0][2] * z + t_rel[0];
                let ys = r_rel[1][0] * xr + r_rel[1][1] * yr + r_rel[1][2] * z + t_rel[1];
                let zs = (r_rel[2][0] * xr + r_rel[2][1] * yr + r_rel[2][2] * z + t_rel[2]).max(1e-3);
                let us = (k_s[0][0] * xs / zs + k_s[0][2]) as f32;
                let vs = (k_s[1][1] * ys / zs + k_s[1][2]) as f32;
                if us >= 1.0 && us <= (*mw as f32 - 2.0) && vs >= 1.0 && vs <= (*mh as f32 - 2.0) {
                    // Sub-pixel Drizzle kernel: 2x2 Gaussian splat around exact fractional sensor coordinate
                    let u0 = us.floor() as usize;
                    let v0 = vs.floor() as usize;
                    let mut k_sum = 0.0f32;
                    let mut k_w = 0.0f32;
                    for dv in 0..=1 {
                        let py = v0 + dv;
                        let dy = py as f32 - vs;
                        for du in 0..=1 {
                            let px = u0 + du;
                            let dx = px as f32 - us;
                            let gw = (-1.8 * (dx * dx + dy * dy)).exp();
                            k_sum += mimg[py * *mw + px] * gw;
                            k_w += gw;
                        }
                    }
                    let val = (k_sum / k_w.max(1e-5)) * mono_gains[mi];
                    // Occlusion / parallax consistency weight
                    let diff = (val - ref_l).abs() / (ref_l + 0.04).max(0.04);
                    let w_cons = (-5.5 * diff * diff).exp();
                    // Higher weight when sample lands closer to exact integer pixel center (sharper phase)
                    let frac_x = (us - us.round()).abs();
                    let frac_y = (vs - vs.round()).abs();
                    let phase_w = 1.0 + 0.45 * (1.0 - (frac_x + frac_y)).max(0.0);
                    let w_tot = w_cons * phase_w;
                    acc += val * w_tot;
                    acc_w += w_tot;
                }
            }
            row[x] = (acc / acc_w.max(1e-5)).clamp(0.0, 1.5);
        }
    });

    // Optional mild micro-contrast unsharp mask on the super-res luminance
    if cfg.sharpen > 0.01 {
        let amt = cfg.sharpen.clamp(0.0, 1.0);
        let orig = sr_mono.clone();
        sr_mono.par_chunks_mut(sr_w).enumerate().for_each(|(y, row)| {
            let ym = y.saturating_sub(1);
            let yp = (y + 1).min(sr_h - 1);
            for x in 0..sr_w {
                let xm = x.saturating_sub(1);
                let xp = (x + 1).min(sr_w - 1);
                let blur = (orig[ym * sr_w + x]
                    + orig[yp * sr_w + x]
                    + orig[y * sr_w + xm]
                    + orig[y * sr_w + xp]
                    + 4.0 * orig[y * sr_w + x])
                    * 0.125;
                row[x] = (orig[y * sr_w + x] + amt * (orig[y * sr_w + x] - blur)).clamp(0.0, 1.5);
            }
        });
    }

    // 1. Export 16-bit LinearRaw Adobe DNG 1.4 (`superres_mono.dng`) + 8-bit preview PNG
    let sr_p995 = percentile_f32(&sr_mono, 99.5).max(1e-4);
    let mono_u16: Vec<u16> = sr_mono
        .par_iter()
        .map(|&v| ((v / sr_p995).clamp(0.0, 1.0) * 65535.0).round() as u16)
        .collect();
    let mono_dng_path = out_dir.join("superres_mono.dng");
    write_dng(
        &mono_dng_path,
        sr_w,
        sr_h,
        &mono_u16,
        &DngParams {
            is_mono: true,
            red_xy: None,
            black_level: 0,
            white_level: 65535,
            color_matrix_d65: None,
            forward_matrix_d65: None,
            rg_ratio: None,
            bg_ratio: None,
            make: "Nokia / PureView9-Lab",
            model: "Nokia 9 PureView 3-Mono SuperRes",
            unique_model: "Nokia 9 PureView 3-Mono Drizzle",
        },
    )?;

    let mono_u8: Vec<u8> = sr_mono
        .par_iter()
        .map(|&v| srgb_u8((v / sr_p995).clamp(0.0, 1.0)))
        .collect();
    write_png_gray8(&out_dir.join("superres_mono.png"), sr_w, sr_h, &mono_u8)?;

    // 2. Build Super-Res Linear L-RGB Master (inject 3-mono super-res luminance into RGB chroma)
    let mut lrgb_f32 = vec![0.0f32; sr_w * sr_h * 3];
    lrgb_f32.par_chunks_mut(sr_w * 3).enumerate().for_each(|(y, row)| {
        let v_h = ((y as f32 + 0.5) * (h_half as f32 / sr_h as f32) - 0.5)
            .clamp(0.0, (h_half - 1) as f32);
        let base = y * sr_w;
        for x in 0..sr_w {
            let u_h = ((x as f32 + 0.5) * (w_half as f32 / sr_w as f32) - 0.5)
                .clamp(0.0, (w_half - 1) as f32);
            let c = bilinear_sample_rgb(&ref_srgb_half, w_half, h_half, u_h, v_h);
            let old_l = (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).max(1e-4);
            let new_l = sr_mono[base + x];
            let ratio = (new_l / old_l).clamp(0.25, 3.5);
            row[x * 3] = (c[0] * ratio).max(0.0);
            row[x * 3 + 1] = (c[1] * ratio).max(0.0);
            row[x * 3 + 2] = (c[2] * ratio).max(0.0);
        }
    });

    let lrgb_u16: Vec<u16> = lrgb_f32
        .par_iter()
        .map(|&v| ((v / sr_p995).clamp(0.0, 1.0) * 65535.0).round() as u16)
        .collect();
    let tiff_path = out_dir.join("lrgb_master_16bit.tif");
    write_tiff_rgb16(&tiff_path, sr_w, sr_h, &lrgb_u16)?;

    let pfm_path = out_dir.join("lrgb_master_linear.pfm");
    write_pfm_rgb32(&pfm_path, sr_w, sr_h, &lrgb_f32)?;

    let lrgb_u8: Vec<u8> = lrgb_f32
        .par_iter()
        .map(|&v| srgb_u8((v / sr_p995).clamp(0.0, 1.0)))
        .collect();
    write_png_rgb8(&out_dir.join("lrgb_master.png"), sr_w, sr_h, &lrgb_u8)?;

    println!(
        "[+] Super-Resolution complete ({}x{}, {:.1} MP, {} mono sensors) in {:.2}s",
        sr_w,
        sr_h,
        (sr_w * sr_h) as f64 / 1e6,
        mono_cams.len(),
        t0.elapsed().as_secs_f64()
    );
    println!("    16-bit Mono DNG:   {}", mono_dng_path.display());
    println!("    16-bit L-RGB TIFF: {}", tiff_path.display());
    println!("    32-bit Float PFM:  {}", pfm_path.display());
    Ok(out_dir)
}

// ── A2: Zero-Ghosting Single-Shot HDR & Multi-Shot L-RGB Astro Stacker ───────

pub struct HdrAstroConfig {
    pub inputs: Vec<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub exposure_ev: f32,
    pub sigma_clip: f32,
    pub stereo_width: usize,
    pub planes: usize,
    pub cpu_only: bool,
}

#[inline]
fn debevec_hat(z: f32) -> f32 {
    // Smooth hat weight peaking at mid-tones (0.5), tapering smoothly near 0 and 1
    let d = (2.0 * z.clamp(0.0, 1.0) - 1.0).abs();
    (1.0 - d * d * d * d).max(0.02)
}

/// Estimate sub-pixel integer (dx, dy) translation between two grayscale frames using coarse-to-fine SAD.
fn estimate_shift_2d(ref_img: &[f32], src_img: &[f32], w: usize, h: usize, max_shift: i32) -> (i32, i32) {
    let cx = (w / 2) as i32;
    let cy = (h / 2) as i32;
    let rx = ((w / 4) as i32).min(180);
    let ry = ((h / 4) as i32).min(180);
    let step = 4usize;

    let mut best = (0i32, 0i32);
    let mut best_cost = f64::INFINITY;

    // Coarse pass (stride 2)
    for dy in (-max_shift..=max_shift).step_by(2) {
        for dx in (-max_shift..=max_shift).step_by(2) {
            let mut cost = 0.0f64;
            let mut cnt = 0usize;
            let mut y = cy - ry;
            while y < cy + ry {
                let sy = y + dy;
                if y >= 0 && y < h as i32 && sy >= 0 && sy < h as i32 {
                    let mut x = cx - rx;
                    while x < cx + rx {
                        let sx = x + dx;
                        if x >= 0 && x < w as i32 && sx >= 0 && sx < w as i32 {
                            cost += (ref_img[y as usize * w + x as usize]
                                - src_img[sy as usize * w + sx as usize])
                                .abs() as f64;
                            cnt += 1;
                        }
                        x += step as i32;
                    }
                }
                y += step as i32;
            }
            if cnt > 0 {
                let m = cost / cnt as f64;
                if m < best_cost {
                    best_cost = m;
                    best = (dx, dy);
                }
            }
        }
    }

    // Fine 1-pixel refinement around coarse optimum
    let (bx, by) = best;
    for dy in (by - 2)..=(by + 2) {
        for dx in (bx - 2)..=(bx + 2) {
            let mut cost = 0.0f64;
            let mut cnt = 0usize;
            let mut y = cy - ry;
            while y < cy + ry {
                let sy = y + dy;
                if y >= 0 && y < h as i32 && sy >= 0 && sy < h as i32 {
                    let mut x = cx - rx;
                    while x < cx + rx {
                        let sx = x + dx;
                        if x >= 0 && x < w as i32 && sx >= 0 && sx < w as i32 {
                            cost += (ref_img[y as usize * w + x as usize]
                                - src_img[sy as usize * w + sx as usize])
                                .abs() as f64;
                            cnt += 1;
                        }
                        x += 2;
                    }
                }
                y += 2;
            }
            if cnt > 0 {
                let m = cost / cnt as f64;
                if m < best_cost {
                    best_cost = m;
                    best = (dx, dy);
                }
            }
        }
    }
    best
}

fn reconstruct_single_shot_hdr_radiance(
    input: &Path,
    stereo_width: usize,
    planes: usize,
    cpu_only: bool,
) -> Result<(usize, usize, Vec<f32>, Vec<f32>, PathBuf)> {
    let (unpacked_dir, depth_dir, cal, raw_arrays) =
        ensure_unpacked_and_depth(input, stereo_width, planes, cpu_only)?;
    let (dh, dw, depth_raw) = read_npy_f32_2d(&depth_dir.join("depth_mm.npy"))?;

    let ref_cid = cal.reference_camera.clone();
    let ref_cal = cal
        .calibrations
        .get(&ref_cid)
        .with_context(|| format!("Missing ref calibration {ref_cid}"))?;
    let (k_ref_full, r_ref, t_ref) = extract_k_r_t(ref_cal)?;
    let ref_frame = cal
        .frames
        .iter()
        .find(|f| f.camera_id == ref_cid)
        .context("Missing ref frame")?;
    let (ref_hf, ref_wf, ref_raw_u16) = raw_arrays
        .get(&ref_frame.stem)
        .with_context(|| format!("Missing {}", ref_frame.stem))?;

    let d65 = pick_d65_color(Some(ref_cal));
    let (w_half, h_half, ref_srgb, ref_luma) = demosaic_rgb_half(
        *ref_wf,
        *ref_hf,
        ref_raw_u16,
        &ref_frame.bayer_pattern,
        ref_frame.stats.black_level as f32,
        ref_frame.stats.white_level as f32,
        d65,
    );
    let k_ref_h = scale_k(k_ref_full, 0.5, 0.5);
    let depth_h = resize_f32_2d(&depth_raw, dw, dh, w_half, h_half);

    // Reference EV factor = exposure_s * gain (normalized to ref = 1.0)
    let ref_exp_s = ref_frame.exposure_ns.max(1000) as f32 * 1e-9;
    let ref_gain = (ref_frame.analog_gain * ref_frame.digital_gain).max(0.1) as f32;
    let ref_ev_prod = (ref_exp_s * ref_gain).max(1e-6);

    let npix = w_half * h_half;
    let mut rad_luma = vec![0.0f32; npix];
    let mut rad_w = vec![0.0f32; npix];
    for i in 0..npix {
        let z = ref_luma[i];
        let w = debevec_hat(z) * 0.6;
        rad_luma[i] = z * w;
        rad_w[i] = w;
    }

    // Fuse all other sensors in calibrated linear radiance space (exposure- & gain-normalized)
    for f in &cal.frames {
        if f.camera_id == ref_cid {
            continue;
        }
        let Some((fh, fw, raw_u16)) = raw_arrays.get(&f.stem) else {
            continue;
        };
        let Some(c_cal) = cal.calibrations.get(&f.camera_id) else {
            continue;
        };
        let Ok((k_s_full, r_s, t_s)) = extract_k_r_t(c_cal) else {
            continue;
        };
        let k_s_h = scale_k(k_s_full, 0.5, 0.5);
        let r_rel = mat3_mul(r_s, mat3_transpose(r_ref));
        let rt_ref = mat3_vec(r_rel, t_ref);
        let t_rel = [t_s[0] - rt_ref[0], t_s[1] - rt_ref[1], t_s[2] - rt_ref[2]];

        let (sw, sh, s_luma) = if f.is_mono {
            downsample_mono_half(
                *fw,
                *fh,
                raw_u16,
                f.stats.black_level as f32,
                f.stats.white_level as f32,
            )
        } else {
            let (mw, mh, _, ml) = demosaic_rgb_half(
                *fw,
                *fh,
                raw_u16,
                &f.bayer_pattern,
                f.stats.black_level as f32,
                f.stats.white_level as f32,
                pick_d65_color(Some(c_cal)),
            );
            (mw, mh, ml)
        };

        let s_exp_s = f.exposure_ns.max(1000) as f32 * 1e-9;
        let s_gain = (f.analog_gain * f.digital_gain).max(0.1) as f32;
        // Mono sensors gather ~2.3x more photons without Bayer CFA
        let cfa_boost = if f.is_mono { 2.3 } else { 1.0 };
        let rel_ev = ((s_exp_s * s_gain * cfa_boost) / ref_ev_prod).max(1e-4);

        let (fx_r, fy_r, cx_r, cy_r) = (k_ref_h[0][0], k_ref_h[1][1], k_ref_h[0][2], k_ref_h[1][2]);
        let (fx_s, fy_s, cx_s, cy_s) = (k_s_h[0][0], k_s_h[1][1], k_s_h[0][2], k_s_h[1][2]);

        let warped_vals: Vec<(f32, f32)> = (0..npix)
            .into_par_iter()
            .map(|idx| {
                let y = idx / w_half;
                let x = idx % w_half;
                let z = depth_h[idx] as f64;
                let xr = (x as f64 - cx_r) * z / fx_r;
                let yr = (y as f64 - cy_r) * z / fy_r;
                let xs = r_rel[0][0] * xr + r_rel[0][1] * yr + r_rel[0][2] * z + t_rel[0];
                let ys = r_rel[1][0] * xr + r_rel[1][1] * yr + r_rel[1][2] * z + t_rel[1];
                let zs = (r_rel[2][0] * xr + r_rel[2][1] * yr + r_rel[2][2] * z + t_rel[2]).max(1e-3);
                let us = (fx_s * xs / zs + cx_s) as f32;
                let vs = (fy_s * ys / zs + cy_s) as f32;
                if us >= 1.0 && us <= (sw as f32 - 2.0) && vs >= 1.0 && vs <= (sh as f32 - 2.0) {
                    let v = bilinear_sample(&s_luma, sw, sh, us, vs);
                    let rad = v / rel_ev;
                    // Highlight recovery: if ref is near-clipped (>0.90) and this sensor isn't, trust it heavily!
                    let w = if ref_luma[idx] > 0.90 && v < 0.90 {
                        2.5 * debevec_hat(v)
                    } else {
                        debevec_hat(v) * if f.is_mono { 1.4 } else { 1.0 }
                    };
                    (rad * w, w)
                } else {
                    (0.0, 0.0)
                }
            })
            .collect();

        for i in 0..npix {
            rad_luma[i] += warped_vals[i].0;
            rad_w[i] += warped_vals[i].1;
        }
    }

    let hdr_luma: Vec<f32> = (0..npix)
        .map(|i| (rad_luma[i] / rad_w[i].max(1e-5)).max(0.0))
        .collect();
    let mut hdr_rgb = vec![0.0f32; npix * 3];
    for i in 0..npix {
        let old_l = (0.2126 * ref_srgb[i * 3]
            + 0.7152 * ref_srgb[i * 3 + 1]
            + 0.0722 * ref_srgb[i * 3 + 2])
            .max(1e-4);
        let scale = (hdr_luma[i] / old_l).clamp(0.1, 12.0);
        hdr_rgb[i * 3] = ref_srgb[i * 3] * scale;
        hdr_rgb[i * 3 + 1] = ref_srgb[i * 3 + 1] * scale;
        hdr_rgb[i * 3 + 2] = ref_srgb[i * 3 + 2] * scale;
    }

    Ok((w_half, h_half, hdr_rgb, hdr_luma, unpacked_dir))
}

pub fn run_hdr_astro(cfg: &HdrAstroConfig) -> Result<PathBuf> {
    if cfg.inputs.is_empty() {
        bail!("pureview-lri-hdr requires at least 1 .lri file (1 = single-shot HDR, 2+ = multi-shot L-RGB astro stack)");
    }
    let t0 = Instant::now();
    let ev_mult = 2.0_f32.powf(cfg.exposure_ev);

    let (w, h, first_rgb, first_luma, first_udir) = reconstruct_single_shot_hdr_radiance(
        &cfg.inputs[0],
        cfg.stereo_width,
        cfg.planes,
        cfg.cpu_only,
    )?;

    let out_dir = cfg.out_dir.clone().unwrap_or_else(|| {
        let suffix = if cfg.inputs.len() > 1 { "_astro" } else { "_hdr" };
        let base = first_udir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("capture")
            .strip_suffix("_unpacked")
            .unwrap_or("capture");
        first_udir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{base}{suffix}"))
    });
    fs::create_dir_all(&out_dir)?;

    let final_rgb = if cfg.inputs.len() == 1 {
        println!(
            "[*] pureview-lab hdr | mode=single-shot-5cam-radiance | {}x{} | EV={:+.2}",
            w, h, cfg.exposure_ev
        );
        first_rgb
    } else {
        println!(
            "[*] pureview-lab hdr | mode=multi-shot-astro-stack | shots={} ({} raw frames) | sigma={:.2}",
            cfg.inputs.len(),
            cfg.inputs.len() * 5,
            cfg.sigma_clip
        );
        let mut stack_rgb: Vec<Vec<f32>> = vec![first_rgb];
        let mut shifts = vec![(0i32, 0i32)];

        for inp in &cfg.inputs[1..] {
            let (wi, hi, rgbi, lumai, _) = reconstruct_single_shot_hdr_radiance(
                inp,
                cfg.stereo_width,
                cfg.planes,
                cfg.cpu_only,
            )?;
            if wi != w || hi != h {
                bail!("Mismatched frame size {}x{} vs {}x{} in astro stack", wi, hi, w, h);
            }
            let (dx, dy) = estimate_shift_2d(&first_luma, &lumai, w, h, 32);
            println!("  [+] Aligned {} -> shift=({dx:+}, {dy:+}) px", inp.display());
            shifts.push((dx, dy));

            // Shift rgbi into frame 0 coordinates
            let mut shifted = vec![0.0f32; w * h * 3];
            for y in 0..h {
                let sy = y as i32 + dy;
                if sy < 0 || sy >= h as i32 {
                    continue;
                }
                for x in 0..w {
                    let sx = x as i32 + dx;
                    if sx < 0 || sx >= w as i32 {
                        continue;
                    }
                    let dst = (y * w + x) * 3;
                    let src = (sy as usize * w + sx as usize) * 3;
                    shifted[dst] = rgbi[src];
                    shifted[dst + 1] = rgbi[src + 1];
                    shifted[dst + 2] = rgbi[src + 2];
                }
            }
            stack_rgb.push(shifted);
        }

        // Sigma-clipped mean across all aligned frames (rejects hot pixels, satellites, cosmic rays)
        let n_frames = stack_rgb.len();
        let sigma = cfg.sigma_clip.max(0.5);
        let npix3 = w * h * 3;
        (0..npix3)
            .into_par_iter()
            .map(|idx| {
                let mut sum = 0.0f32;
                let mut sum2 = 0.0f32;
                let mut cnt = 0.0f32;
                for fr in &stack_rgb {
                    let v = fr[idx];
                    if v > 0.0 {
                        sum += v;
                        sum2 += v * v;
                        cnt += 1.0;
                    }
                }
                if cnt <= 1.0 {
                    return sum;
                }
                let mean = sum / cnt;
                let std = (sum2 / cnt - mean * mean).max(1e-8).sqrt();
                let mut csum = 0.0f32;
                let mut ccnt = 0.0f32;
                for fr in &stack_rgb {
                    let v = fr[idx];
                    if v > 0.0 && (v - mean).abs() <= sigma * std {
                        csum += v;
                        ccnt += 1.0;
                    }
                }
                if ccnt > 0.0 {
                    csum / ccnt
                } else {
                    let _ = n_frames;
                    mean
                }
            })
            .collect()
    };

    // Normalize median exposure so ACES Filmic sits in the sweet spot
    let luma_sample: Vec<f32> = final_rgb
        .chunks_exact(3)
        .step_by(19)
        .map(|c| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2])
        .collect();
    let p50 = percentile_f32(&luma_sample, 50.0).max(1e-4);
    let gain = (0.18 / p50) * ev_mult;

    let scaled_rgb: Vec<f32> = final_rgb.par_iter().map(|&v| v * gain).collect();
    let hdr_path = out_dir.join("radiance.hdr");
    write_radiance_hdr(&hdr_path, w, h, &scaled_rgb)?;

    let tonemapped_u8: Vec<u8> = scaled_rgb
        .par_iter()
        .map(|&v| srgb_u8(aces_tonemap(v)))
        .collect();
    let tm_path = out_dir.join("hdr_tonemapped.png");
    write_png_rgb8(&tm_path, w, h, &tonemapped_u8)?;

    let tiff_u16: Vec<u16> = scaled_rgb
        .par_iter()
        .map(|&v| (aces_tonemap(v) * 65535.0).round() as u16)
        .collect();
    let tiff_path = out_dir.join("hdr_master_16bit.tif");
    write_tiff_rgb16(&tiff_path, w, h, &tiff_u16)?;

    fs::write(
        out_dir.join("hdr_report.json"),
        serde_json::to_string_pretty(&json!({
            "mode": if cfg.inputs.len() > 1 { "astro_lrgb_stack" } else { "single_shot_hdr" },
            "shots": cfg.inputs.len(),
            "totalRawFrames": cfg.inputs.len() * 5,
            "width": w,
            "height": h,
            "exposureEv": cfg.exposure_ev,
            "sigmaClip": cfg.sigma_clip,
            "elapsedSec": t0.elapsed().as_secs_f64(),
        }))?,
    )?;

    println!(
        "[+] HDR / Astro complete ({}x{}, {} shot(s)) in {:.2}s",
        w,
        h,
        cfg.inputs.len(),
        t0.elapsed().as_secs_f64()
    );
    println!("    32-bit Radiance: {}", hdr_path.display());
    println!("    ACES Tonemap:    {}", tm_path.display());
    println!("    16-bit TIFF:     {}", tiff_path.display());
    Ok(out_dir)
}
