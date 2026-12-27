//! Phase A Computational Photography Lab — Part 2:
//!  3. `pureview-lab bokeh` (`pureview-lri-bokeh`):
//!     Physically accurate ~25 mm virtual-aperture synthetic large-format bokeh,
//!     post-capture refocus, rack-focus sweeps (`--focus-sweep`), and 3D surface-normal
//!     relighting (`--relight-dir`, `--relight-strength`, `--relight-color`).
//!  4. `pureview-lab filters` (`pureview-lri-filters`):
//!     Physical clip-on optical filter lab for the 3 filterless monochrome sensors (`A2`, `A3`, `A4`):
//!     - `polarize` (0° / 45° / 90° linear polarizers): exact Stokes vector `(S0, S1, S2)`,
//!       DoLP, AoLP HSV map, specular-free diffuse image (glare removal), specular-only layer.
//!     - `multispectral` (3 narrowband / NIR+R+G filters): depth-aligned false-color composite
//!       and NDVI vegetation health map.

use crate::dng::{percentile_f32, srgb_u8, write_png_gray8, write_png_rgb8};
use crate::stereo3d::{
    downsample_mono_half, extract_k_r_t, mat3_mul, mat3_transpose, mat3_vec, resize_f32_2d,
    run_lri_3d_pipeline, scale_k, turbo_colormap, Lri3dConfig,
};
use crate::superres_hdr::{bilinear_sample, ensure_unpacked_and_depth, read_npy_f32_2d};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn load_png_rgb8(path: &Path) -> Result<(usize, usize, Vec<u8>)> {
    let decoder = png::Decoder::new(File::open(path).with_context(|| format!("Open {}", path.display()))?);
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let w = info.width as usize;
    let h = info.height as usize;
    let rgb = match info.color_type {
        png::ColorType::Rgb => buf[..w * h * 3].to_vec(),
        png::ColorType::Rgba => {
            let mut out = Vec::with_capacity(w * h * 3);
            for ch in buf[..w * h * 4].chunks_exact(4) {
                out.extend_from_slice(&ch[..3]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(w * h * 3);
            for &g in &buf[..w * h] {
                out.extend_from_slice(&[g, g, g]);
            }
            out
        }
        other => bail!("Unsupported PNG color type {:?} in {}", other, path.display()),
    };
    Ok((w, h, rgb))
}

#[inline]
fn srgb_to_linear(u: u8) -> f32 {
    let x = u as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn hsv_to_rgb8(h_deg: f32, s: f32, v: f32) -> [u8; 3] {
    let h = ((h_deg % 360.0) + 360.0) % 360.0;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

// ── A3: Synthetic Large-Format Bokeh, Refocus & 3D Normal Relighting ─────────

pub struct BokehConfig {
    pub input: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub focus_mm: Option<f32>,
    pub aperture_mm: f32,
    pub max_blur_px: f32,
    pub focus_sweep: usize,
    pub relight_dir: Option<[f32; 3]>,
    pub relight_strength: f32,
    pub relight_color: [f32; 3],
    pub stereo_width: usize,
    pub planes: usize,
    pub cpu_only: bool,
}

/// Depth-aware disc gather bokeh with foreground-silhouette protection + optical highlight bloom.
fn render_bokeh_frame(
    img_lin: &[f32],
    depth_mm: &[f32],
    w: usize,
    h: usize,
    focus_mm: f32,
    aperture_mm: f32,
    fx_px: f32,
    max_blur_px: f32,
) -> Vec<u8> {
    let npix = w * h;
    // Physical thin-lens Circle of Confusion radius in pixels:
    //   r_coc = 0.5 * fx_px * (aperture_mm / focus_mm) * |z - focus_mm| / z
    let scale_k = 0.5 * fx_px * (aperture_mm / focus_mm.max(50.0));
    let coc: Vec<f32> = (0..npix)
        .into_par_iter()
        .map(|i| {
            let z = depth_mm[i].max(80.0);
            (scale_k * (z - focus_mm).abs() / z).clamp(0.0, max_blur_px)
        })
        .collect();

    // Precompute golden-angle Vogel spiral disc offsets (36 taps = smooth circular bokeh balls)
    const N_TAPS: usize = 36;
    const GOLDEN_ANGLE: f32 = 2.3999632;
    let mut taps = [(0.0f32, 0.0f32); N_TAPS];
    for i in 0..N_TAPS {
        let r = ((i as f32 + 0.5) / N_TAPS as f32).sqrt();
        let theta = i as f32 * GOLDEN_ANGLE;
        taps[i] = (r * theta.cos(), r * theta.sin());
    }

    let mut out_rgb = vec![0u8; npix * 3];
    out_rgb
        .par_chunks_mut(w * 3)
        .enumerate()
        .for_each(|(y, row)| {
            let base = y * w;
            for x in 0..w {
                let idx = base + x;
                let r_center = coc[idx];
                let z_center = depth_mm[idx];
                if r_center < 0.75 {
                    row[x * 3] = srgb_u8(img_lin[idx * 3]);
                    row[x * 3 + 1] = srgb_u8(img_lin[idx * 3 + 1]);
                    row[x * 3 + 2] = srgb_u8(img_lin[idx * 3 + 2]);
                    continue;
                }

                let mut acc_r = img_lin[idx * 3] * 0.5;
                let mut acc_g = img_lin[idx * 3 + 1] * 0.5;
                let mut acc_b = img_lin[idx * 3 + 2] * 0.5;
                let mut acc_w = 0.5f32;

                for &(dx, dy) in &taps {
                    let sx = (x as f32 + dx * r_center).round().clamp(0.0, (w - 1) as f32) as usize;
                    let sy = (y as f32 + dy * r_center).round().clamp(0.0, (h - 1) as f32) as usize;
                    let sidx = sy * w + sx;
                    let z_s = depth_mm[sidx];
                    let r_s = coc[sidx];

                    // Foreground protection: a sharp foreground pixel (z_s < z_center - 15mm, small CoC)
                    // should NOT bleed into a blurred background pixel; conversely, a blurred foreground
                    // pixel (large r_s) CAN bleed softly over the background.
                    let w_depth = if z_s + 15.0 < z_center {
                        (r_s / r_center.max(1e-3)).clamp(0.05, 1.0)
                    } else {
                        1.0
                    };
                    // Slight optical specular boost for bright bokeh highlights
                    let lum = 0.2126 * img_lin[sidx * 3]
                        + 0.7152 * img_lin[sidx * 3 + 1]
                        + 0.0722 * img_lin[sidx * 3 + 2];
                    let w_hi = 1.0 + 1.8 * (lum - 0.65).max(0.0);
                    let w_tot = w_depth * w_hi;

                    acc_r += img_lin[sidx * 3] * w_tot;
                    acc_g += img_lin[sidx * 3 + 1] * w_tot;
                    acc_b += img_lin[sidx * 3 + 2] * w_tot;
                    acc_w += w_tot;
                }

                row[x * 3] = srgb_u8(acc_r / acc_w);
                row[x * 3 + 1] = srgb_u8(acc_g / acc_w);
                row[x * 3 + 2] = srgb_u8(acc_b / acc_w);
            }
        });
    out_rgb
}

/// Apply physically motivated Lambertian + Blinn-Phong 3D surface-normal relighting in linear RGB.
fn apply_normal_relighting(
    img_lin: &mut [f32],
    normals_rgb: &[u8],
    light_dir: [f32; 3],
    strength: f32,
    light_color: [f32; 3],
) {
    let len = (light_dir[0] * light_dir[0] + light_dir[1] * light_dir[1] + light_dir[2] * light_dir[2])
        .sqrt()
        .max(1e-6);
    let lx = light_dir[0] / len;
    let ly = light_dir[1] / len;
    let lz = light_dir[2] / len;
    // Halfway vector with viewer along (0, 0, -1)
    let hx = lx;
    let hy = ly;
    let hz = lz - 1.0;
    let hlen = (hx * hx + hy * hy + hz * hz).sqrt().max(1e-6);
    let (hx, hy, hz) = (hx / hlen, hy / hlen, hz / hlen);

    let s = strength.clamp(0.0, 2.0);
    img_lin
        .par_chunks_mut(3)
        .zip(normals_rgb.par_chunks_exact(3))
        .for_each(|(px, nrgb)| {
            let nx = (nrgb[0] as f32 / 127.5) - 1.0;
            let ny = (nrgb[1] as f32 / 127.5) - 1.0;
            let nz = (nrgb[2] as f32 / 127.5) - 1.0;
            let ndotl = (nx * lx + ny * ly + nz * lz).max(0.0);
            let ndoth = (nx * hx + ny * hy + nz * hz).max(0.0);
            let spec = ndoth.powf(24.0) * 0.25 * s;
            let shade = (1.0 - 0.35 * s) + s * ndotl;
            px[0] = (px[0] * shade * light_color[0] + spec * light_color[0]).max(0.0);
            px[1] = (px[1] * shade * light_color[1] + spec * light_color[1]).max(0.0);
            px[2] = (px[2] * shade * light_color[2] + spec * light_color[2]).max(0.0);
        });
}

pub fn run_bokeh_relight(cfg: &BokehConfig) -> Result<PathBuf> {
    let t0 = Instant::now();
    let station_dir = if cfg.input.is_dir() && cfg.input.join("depth_mm.npy").exists() {
        cfg.input.clone()
    } else {
        let stem = cfg
            .input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("capture");
        let target = cfg
            .input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{stem}_3d"));
        if !target.join("depth_mm.npy").exists() {
            println!("[*] Computing 5-cam 3D depth for {}...", cfg.input.display());
            run_lri_3d_pipeline(
                &cfg.input,
                Some(&target),
                &Lri3dConfig {
                    device: if cfg.cpu_only { "cpu".into() } else { "auto".into() },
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
        target
    };

    let out_dir = cfg.out_dir.clone().unwrap_or_else(|| {
        let base = station_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("capture")
            .strip_suffix("_3d")
            .unwrap_or("capture");
        station_dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{base}_bokeh"))
    });
    fs::create_dir_all(&out_dir)?;

    let (w, h, rgb_u8) = load_png_rgb8(&station_dir.join("fused_lrgb.png"))?;
    let (dh, dw, depth_raw) = read_npy_f32_2d(&station_dir.join("depth_mm.npy"))?;
    let depth_full = resize_f32_2d(&depth_raw, dw, dh, w, h);

    // Read focus distance & fx from scan_station.json if not explicitly supplied
    let mut auto_focus = percentile_f32(&depth_full, 50.0).clamp(150.0, 3000.0);
    let mut fx_px = (w as f32) * 0.80;
    if let Ok(txt) = fs::read_to_string(station_dir.join("scan_station.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
            if let Some(m) = v.get("medianDepthMm").and_then(|x| x.as_f64()) {
                auto_focus = (m as f32).clamp(150.0, 4000.0);
            }
            if let Some(fx) = v
                .get("intrinsics")
                .and_then(|k| k.get("fx"))
                .and_then(|x| x.as_f64())
            {
                fx_px = fx as f32;
            }
        }
    }
    let focus_mm = cfg.focus_mm.unwrap_or(auto_focus);

    // Convert fused_lrgb.png to linear float RGB
    let mut img_lin: Vec<f32> = rgb_u8.par_iter().map(|&u| srgb_to_linear(u)).collect();

    // Optional 3D surface-normal relighting
    let normals_path = station_dir.join("normals.png");
    if let Some(ldir) = cfg.relight_dir {
        if normals_path.exists() {
            let (nw, nh, n_rgb) = load_png_rgb8(&normals_path)?;
            let n_resized = if nw == w && nh == h {
                n_rgb
            } else {
                // Nearest/bilinear resize of normal map
                let mut out = vec![0u8; w * h * 3];
                for y in 0..h {
                    let sy = (y * nh) / h;
                    for x in 0..w {
                        let sx = (x * nw) / w;
                        let s = (sy * nw + sx) * 3;
                        let d = (y * w + x) * 3;
                        out[d..d + 3].copy_from_slice(&n_rgb[s..s + 3]);
                    }
                }
                out
            };
            apply_normal_relighting(
                &mut img_lin,
                &n_resized,
                ldir,
                cfg.relight_strength,
                cfg.relight_color,
            );
            let relit_u8: Vec<u8> = img_lin.par_iter().map(|&v| srgb_u8(v)).collect();
            write_png_rgb8(&out_dir.join("relit_3d.png"), w, h, &relit_u8)?;
            println!(
                "  [+] Applied 3D surface-normal relighting dir={:?} strength={:.2} -> relit_3d.png",
                ldir, cfg.relight_strength
            );
        }
    }

    println!(
        "[*] pureview-lab bokeh | {}x{} | focus={:.1} mm | virtual_aperture={:.1} mm | max_blur={:.1} px",
        w, h, focus_mm, cfg.aperture_mm, cfg.max_blur_px
    );

    let bokeh_rgb = render_bokeh_frame(
        &img_lin,
        &depth_full,
        w,
        h,
        focus_mm,
        cfg.aperture_mm,
        fx_px,
        cfg.max_blur_px,
    );
    let main_out = out_dir.join(format!("bokeh_f{:.0}mm.png", focus_mm));
    write_png_rgb8(&main_out, w, h, &bokeh_rgb)?;

    // Optional rack-focus sweep from 15th to 85th percentile scene depth
    if cfg.focus_sweep > 1 {
        let d_near = percentile_f32(&depth_full, 15.0).max(150.0);
        let d_far = percentile_f32(&depth_full, 85.0).max(d_near + 30.0);
        for s in 0..cfg.focus_sweep {
            let t = s as f32 / (cfg.focus_sweep - 1) as f32;
            let inv_z = (1.0 / d_near) * (1.0 - t) + (1.0 / d_far) * t;
            let zf = 1.0 / inv_z;
            let frame = render_bokeh_frame(
                &img_lin,
                &depth_full,
                w,
                h,
                zf,
                cfg.aperture_mm,
                fx_px,
                cfg.max_blur_px,
            );
            write_png_rgb8(
                &out_dir.join(format!("focus_sweep_{s:02}_{zf:.0}mm.png")),
                w,
                h,
                &frame,
            )?;
        }
        println!(
            "  [+] Rendered {}-frame rack-focus sweep ({:.0} mm -> {:.0} mm)",
            cfg.focus_sweep, d_near, d_far
        );
    }

    println!(
        "[+] Synthetic bokeh complete in {:.2}s -> {}",
        t0.elapsed().as_secs_f64(),
        main_out.display()
    );
    Ok(out_dir)
}

// ── A4: Physical Optical Filter Lab (Stokes Polarization & Multispectral) ────

pub struct FilterLabConfig {
    pub input: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub mode: String, // "auto" | "polarize" | "multispectral"
    pub stereo_width: usize,
    pub planes: usize,
    pub cpu_only: bool,
}

pub fn run_filter_lab(cfg: &FilterLabConfig) -> Result<PathBuf> {
    let t0 = Instant::now();
    let (unpacked_dir, depth_dir, cal, raw_arrays) =
        ensure_unpacked_and_depth(&cfg.input, cfg.stereo_width, cfg.planes, cfg.cpu_only)?;
    let (dh, dw, depth_raw) = read_npy_f32_2d(&depth_dir.join("depth_mm.npy"))?;

    // Check scan_station.json for Hall-effect `magAccessorySlot` auto-detection when mode=="auto"
    let mut mode = cfg.mode.to_ascii_lowercase();
    if mode == "auto" {
        if let Ok(txt) = fs::read_to_string(depth_dir.join("scan_station.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                let slot = v
                    .get("pose")
                    .and_then(|p| p.get("magAccessorySlot"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                if slot.to_ascii_lowercase().contains("multi")
                    || slot.to_ascii_lowercase().contains("ndvi")
                    || slot.to_ascii_lowercase().contains("nir")
                {
                    mode = "multispectral".into();
                } else {
                    mode = "polarize".into();
                }
            }
        }
        if mode == "auto" {
            mode = "polarize".into();
        }
    }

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
            .join(format!("{base}_{mode}"))
    });
    fs::create_dir_all(&out_dir)?;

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
    let (ref_hf, ref_wf, _) = raw_arrays
        .get(&ref_frame.stem)
        .context("Missing ref raw")?;
    let w_half = *ref_wf / 2;
    let h_half = *ref_hf / 2;
    let k_ref_h = scale_k(k_ref_full, 0.5, 0.5);
    let depth_h = resize_f32_2d(&depth_raw, dw, dh, w_half, h_half);
    let npix = w_half * h_half;

    // Depth-warp all 3 filterless monochrome sensors (A2, A3, A4) into the A1 reference frame
    let mut aligned_bands: Vec<(String, Vec<f32>)> = Vec::new();
    let (fx_r, fy_r, cx_r, cy_r) = (k_ref_h[0][0], k_ref_h[1][1], k_ref_h[0][2], k_ref_h[1][2]);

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
        let Ok((k_s_full, r_s, t_s)) = extract_k_r_t(c_cal) else {
            continue;
        };
        let (sw, sh, m_half) = downsample_mono_half(
            *fw,
            *fh,
            raw_u16,
            f.stats.black_level as f32,
            f.stats.white_level as f32,
        );
        let k_s_h = scale_k(k_s_full, 0.5, 0.5);
        let r_rel = mat3_mul(r_s, mat3_transpose(r_ref));
        let rt_ref = mat3_vec(r_rel, t_ref);
        let t_rel = [t_s[0] - rt_ref[0], t_s[1] - rt_ref[1], t_s[2] - rt_ref[2]];
        let (fx_s, fy_s, cx_s, cy_s) = (k_s_h[0][0], k_s_h[1][1], k_s_h[0][2], k_s_h[1][2]);

        let warped: Vec<f32> = (0..npix)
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
                    bilinear_sample(&m_half, sw, sh, us, vs)
                } else {
                    0.0
                }
            })
            .collect();
        aligned_bands.push((f.camera_id.clone(), warped));
    }

    if aligned_bands.len() < 3 {
        bail!(
            "Filter lab requires 3 monochrome sensors (A2, A3, A4), found {}",
            aligned_bands.len()
        );
    }

    let b0 = &aligned_bands[0].1;
    let b1 = &aligned_bands[1].1;
    let b2 = &aligned_bands[2].1;

    if mode == "polarize" {
        println!(
            "[*] pureview-lab filters | mode=stokes-polarization (0°={}, 45°={}, 90°={}) | {}x{}",
            aligned_bands[0].0, aligned_bands[1].0, aligned_bands[2].0, w_half, h_half
        );
        // Exact Stokes parameters from 0°, 45°, 90° linear polarizers:
        //   S0 = I0 + I90  (total intensity)
        //   S1 = I0 - I90
        //   S2 = 2*I45 - S0
        //   DoLP = sqrt(S1^2 + S2^2) / S0   in [0, 1]
        //   AoLP = 0.5 * atan2(S2, S1)      in [-pi/2, pi/2]
        //   Diffuse (glare-free)  = 0.5 * S0 * (1 - DoLP)
        //   Specular (glare-only) = 0.5 * S0 * DoLP
        let mut diffuse = vec![0.0f32; npix];
        let mut specular = vec![0.0f32; npix];
        let mut dolp = vec![0.0f32; npix];
        let mut aolp_hsv = vec![0u8; npix * 3];

        diffuse
            .par_iter_mut()
            .zip(specular.par_iter_mut())
            .zip(dolp.par_iter_mut())
            .zip(aolp_hsv.par_chunks_mut(3))
            .enumerate()
            .for_each(|(i, (((df, sp), dl), hsv_px))| {
                let i0 = b0[i].max(0.0);
                let i45 = b1[i].max(0.0);
                let i90 = b2[i].max(0.0);
                let s0 = (i0 + i90).max(1e-5);
                let s1 = i0 - i90;
                let s2 = 2.0 * i45 - s0;
                let p = ((s1 * s1 + s2 * s2).sqrt() / s0).clamp(0.0, 1.0);
                let phi = 0.5 * s2.atan2(s1); // [-pi/2, pi/2]
                let hue_deg = ((phi + std::f32::consts::FRAC_PI_2) / std::f32::consts::PI) * 360.0;
                *dl = p;
                *df = (0.5 * s0 * (1.0 - p)).max(0.0);
                *sp = (0.5 * s0 * p).max(0.0);
                let c = hsv_to_rgb8(hue_deg, p.sqrt(), (0.5 * s0 * 2.5).clamp(0.0, 1.0));
                hsv_px[0] = c[0];
                hsv_px[1] = c[1];
                hsv_px[2] = c[2];
            });

        let p99 = percentile_f32(&diffuse, 99.0).max(1e-4);
        let diff_u8: Vec<u8> = diffuse.par_iter().map(|&v| srgb_u8((v / p99).clamp(0.0, 1.0))).collect();
        let spec_u8: Vec<u8> = specular.par_iter().map(|&v| srgb_u8((v / p99).clamp(0.0, 1.0))).collect();
        let dolp_rgb = turbo_colormap(&dolp);

        write_png_gray8(&out_dir.join("diffuse_glare_free.png"), w_half, h_half, &diff_u8)?;
        write_png_gray8(&out_dir.join("specular_only.png"), w_half, h_half, &spec_u8)?;
        write_png_rgb8(&out_dir.join("polarization_dolp.png"), w_half, h_half, &dolp_rgb)?;
        write_png_rgb8(&out_dir.join("polarization_aolp_hsv.png"), w_half, h_half, &aolp_hsv)?;

        let mean_dolp = dolp.iter().map(|&v| v as f64).sum::<f64>() / npix as f64;
        fs::write(
            out_dir.join("filter_report.json"),
            serde_json::to_string_pretty(&json!({
                "mode": "polarize",
                "bands": [aligned_bands[0].0, aligned_bands[1].0, aligned_bands[2].0],
                "meanDoLP": mean_dolp,
                "elapsedSec": t0.elapsed().as_secs_f64(),
            }))?,
        )?;
        println!(
            "[+] Stokes polarization complete (mean DoLP={:.3}) in {:.2}s -> {}",
            mean_dolp,
            t0.elapsed().as_secs_f64(),
            out_dir.display()
        );
    } else {
        println!(
            "[*] pureview-lab filters | mode=multispectral (B1={}, B2={}, B3/NIR={}) | {}x{}",
            aligned_bands[0].0, aligned_bands[1].0, aligned_bands[2].0, w_half, h_half
        );
        let p0 = percentile_f32(b0, 99.0).max(1e-4);
        let p1 = percentile_f32(b1, 99.0).max(1e-4);
        let p2 = percentile_f32(b2, 99.0).max(1e-4);

        let mut fc_rgb = vec![0u8; npix * 3];
        let mut ndvi01 = vec![0.0f32; npix];
        fc_rgb
            .par_chunks_mut(3)
            .zip(ndvi01.par_iter_mut())
            .enumerate()
            .for_each(|(i, (px, nd))| {
                let r_band = (b0[i] / p0).clamp(0.0, 1.0);
                let g_band = (b1[i] / p1).clamp(0.0, 1.0);
                let nir_band = (b2[i] / p2).clamp(0.0, 1.0);
                // False-color CIR (NIR -> R, Red -> G, Green -> B)
                px[0] = srgb_u8(nir_band);
                px[1] = srgb_u8(r_band);
                px[2] = srgb_u8(g_band);
                let ndvi = (nir_band - r_band) / (nir_band + r_band + 1e-4);
                *nd = (0.5 * (ndvi + 1.0)).clamp(0.0, 1.0);
            });

        let ndvi_rgb = turbo_colormap(&ndvi01);
        write_png_rgb8(&out_dir.join("multispectral_falsecolor.png"), w_half, h_half, &fc_rgb)?;
        write_png_rgb8(&out_dir.join("ndvi_map.png"), w_half, h_half, &ndvi_rgb)?;
        for (bi, (cid, band)) in aligned_bands.iter().take(3).enumerate() {
            let pb = percentile_f32(band, 99.0).max(1e-4);
            let bu8: Vec<u8> = band.par_iter().map(|&v| srgb_u8((v / pb).clamp(0.0, 1.0))).collect();
            write_png_gray8(&out_dir.join(format!("band{bi}_{cid}.png")), w_half, h_half, &bu8)?;
        }
        fs::write(
            out_dir.join("filter_report.json"),
            serde_json::to_string_pretty(&json!({
                "mode": "multispectral",
                "bands": [aligned_bands[0].0, aligned_bands[1].0, aligned_bands[2].0],
                "elapsedSec": t0.elapsed().as_secs_f64(),
            }))?,
        )?;
        println!(
            "[+] Zero-Bayer multispectral + NDVI complete in {:.2}s -> {}",
            t0.elapsed().as_secs_f64(),
            out_dir.display()
        );
    }

    Ok(out_dir)
}
