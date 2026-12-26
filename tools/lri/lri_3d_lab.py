#!/usr/bin/env python3
"""
PureView 9 5-Camera Computational 3D Scanner & L-RGB Fusion Lab (`pureview-lri-3d`).

Processes a Nokia 9 PureView 5-sensor `.lri` capture (or its `_unpacked` directory containing
`calibration.json` + `raw_stack.npz`) on NVIDIA CUDA GPUs (e.g. RTX 2000 Ada via PyTorch)
with automatic vectorized NumPy/SciPy CPU fallback.

Outputs:
  1. `depth_mm.npy` & `depth_16bit.png` & `depth_vis.png`
     Metric 3D depth map (millimeters) computed via 5-camera 2D plane-sweep multi-view stereo
     using the factory-calibrated K, [R|t], and equilateral 3-mono + 2-RGB hexagonal array
     (25.80 mm horizontal / 22.33 mm equilateral triangle baselines — zero blind edge angle).
  2. `confidence.png` & `normals.png`
     Per-pixel stereo confidence and 3D surface normal map.
  3. `pointcloud.ply`
     Binary little-endian colored 3D point cloud (with per-point surface normals) ready for
     Blender, CloudCompare, MeshLab, and Open3D — plus `scan_station.json` merging `.pose.json`.
  4. `fused_lrgb.png` & `fused_mono3.png` & `fusion_compare.png`
     Depth-warped 5-sensor L-RGB computational fusion (3x filterless monochrome luminance +
     2x RGB chroma with factory D65 ForwardMatrix -> sRGB color science) and 3-mono B&W master.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
import time
from pathlib import Path
from typing import Any

import numpy as np
from PIL import Image, ImageDraw, ImageFont

try:
    import torch
    import torch.nn.functional as F

    HAS_TORCH = True
except ImportError:
    torch = None  # type: ignore
    F = None  # type: ignore
    HAS_TORCH = False

try:
    from scipy.ndimage import map_coordinates, uniform_filter

    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

# Allow running both standalone and alongside unpack_lri.py
sys.path.insert(0, str(Path(__file__).resolve().parent))
import unpack_lri as ul  # noqa: E402


# Standard CIE XYZ (D50 PCS) -> linear sRGB matrix (Bradford D50 -> D65 already baked into standard sRGB PCS)
XYZ_D50_TO_SRGB = np.array(
    [
        [3.1338561, -1.6168667, -0.4906146],
        [-0.9787684, 1.9161415, 0.0334540],
        [0.0719453, -0.2289914, 1.4052427],
    ],
    dtype=np.float32,
)


def _select_device(requested: str) -> str:
    req = requested.lower()
    if req == "cpu":
        return "cpu-numpy"
    if HAS_TORCH:
        if req in ("auto", "cuda") and torch.cuda.is_available():
            return "cuda"
        if req == "cuda":
            print("[WARN] --device cuda requested but torch.cuda.is_available() is False; using CPU.", file=sys.stderr)
        if req in ("auto", "torch-cpu"):
            return "torch-cpu"
    elif req == "cuda":
        print("[WARN] --device cuda requested but PyTorch is not installed in this shell; use `nix develop .#gpu-lab`.", file=sys.stderr)
    return "cpu-numpy"


# ── Radiometric Prep & Color Science ─────────────────────────────────────────


def _srgb_encode(lin: np.ndarray) -> np.ndarray:
    x = np.clip(lin, 0.0, 1.0)
    out = np.where(x <= 0.0031308, x * 12.92, 1.055 * np.power(np.maximum(x, 1e-8), 1.0 / 2.4) - 0.055)
    return np.clip(out * 255.0 + 0.5, 0, 255).astype(np.uint8)


def _turbo_colormap(x01: np.ndarray) -> np.ndarray:
    """Google Turbo perceptually uniform depth colormap (vectorized polynomial, returns HxWx3 uint8)."""
    x = np.clip(x01.astype(np.float32), 0.0, 1.0)
    r = np.clip(0.13572138 + x * (4.61539260 + x * (-42.66032258 + x * (132.13108234 + x * (-152.94239396 + x * 59.28637943)))), 0.0, 1.0)
    g = np.clip(0.09140261 + x * (2.19418839 + x * (4.84296658 + x * (-14.18503333 + x * (4.27729857 + x * 2.82956604)))), 0.0, 1.0)
    b = np.clip(0.10667330 + x * (12.64194608 + x * (-60.58204836 + x * (110.36276771 + x * (-89.90310912 + x * 27.34824973)))), 0.0, 1.0)
    return (np.stack([r, g, b], axis=-1) * 255.0 + 0.5).astype(np.uint8)


def _parse_bayer_red_xy(bayer_str: str) -> tuple[int, int]:
    idx = bayer_str.upper().find("R")
    if idx < 0:
        return (0, 0)
    return (idx % 2, idx // 2)


def _demosaic_rgb_half(
    raw_u16: np.ndarray,
    bayer_str: str,
    black: float,
    white: float,
    d65_cal: dict[str, Any] | None,
) -> tuple[np.ndarray, np.ndarray]:
    """
    Fast, artifact-free 2x2 superpixel linear RGB demosaic (2016x1508 from 4032x3016)
    with factory D65 white balance & ForwardMatrix -> linear sRGB color transform.
    Returns (linear_srgb [H/2, W/2, 3], linear_luma [H/2, W/2]).
    """
    lin = np.clip((raw_u16.astype(np.float32) - black) / max(1.0, white - black), 0.0, 1.0)
    h2 = (lin.shape[0] // 2) * 2
    w2 = (lin.shape[1] // 2) * 2
    crop = lin[:h2, :w2]

    rx, ry = _parse_bayer_red_xy(bayer_str)
    bx, by = 1 - rx, 1 - ry
    r = crop[ry::2, rx::2]
    b = crop[by::2, bx::2]
    g = 0.5 * (crop[ry::2, bx::2] + crop[by::2, rx::2])

    rg_ratio = d65_cal.get("rg_ratio") if d65_cal else None
    bg_ratio = d65_cal.get("bg_ratio") if d65_cal else None
    if rg_ratio and bg_ratio and 0.1 < rg_ratio < 3.0 and 0.1 < bg_ratio < 3.0:
        r_wb = r / float(rg_ratio)
        b_wb = b / float(bg_ratio)
    else:
        gm = float(np.mean(g)) + 1e-5
        r_wb = r * (gm / (float(np.mean(r)) + 1e-5))
        b_wb = b * (gm / (float(np.mean(b)) + 1e-5))

    cam_rgb = np.stack([r_wb, g, b_wb], axis=-1)

    # Apply D65 ForwardMatrix (Camera WB RGB -> CIE XYZ D50 -> linear sRGB) when valid
    fm = d65_cal.get("forward_matrix") if d65_cal else None
    if fm is not None:
        fm_arr = np.array(fm, dtype=np.float32)
        if fm_arr.shape == (3, 3) and np.all(np.isfinite(fm_arr)) and float(np.trace(fm_arr)) > 0.5:
            cam_to_srgb = XYZ_D50_TO_SRGB @ fm_arr
            # Normalize rows so neutral [1,1,1] stays neutral [1,1,1]
            row_sums = cam_to_srgb.sum(axis=1, keepdims=True)
            row_sums = np.where(np.abs(row_sums) > 1e-3, row_sums, 1.0)
            cam_to_srgb = cam_to_srgb / row_sums
            srgb = np.einsum("ij,hwj->hwi", cam_to_srgb, cam_rgb)
        else:
            srgb = cam_rgb
    else:
        srgb = cam_rgb

    srgb = np.clip(srgb, 0.0, 2.0)
    luma = 0.2126 * srgb[..., 0] + 0.7152 * srgb[..., 1] + 0.0722 * srgb[..., 2]
    return srgb.astype(np.float32), luma.astype(np.float32)


def _downsample_mono_half(raw_u16: np.ndarray, black: float, white: float) -> np.ndarray:
    """2x2 box-averaged linear monochrome luminance (2016x1508 from 4032x3016)."""
    lin = np.clip((raw_u16.astype(np.float32) - black) / max(1.0, white - black), 0.0, 1.0)
    h2 = (lin.shape[0] // 2) * 2
    w2 = (lin.shape[1] // 2) * 2
    return lin[:h2, :w2].reshape(h2 // 2, 2, w2 // 2, 2).mean(axis=(1, 3)).astype(np.float32)


def _resize_f32(arr: np.ndarray, target_h: int, target_w: int) -> np.ndarray:
    if arr.shape[0] == target_h and arr.shape[1] == target_w:
        return arr
    if arr.ndim == 2:
        im = Image.fromarray(arr, mode="F").resize((target_w, target_h), Image.Resampling.BILINEAR)
        return np.asarray(im, dtype=np.float32)
    chans = [
        np.asarray(Image.fromarray(arr[..., c], mode="F").resize((target_w, target_h), Image.Resampling.BILINEAR), dtype=np.float32)
        for c in range(arr.shape[2])
    ]
    return np.stack(chans, axis=-1)


def _extract_k_r_t(cal_entry: dict[str, Any]) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Extracts 3x3 K, 3x3 R, 3x1 t (mm) scanning all focus_bundles (Nokia 9 puts R/t in bundle[2])."""
    bundles = cal_entry.get("geometry", {}).get("focus_bundles", [])
    intr = next((b for b in bundles if b.get("K")), None)
    extr = next((b for b in bundles if b.get("R") and b.get("t")), None)
    if intr is None:
        raise ValueError(f"Missing intrinsics K for {cal_entry.get('camera_id')}")
    K = np.array(intr["K"], dtype=np.float64)
    if extr is not None:
        R = np.array(extr["R"], dtype=np.float64)
        t = np.array(extr["t"], dtype=np.float64).reshape(3)
    else:
        R = np.eye(3, dtype=np.float64)
        t = np.zeros(3, dtype=np.float64)
    return K, R, t


def _scale_K(K: np.ndarray, sx: float, sy: float) -> np.ndarray:
    Ks = K.copy()
    Ks[0, 0] *= sx
    Ks[0, 2] *= sx
    Ks[1, 1] *= sy
    Ks[1, 2] *= sy
    return Ks


def _homography_ref_to_src(K_ref: np.ndarray, K_src: np.ndarray, R_rel: np.ndarray, t_rel: np.ndarray, z_mm: float) -> np.ndarray:
    """
    Exact fronto-parallel plane homography mapping reference pixel u_ref at depth z_mm
    into source camera pixel u_src, where X_src = R_rel * X_ref + t_rel (verified on real Nokia 9 LRI).
    """
    n = np.array([[0.0, 0.0, 1.0]], dtype=np.float64)
    M = R_rel + (t_rel.reshape(3, 1) @ n) / float(z_mm)
    return K_src @ M @ np.linalg.inv(K_ref)


# ── Local Mean/Std Normalization (Makes Mono <-> RGB Stereo Illumination-Invariant) ──


def _box_mean_np(img: np.ndarray, win: int) -> np.ndarray:
    if HAS_SCIPY:
        return uniform_filter(img, size=win, mode="reflect").astype(np.float32)
    # Pure NumPy integral-image box filter fallback
    pad = win // 2
    p = np.pad(img, ((pad, pad), (pad, pad)), mode="reflect").astype(np.float64)
    cs = np.pad(p, ((1, 0), (1, 0)), mode="constant").cumsum(axis=0).cumsum(axis=1)
    h, w = img.shape
    return ((cs[win : win + h, win : win + w] - cs[:h, win : win + w] - cs[win : win + h, :w] + cs[:h, :w]) / (win * win)).astype(np.float32)


def _zncc_prep_np(img: np.ndarray, win: int = 7) -> tuple[np.ndarray, np.ndarray]:
    mu = _box_mean_np(img, win)
    mu2 = _box_mean_np(img * img, win)
    std = np.sqrt(np.maximum(mu2 - mu * mu, 1e-6))
    return mu, std


# ── GPU (PyTorch CUDA) 5-Camera Plane-Sweep Multi-View Stereo ────────────────


def _plane_sweep_torch(
    ref_img: np.ndarray,
    src_imgs: list[np.ndarray],
    K_ref: np.ndarray,
    src_geom: list[tuple[np.ndarray, np.ndarray, np.ndarray]],
    depths_mm: np.ndarray,
    win: int,
    device_str: str,
) -> tuple[np.ndarray, np.ndarray]:
    dev = torch.device("cuda" if device_str == "cuda" else "cpu")
    H, W = ref_img.shape
    pad = win // 2

    def box_mean(t: "torch.Tensor") -> "torch.Tensor":
        return F.avg_pool2d(F.pad(t, (pad, pad, pad, pad), mode="reflect"), kernel_size=win, stride=1)

    ref_t = torch.from_numpy(ref_img).to(dev, dtype=torch.float32)[None, None]
    ref_mu = box_mean(ref_t)
    ref_var = (box_mean(ref_t * ref_t) - ref_mu * ref_mu).clamp_min(1e-6)
    ref_std = torch.sqrt(ref_var)
    ref_norm = (ref_t - ref_mu) / ref_std

    src_tensors = []
    for s_img in src_imgs:
        st = torch.from_numpy(s_img).to(dev, dtype=torch.float32)[None, None]
        s_mu = box_mean(st)
        s_std = torch.sqrt((box_mean(st * st) - s_mu * s_mu).clamp_min(1e-6))
        src_tensors.append((st - s_mu) / s_std)

    # Homogeneous pixel grid in reference camera
    yy, xx = torch.meshgrid(
        torch.arange(H, device=dev, dtype=torch.float32),
        torch.arange(W, device=dev, dtype=torch.float32),
        indexing="ij",
    )
    ones = torch.ones_like(xx)
    # (3, H*W)
    pix_hom = torch.stack([xx.reshape(-1), yy.reshape(-1), ones.reshape(-1)], dim=0)

    n_planes = len(depths_mm)
    n_src = len(src_tensors)
    k_keep = max(1, n_src - 1)  # Robust best-(N-1)-of-N view selection handles single-lens occlusion!

    cost_vol = torch.empty((n_planes, H, W), device=dev, dtype=torch.float32)

    with torch.no_grad():
        for pi, z in enumerate(depths_mm):
            per_view_costs = []
            for si, (K_s, R_s, t_s) in enumerate(src_geom):
                Hm = _homography_ref_to_src(K_ref, K_s, R_s, t_s, float(z))
                Ht = torch.from_numpy(Hm.astype(np.float32)).to(dev)
                proj = Ht @ pix_hom
                w_coord = proj[2].clamp_min(1e-6)
                u_s = (proj[0] / w_coord).reshape(H, W)
                v_s = (proj[1] / w_coord).reshape(H, W)

                # Normalize pixel coords to [-1, 1] for align_corners=True
                gx = (2.0 * u_s / max(W - 1, 1)) - 1.0
                gy = (2.0 * v_s / max(H - 1, 1)) - 1.0
                grid = torch.stack([gx, gy], dim=-1)[None]

                warped = F.grid_sample(src_tensors[si], grid, mode="bilinear", padding_mode="border", align_corners=True)
                # ZNCC similarity in [-1, 1] -> cost in [0, 2]
                zncc = box_mean(ref_norm * warped).clamp(-1.0, 1.0)
                cost = 1.0 - zncc
                # Penalize out-of-bounds samples so borders don't get false matches
                oob = (u_s < 1.0) | (u_s > W - 2.0) | (v_s < 1.0) | (v_s > H - 2.0)
                cost = torch.where(oob[None, None], torch.full_like(cost, 1.5), cost)
                per_view_costs.append(cost[0, 0])

            stacked = torch.stack(per_view_costs, dim=0)  # (N_src, H, W)
            if n_src > 2:
                vals, _ = torch.topk(stacked, k=k_keep, dim=0, largest=False)
                agg = vals.mean(dim=0)
            else:
                agg = stacked.mean(dim=0)
            # Mild spatial aggregation across cost plane
            cost_vol[pi] = box_mean(agg[None, None])[0, 0]

        # Winner-take-all + sub-plane parabolic refinement in inverse-depth space
        min_cost, best_idx = torch.min(cost_vol, dim=0)
        idx_prev = (best_idx - 1).clamp(0, n_planes - 1)
        idx_next = (best_idx + 1).clamp(0, n_planes - 1)

        c0 = cost_vol.gather(0, idx_prev[None])[0]
        c1 = min_cost
        c2 = cost_vol.gather(0, idx_next[None])[0]
        denom = (c0 - 2.0 * c1 + c2).clamp_min(1e-5)
        delta = (0.5 * (c0 - c2) / denom).clamp(-0.5, 0.5)
        # Don't interpolate at boundaries
        interior = (best_idx > 0) & (best_idx < n_planes - 1)
        sub_idx = best_idx.float() + torch.where(interior, delta, torch.zeros_like(delta))

        inv_min = 1.0 / float(depths_mm[-1])
        inv_max = 1.0 / float(depths_mm[0])
        # depths_mm is sorted ascending -> inv_depth goes from inv_max (idx 0) to inv_min (idx N-1)
        inv_d = inv_max + (sub_idx / max(n_planes - 1, 1)) * (inv_min - inv_max)
        depth_map = (1.0 / inv_d.clamp_min(1e-6)).cpu().numpy().astype(np.float32)

        # Confidence combines ZNCC match quality (1 - min_cost), uniqueness margin, and local texture
        mean_cost = cost_vol.mean(dim=0)
        uniqueness = ((mean_cost - min_cost) / (mean_cost + 1e-4)).clamp(0.0, 1.0)
        texture = (ref_std[0, 0] / 0.025).clamp(0.0, 1.0)
        match_q = (1.0 - min_cost).clamp(0.0, 1.0)
        conf = (match_q * uniqueness * texture).clamp(0.0, 1.0).cpu().numpy().astype(np.float32)

    return depth_map, conf


# ── CPU (NumPy/SciPy) 5-Camera Plane-Sweep Multi-View Stereo Fallback ────────


def _bilinear_sample_np(img: np.ndarray, u: np.ndarray, v: np.ndarray) -> np.ndarray:
    if HAS_SCIPY:
        return map_coordinates(img, [v, u], order=1, mode="nearest").astype(np.float32)
    h, w = img.shape
    u0 = np.clip(np.floor(u).astype(np.int32), 0, w - 1)
    v0 = np.clip(np.floor(v).astype(np.int32), 0, h - 1)
    u1 = np.clip(u0 + 1, 0, w - 1)
    v1 = np.clip(v0 + 1, 0, h - 1)
    du = (u - u0).astype(np.float32)
    dv = (v - v0).astype(np.float32)
    return (
        img[v0, u0] * (1 - du) * (1 - dv)
        + img[v0, u1] * du * (1 - dv)
        + img[v1, u0] * (1 - du) * dv
        + img[v1, u1] * du * dv
    ).astype(np.float32)


def _plane_sweep_numpy(
    ref_img: np.ndarray,
    src_imgs: list[np.ndarray],
    K_ref: np.ndarray,
    src_geom: list[tuple[np.ndarray, np.ndarray, np.ndarray]],
    depths_mm: np.ndarray,
    win: int,
) -> tuple[np.ndarray, np.ndarray]:
    H, W = ref_img.shape
    ref_mu, ref_std = _zncc_prep_np(ref_img, win)
    ref_norm = (ref_img - ref_mu) / ref_std

    src_norms = []
    for s_img in src_imgs:
        smu, sstd = _zncc_prep_np(s_img, win)
        src_norms.append((s_img - smu) / sstd)

    yy, xx = np.mgrid[0:H, 0:W].astype(np.float32)
    n_planes = len(depths_mm)
    n_src = len(src_norms)
    k_keep = max(1, n_src - 1)

    cost_vol = np.empty((n_planes, H, W), dtype=np.float32)

    for pi, z in enumerate(depths_mm):
        view_costs = np.empty((n_src, H, W), dtype=np.float32)
        for si, (K_s, R_s, t_s) in enumerate(src_geom):
            Hm = _homography_ref_to_src(K_ref, K_s, R_s, t_s, float(z)).astype(np.float32)
            denom = np.maximum(Hm[2, 0] * xx + Hm[2, 1] * yy + Hm[2, 2], 1e-6)
            u_s = (Hm[0, 0] * xx + Hm[0, 1] * yy + Hm[0, 2]) / denom
            v_s = (Hm[1, 0] * xx + Hm[1, 1] * yy + Hm[1, 2]) / denom
            warped = _bilinear_sample_np(src_norms[si], u_s, v_s)
            zncc = np.clip(_box_mean_np(ref_norm * warped, win), -1.0, 1.0)
            c = 1.0 - zncc
            oob = (u_s < 1.0) | (u_s > W - 2.0) | (v_s < 1.0) | (v_s > H - 2.0)
            c[oob] = 1.5
            view_costs[si] = c

        if n_src > 2:
            view_costs.sort(axis=0)
            agg = view_costs[:k_keep].mean(axis=0)
        else:
            agg = view_costs.mean(axis=0)
        cost_vol[pi] = _box_mean_np(agg, win)

    best_idx = np.argmin(cost_vol, axis=0)
    grid_y, grid_x = np.indices((H, W))
    min_cost = cost_vol[best_idx, grid_y, grid_x]
    idx_prev = np.clip(best_idx - 1, 0, n_planes - 1)
    idx_next = np.clip(best_idx + 1, 0, n_planes - 1)
    c0 = cost_vol[idx_prev, grid_y, grid_x]
    c2 = cost_vol[idx_next, grid_y, grid_x]
    denom = np.maximum(c0 - 2.0 * min_cost + c2, 1e-5)
    delta = np.clip(0.5 * (c0 - c2) / denom, -0.5, 0.5)
    interior = (best_idx > 0) & (best_idx < n_planes - 1)
    sub_idx = best_idx.astype(np.float32) + np.where(interior, delta, 0.0)

    inv_min = 1.0 / float(depths_mm[-1])
    inv_max = 1.0 / float(depths_mm[0])
    inv_d = inv_max + (sub_idx / max(n_planes - 1, 1)) * (inv_min - inv_max)
    depth_map = (1.0 / np.maximum(inv_d, 1e-6)).astype(np.float32)

    mean_cost = cost_vol.mean(axis=0)
    uniqueness = np.clip((mean_cost - min_cost) / (mean_cost + 1e-4), 0.0, 1.0)
    texture = np.clip(ref_std / 0.025, 0.0, 1.0)
    match_q = np.clip(1.0 - min_cost, 0.0, 1.0)
    conf = np.clip(match_q * uniqueness * texture, 0.0, 1.0).astype(np.float32)
    return depth_map, conf


# ── Edge-Preserving Confidence-Weighted Guided Depth Refinement ─────────────


def _guided_filter_np(guide: np.ndarray, src: np.ndarray, radius: int = 8, eps: float = 1e-3) -> np.ndarray:
    """O(N) He et al. edge-preserving Guided Filter using box means."""
    win = 2 * radius + 1
    mean_I = _box_mean_np(guide, win)
    mean_p = _box_mean_np(src, win)
    corr_I = _box_mean_np(guide * guide, win)
    corr_Ip = _box_mean_np(guide * src, win)

    var_I = np.maximum(corr_I - mean_I * mean_I, 0.0)
    cov_Ip = corr_Ip - mean_I * mean_p
    a = cov_Ip / (var_I + eps)
    b = mean_p - a * mean_I

    mean_a = _box_mean_np(a, win)
    mean_b = _box_mean_np(b, win)
    return (mean_a * guide + mean_b).astype(np.float32)


def _refine_depth_guided(
    depth_mm: np.ndarray,
    conf: np.ndarray,
    guide_luma: np.ndarray,
    min_depth_mm: float,
    max_depth_mm: float,
) -> np.ndarray:
    """
    Fills textureless regions (e.g. flat black monitors/walls) in inverse-depth space via
    multi-scale confidence-weighted normalized diffusion, then snaps edges cleanly to the
    luminance guide using an O(N) Guided Filter while preserving high-confidence depth anchors.
    """
    inv_d = (1.0 / np.clip(depth_mm, min_depth_mm, max_depth_mm)).astype(np.float32)
    # Weight strongly by squared stereo confidence so random confetti in flat regions has ~0 weight
    w0 = np.clip((conf - 0.04) / 0.25, 0.0, 1.0) ** 2
    w0 = w0.astype(np.float32)

    # Multi-scale normalized convolution fills holes across large flat patches cleanly
    filled = inv_d.copy()
    w_cur = w0.copy()
    for win in (65, 31, 15):
        num = _box_mean_np(filled * w_cur, win)
        den = _box_mean_np(w_cur, win)
        valid = den > 1e-5
        interp = np.where(valid, num / np.maximum(den, 1e-5), filled)
        # Keep confident anchors intact, fill low-confidence holes from coarse context
        blend = np.clip(w0 * 4.0, 0.0, 1.0)
        filled = blend * inv_d + (1.0 - blend) * interp
        w_cur = np.maximum(w_cur, np.where(valid, 0.15, 0.0)).astype(np.float32)

    # Edge-preserving Guided Filter aligns depth transitions to real luminance edges
    g_norm = guide_luma / max(float(np.percentile(guide_luma, 99.0)), 1e-3)
    g_norm = np.clip(g_norm, 0.0, 1.0).astype(np.float32)
    refined_inv = _guided_filter_np(g_norm, filled, radius=9, eps=2e-3)

    # Re-anchor strongest textured stereo pixels so metric accuracy stays exact
    anchor = np.clip((conf - 0.22) / 0.35, 0.0, 1.0).astype(np.float32)
    final_inv = anchor * inv_d + (1.0 - anchor) * refined_inv
    return (1.0 / np.clip(final_inv, 1.0 / max_depth_mm, 1.0 / min_depth_mm)).astype(np.float32)


# ── Depth-Guided 5-Sensor L-RGB Computational Fusion ─────────────────────────


def _warp_image_by_depth(
    src_img: np.ndarray,
    depth_mm: np.ndarray,
    K_ref: np.ndarray,
    K_src: np.ndarray,
    R_rel: np.ndarray,
    t_rel: np.ndarray,
) -> tuple[np.ndarray, np.ndarray]:
    """Warps a 2D or HxWx3 source image into reference camera coordinates using per-pixel 3D depth."""
    H, W = depth_mm.shape
    yy, xx = np.mgrid[0:H, 0:W].astype(np.float64)
    fx_r, fy_r = K_ref[0, 0], K_ref[1, 1]
    cx_r, cy_r = K_ref[0, 2], K_ref[1, 2]

    Z = depth_mm.astype(np.float64)
    X = (xx - cx_r) * Z / fx_r
    Y = (yy - cy_r) * Z / fy_r

    # Transform 3D points into source camera: X_s = R * X_ref + t
    Xs = R_rel[0, 0] * X + R_rel[0, 1] * Y + R_rel[0, 2] * Z + t_rel[0]
    Ys = R_rel[1, 0] * X + R_rel[1, 1] * Y + R_rel[1, 2] * Z + t_rel[1]
    Zs = np.maximum(R_rel[2, 0] * X + R_rel[2, 1] * Y + R_rel[2, 2] * Z + t_rel[2], 1e-3)

    u_s = (K_src[0, 0] * Xs / Zs + K_src[0, 2]).astype(np.float32)
    v_s = (K_src[1, 1] * Ys / Zs + K_src[1, 2]).astype(np.float32)
    valid = (u_s >= 1.0) & (u_s <= W - 2.0) & (v_s >= 1.0) & (v_s <= H - 2.0)

    if src_img.ndim == 2:
        warped = _bilinear_sample_np(src_img, u_s, v_s)
    else:
        warped = np.stack([_bilinear_sample_np(src_img[..., c], u_s, v_s) for c in range(src_img.shape[2])], axis=-1)
    return warped, valid


def _robust_affine_match(src: np.ndarray, ref: np.ndarray, mask: np.ndarray) -> np.ndarray:
    """Matches warped mono luminance to reference luminance preserving true black level (no grey veil)."""
    if not np.any(mask):
        return src
    s_vals = src[mask]
    r_vals = ref[mask]
    s_lo, s_hi = float(np.percentile(s_vals, 15)), float(np.percentile(s_vals, 90))
    r_lo, r_hi = float(np.percentile(r_vals, 15)), float(np.percentile(r_vals, 90))
    if s_hi - s_lo < 1e-4 or r_hi - r_lo < 1e-4:
        scale = (float(np.median(r_vals)) + 1e-5) / (float(np.median(s_vals)) + 1e-5)
        return np.clip(src * scale, 0.0, 2.0).astype(np.float32)
    gain = float(np.clip((r_hi - r_lo) / (s_hi - s_lo), 0.15, 6.0))
    offset = r_lo - gain * s_lo
    return np.clip(src * gain + offset, 0.0, 2.0).astype(np.float32)


def compute_5cam_lrgb_fusion(
    ref_rgb: np.ndarray,
    ref_luma: np.ndarray,
    depth_mm: np.ndarray,
    K_ref: np.ndarray,
    mono_sources: list[tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray]],
    rgb_sources: list[tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray]],
    conf_map: np.ndarray | None = None,
) -> tuple[np.ndarray, np.ndarray]:
    """
    Depth-warped 5-sensor L-RGB computational fusion:
      - Luminance (L): robust occlusion- & confidence-gated fusion of the 3 filterless monochrome
        sensors (affine black-level & gain matched to ref_luma) -> ultra-clean B&W master.
      - Chroma (RGB / L): blended from both RGB sensors (A1 + warped A5) with shadow chroma roll-off
        so near-black areas never amplify RGB sensor noise into a purple/grey veil.
    """
    H, W = ref_luma.shape
    conf_w = np.clip(conf_map * 3.0 + 0.15, 0.15, 1.0).astype(np.float32) if conf_map is not None else np.ones((H, W), dtype=np.float32)

    # Warp and affine black/gain-match the 3 filterless monochrome sensors
    warped_monos: list[np.ndarray] = []
    valid_masks: list[np.ndarray] = []
    for mono_img, K_s, R_s, t_s in mono_sources:
        wm, vmask = _warp_image_by_depth(mono_img, depth_mm, K_ref, K_s, R_s, t_s)
        wm = _robust_affine_match(wm, ref_luma, vmask)
        warped_monos.append(wm)
        valid_masks.append(vmask)

    if warped_monos:
        # Robust occlusion-rejecting fusion: weight each mono view by photometric agreement & stereo confidence
        acc_luma = ref_luma * 0.50
        acc_w = np.full((H, W), 0.50, dtype=np.float32)
        for wm, vmask in zip(warped_monos, valid_masks):
            diff = np.abs(wm - ref_luma) / np.maximum(ref_luma + 0.03, 0.03)
            w_pix = np.exp(-6.0 * diff * diff) * vmask.astype(np.float32) * conf_w
            # Each aligned filterless mono carries ~2.4x SNR weight over single RGB
            acc_luma += wm * (w_pix * 1.6)
            acc_w += w_pix * 1.6
        fused_mono = (acc_luma / np.maximum(acc_w, 1e-5)).astype(np.float32)
    else:
        fused_mono = ref_luma.copy()

    # Warp & blend secondary RGB sensor(s) for cleaner chroma
    chroma_rgb = ref_rgb.copy()
    chroma_w = np.ones((H, W, 1), dtype=np.float32)
    for s_rgb, K_s, R_s, t_s in rgb_sources:
        wr, vmask = _warp_image_by_depth(s_rgb, depth_mm, K_ref, K_s, R_s, t_s)
        wr_luma = 0.2126 * wr[..., 0] + 0.7152 * wr[..., 1] + 0.0722 * wr[..., 2]
        diff = np.abs(wr_luma - ref_luma) / np.maximum(ref_luma + 0.03, 0.03)
        w_pix = (np.exp(-6.0 * diff * diff) * vmask.astype(np.float32) * conf_w)[..., None]
        chroma_rgb += wr * w_pix
        chroma_w += w_pix
    chroma_rgb = chroma_rgb / np.maximum(chroma_w, 1e-5)

    # Recombine ultra-clean 3-mono luminance with dual-RGB chromaticity + shadow noise roll-off
    chroma_luma = np.maximum(
        0.2126 * chroma_rgb[..., 0] + 0.7152 * chroma_rgb[..., 1] + 0.0722 * chroma_rgb[..., 2],
        1e-4,
    )
    # Soft chroma strength rolls off in deep near-zero shadows to prevent purple/grey chroma haze
    sat_gate = np.clip(chroma_luma / (chroma_luma + 0.012), 0.0, 1.0)[..., None]
    norm_chroma = sat_gate * (chroma_rgb / chroma_luma[..., None]) + (1.0 - sat_gate) * 1.0
    fused_lrgb = np.clip(norm_chroma * fused_mono[..., None], 0.0, 2.0).astype(np.float32)
    return fused_lrgb, fused_mono


# ── Surface Normals & Binary PLY 3D Point Cloud Exporter ─────────────────────


def compute_normals_and_xyz(depth_mm: np.ndarray, K: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Back-projects depth_mm to (H,W,3) metric XYZ (mm) and unit surface normals (H,W,3)."""
    H, W = depth_mm.shape
    yy, xx = np.mgrid[0:H, 0:W].astype(np.float32)
    fx, fy = float(K[0, 0]), float(K[1, 1])
    cx, cy = float(K[0, 2]), float(K[1, 2])

    Z = depth_mm.astype(np.float32)
    X = (xx - cx) * Z / fx
    Y = (yy - cy) * Z / fy
    xyz = np.stack([X, Y, Z], axis=-1)

    # Finite-difference tangent vectors -> surface normals pointing toward camera (-Z)
    dX_du = np.gradient(xyz, axis=1)
    dX_dv = np.gradient(xyz, axis=0)
    nrm = np.cross(dX_dv, dX_du)
    norm_len = np.linalg.norm(nrm, axis=-1, keepdims=True)
    nrm = nrm / np.maximum(norm_len, 1e-6)
    # Orient consistently toward camera (-Z)
    flip = nrm[..., 2] > 0
    nrm[flip] *= -1.0
    return xyz, nrm.astype(np.float32)


def write_binary_ply(
    out_path: Path,
    xyz_mm: np.ndarray,
    normals: np.ndarray,
    rgb_u8: np.ndarray,
    valid_mask: np.ndarray,
    units: str = "mm",
) -> int:
    """Writes a fast binary_little_endian .ply point cloud with XYZ + normals + RGB colors."""
    pts = xyz_mm[valid_mask]
    nrm = normals[valid_mask]
    col = rgb_u8[valid_mask]
    if units == "m":
        pts = pts * 0.001
    count = int(pts.shape[0])

    header = (
        "ply\n"
        "format binary_little_endian 1.0\n"
        f"comment Generated by pureview-lri-3d (units={units})\n"
        f"element vertex {count}\n"
        "property float x\n"
        "property float y\n"
        "property float z\n"
        "property float nx\n"
        "property float ny\n"
        "property float nz\n"
        "property uchar red\n"
        "property uchar green\n"
        "property uchar blue\n"
        "end_header\n"
    ).encode("ascii")

    dtype = np.dtype(
        [
            ("x", "<f4"), ("y", "<f4"), ("z", "<f4"),
            ("nx", "<f4"), ("ny", "<f4"), ("nz", "<f4"),
            ("r", "u1"), ("g", "u1"), ("b", "u1"),
        ]
    )
    buf = np.empty(count, dtype=dtype)
    buf["x"] = pts[:, 0]
    buf["y"] = pts[:, 1]
    buf["z"] = pts[:, 2]
    buf["nx"] = nrm[:, 0]
    buf["ny"] = nrm[:, 1]
    buf["nz"] = nrm[:, 2]
    buf["r"] = col[:, 0]
    buf["g"] = col[:, 1]
    buf["b"] = col[:, 2]

    with out_path.open("wb") as fp:
        fp.write(header)
        fp.write(buf.tobytes())
    return count


def render_comparison_board(
    single_rgb_u8: np.ndarray,
    fused_lrgb_u8: np.ndarray,
    depth_vis_u8: np.ndarray,
    normals_u8: np.ndarray,
    meta_line: str,
    out_path: Path,
) -> None:
    """2x2 studio review board: Single RGB vs 5-Cam L-RGB Fusion vs Metric Depth vs 3D Normals."""
    tile_w, tile_h = 720, 540
    hdr_h = 30
    pad = 12
    cw = 2 * tile_w + 3 * pad
    ch = 2 * (tile_h + hdr_h) + 3 * pad + 38

    board = Image.new("RGB", (cw, ch), (11, 14, 23))
    draw = ImageDraw.Draw(board)
    font = ImageFont.load_default()

    draw.rectangle([0, 0, cw, 34], fill=(18, 24, 38))
    draw.text((14, 11), meta_line, fill=(0, 240, 255), font=font)

    panels = [
        ("1. SINGLE RGB SENSOR (A1 — 3.85x GAIN REFERENCE)", single_rgb_u8, (255, 0, 110)),
        ("2. 5-SENSOR L-RGB FUSION (3x MONO LUMA + 2x RGB CHROMA)", fused_lrgb_u8, (0, 255, 159)),
        ("3. METRIC 2D LIGHT-FIELD DEPTH MAP (TURBO: NEAR=RED -> FAR=BLUE)", depth_vis_u8, (255, 230, 0)),
        ("4. 3D SURFACE NORMALS (DERIVED FROM 25.8mm HEXAGONAL STEREO)", normals_u8, (0, 240, 255)),
    ]
    for i, (lbl, arr, col) in enumerate(panels):
        c, r = i % 2, i // 2
        x0 = pad + c * (tile_w + pad)
        y0 = 38 + pad + r * (tile_h + hdr_h + pad)
        draw.rectangle([x0 - 2, y0 - 2, x0 + tile_w + 2, y0 + hdr_h + tile_h + 2], outline=col, width=2)
        draw.rectangle([x0, y0, x0 + tile_w, y0 + hdr_h], fill=(20, 26, 42))
        draw.text((x0 + 8, y0 + 9), lbl, fill=col, font=font)
        im = Image.fromarray(arr, mode="RGB").resize((tile_w, tile_h), Image.Resampling.LANCZOS)
        board.paste(im, (x0, y0 + hdr_h))

    board.save(out_path, optimize=True)


# ── End-to-End Pipeline ──────────────────────────────────────────────────────


def run_lri_3d_pipeline(
    input_path: Path,
    out_dir: Path | None = None,
    *,
    device: str = "auto",
    stereo_width: int = 800,
    planes: int = 64,
    min_depth_mm: float = 150.0,
    max_depth_mm: float = 5000.0,
    window: int = 7,
    conf_thresh: float = 0.08,
    ply_units: str = "mm",
) -> dict[str, Any]:
    t_start = time.monotonic()
    backend = _select_device(device)

    # Support passing either a raw .lri file OR an already-unpacked directory
    pose_sidecar: dict[str, Any] | None = None
    if input_path.is_file() and input_path.suffix.lower() == ".lri":
        unpacked_dir = input_path.with_name(input_path.stem + "_unpacked")
        if not (unpacked_dir / "calibration.json").is_file() or not (unpacked_dir / "raw_stack.npz").is_file():
            print(f"[*] Unpacking {input_path.name} first...")
            ul.unpack_lri(input_path, unpacked_dir, write_dngs=False, write_previews=False, save_npz=True)
        pose_path = input_path.with_name(input_path.name + ".pose.json")
        if pose_path.is_file():
            pose_sidecar = json.loads(pose_path.read_text(encoding="utf-8"))
        work_dir = unpacked_dir
        final_out = out_dir or input_path.with_name(input_path.stem + "_3d")
    else:
        work_dir = input_path
        final_out = out_dir or (work_dir / "3d_lab")

    cal_path = work_dir / "calibration.json"
    npz_path = work_dir / "raw_stack.npz"
    if not cal_path.is_file() or not npz_path.is_file():
        raise FileNotFoundError(
            f"Expected calibration.json and raw_stack.npz in {work_dir}. "
            f"Run `pureview-lri-unpack <file.lri> --save-npz` or pass the .lri file directly."
        )

    cal_doc = json.loads(cal_path.read_text(encoding="utf-8"))
    raw_npz = np.load(npz_path)

    # Check for sibling .pose.json referenced by source_lri
    if pose_sidecar is None and cal_doc.get("source_lri"):
        src_p = Path(cal_doc["source_lri"])
        cand = src_p.with_name(src_p.name + ".pose.json")
        if cand.is_file():
            pose_sidecar = json.loads(cand.read_text(encoding="utf-8"))

    ref_cid = cal_doc.get("reference_camera", "A1")
    frames_by_cid: dict[str, dict[str, Any]] = {}
    for fr in cal_doc["frames"]:
        # Prefer frame_index == 0 when multi-frame stacks exist
        cid = fr["camera_id"]
        if cid not in frames_by_cid or fr.get("frame_index", 0) == 0:
            frames_by_cid[cid] = fr

    if ref_cid not in frames_by_cid:
        ref_cid = next(iter(frames_by_cid.keys()))

    print(
        f"[*] pureview-lri-3d | backend={backend} | ref={ref_cid} | sensors={len(frames_by_cid)} "
        f"| planes={planes} [{min_depth_mm:.0f}..{max_depth_mm:.0f} mm]"
    )

    # 1. Load & radiometrically prep all 5 sensors at half-res (2016x1508)
    prepared: dict[str, dict[str, Any]] = {}
    for cid, fr in sorted(frames_by_cid.items()):
        raw = raw_npz[fr["stem"]]
        st = fr.get("stats", {})
        black = float(st.get("black_level", 64))
        white = float(st.get("white_level", 1023))
        cal_entry = cal_doc["calibrations"][cid]
        K_full, R_cam, t_cam = _extract_k_r_t(cal_entry)

        if fr["is_mono"]:
            luma = _downsample_mono_half(raw, black, white)
            srgb = None
        else:
            d65 = next((c for c in cal_entry.get("color", []) if c.get("illuminant") == "D65"), None)
            srgb, luma = _demosaic_rgb_half(raw, fr.get("bayer_pattern", "RGGB"), black, white, d65)

        h_half, w_half = luma.shape
        prepared[cid] = {
            "meta": fr,
            "luma_half": luma,
            "srgb_half": srgb,
            "K_full": K_full,
            "K_half": _scale_K(K_full, w_half / float(fr["width"]), h_half / float(fr["height"])),
            "R": R_cam,
            "t": t_cam,
            "is_mono": bool(fr["is_mono"]),
        }

    ref_p = prepared[ref_cid]
    h_half, w_half = ref_p["luma_half"].shape
    R_ref, t_ref = ref_p["R"], ref_p["t"]

    # 2. Downscale to stereo working resolution for fast plane-sweep stereo
    sw = min(stereo_width, w_half)
    sh = int(round(h_half * (sw / float(w_half))))
    sx_s, sy_s = sw / float(w_half), sh / float(h_half)
    K_ref_s = _scale_K(ref_p["K_half"], sx_s, sy_s)
    ref_luma_s = _resize_f32(ref_p["luma_half"], sh, sw)

    src_imgs_s: list[np.ndarray] = []
    src_geom_s: list[tuple[np.ndarray, np.ndarray, np.ndarray]] = []
    src_ids: list[str] = []
    for cid, p in sorted(prepared.items()):
        if cid == ref_cid:
            continue
        # Relative transform from ref camera to source camera:
        # X_src = R_s * R_ref^T * X_ref + (t_s - R_s * R_ref^T * t_ref)
        R_rel = p["R"] @ R_ref.T
        t_rel = p["t"] - R_rel @ t_ref
        K_s_s = _scale_K(p["K_half"], sx_s, sy_s)
        src_imgs_s.append(_resize_f32(p["luma_half"], sh, sw))
        src_geom_s.append((K_s_s, R_rel, t_rel))
        src_ids.append(cid)

    # Uniform inverse-depth (disparity) sampling from min_depth_mm to max_depth_mm
    inv_depths = np.linspace(1.0 / min_depth_mm, 1.0 / max_depth_mm, planes, dtype=np.float64)
    depths_mm = (1.0 / inv_depths).astype(np.float64)

    t0 = time.monotonic()
    if backend in ("cuda", "torch-cpu"):
        depth_raw_s, conf_s = _plane_sweep_torch(ref_luma_s, src_imgs_s, K_ref_s, src_geom_s, depths_mm, window, backend)
    else:
        depth_raw_s, conf_s = _plane_sweep_numpy(ref_luma_s, src_imgs_s, K_ref_s, src_geom_s, depths_mm, window)
    depth_s = _refine_depth_guided(depth_raw_s, conf_s, ref_luma_s, min_depth_mm, max_depth_mm)
    t_stereo = time.monotonic() - t0
    print(f"  [+] 5-camera plane-sweep + guided edge refinement ({sw}x{sh} x {planes} planes, src={src_ids}) done in {t_stereo:.2f}s")

    # 3. Upsample refined metric depth & confidence to half-res (2016x1508) for 5-sensor L-RGB fusion
    depth_half = _resize_f32(depth_s, h_half, w_half)
    conf_half = _resize_f32(conf_s, h_half, w_half)

    mono_sources = []
    rgb_sources = []
    for cid, p in sorted(prepared.items()):
        if cid == ref_cid:
            continue
        R_rel = p["R"] @ R_ref.T
        t_rel = p["t"] - R_rel @ t_ref
        if p["is_mono"]:
            mono_sources.append((p["luma_half"], p["K_half"], R_rel, t_rel))
        elif p["srgb_half"] is not None:
            rgb_sources.append((p["srgb_half"], p["K_half"], R_rel, t_rel))

    ref_srgb_half = ref_p["srgb_half"]
    if ref_srgb_half is None:
        ref_srgb_half = np.repeat(ref_p["luma_half"][..., None], 3, axis=-1)

    t1 = time.monotonic()
    fused_lrgb, fused_mono = compute_5cam_lrgb_fusion(
        ref_srgb_half,
        ref_p["luma_half"],
        depth_half,
        ref_p["K_half"],
        mono_sources,
        rgb_sources,
        conf_map=conf_half,
    )
    t_fuse = time.monotonic() - t1
    print(f"  [+] 5-sensor L-RGB + 3-mono fusion ({w_half}x{h_half}) done in {t_fuse:.2f}s")

    # Tone-map with shared exposure gain for fair A/B visual comparison
    p99 = float(np.percentile(fused_lrgb, 99.5))
    gain = 0.92 / max(p99, 0.05)
    single_u8 = _srgb_encode(ref_srgb_half * gain)
    fused_u8 = _srgb_encode(fused_lrgb * gain)
    mono3_u8 = _srgb_encode(fused_mono * (0.92 / max(float(np.percentile(fused_mono, 99.5)), 0.05)))

    # 4. 3D Point Cloud + Surface Normals at stereo resolution (clean, fast, high density)
    xyz_s, normals_s = compute_normals_and_xyz(depth_s, K_ref_s)
    fused_s_u8 = np.asarray(Image.fromarray(fused_u8, mode="RGB").resize((sw, sh), Image.Resampling.BILINEAR), dtype=np.uint8)

    # Filter flying depth-edge discontinuities & low-confidence points
    grad_z = np.hypot(np.gradient(depth_s, axis=1), np.gradient(depth_s, axis=0))
    edge_ok = grad_z < (0.08 * depth_s)
    border_ok = np.zeros((sh, sw), dtype=bool)
    b = max(4, window // 2 + 1)
    border_ok[b : sh - b, b : sw - b] = True
    valid_pts = (conf_s >= conf_thresh) & edge_ok & border_ok & (depth_s > min_depth_mm * 1.02) & (depth_s < max_depth_mm * 0.98)

    # Colorized inverse-depth visualization (Turbo: red=near, blue=far)
    inv_vis = 1.0 / np.clip(depth_s, min_depth_mm, max_depth_mm)
    if np.any(valid_pts):
        lo = float(np.percentile(inv_vis[valid_pts], 2))
        hi = float(np.percentile(inv_vis[valid_pts], 98))
    else:
        lo, hi = 1.0 / max_depth_mm, 1.0 / min_depth_mm
    if hi <= lo + 1e-7:
        lo, hi = 1.0 / max_depth_mm, 1.0 / min_depth_mm
    depth_vis_u8 = _turbo_colormap((inv_vis - lo) / (hi - lo))
    normals_u8 = np.clip((normals_s * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)

    # 5. Save all deliverables
    final_out.mkdir(parents=True, exist_ok=True)
    np.save(final_out / "depth_mm.npy", depth_s)
    # 16-bit PNG encoding exact depth in millimeters (0..65535 mm = 0..65.5 m)
    Image.fromarray(np.clip(np.round(depth_s), 0, 65535).astype(np.uint16)).save(final_out / "depth_16bit_mm.png")
    Image.fromarray(depth_vis_u8, mode="RGB").save(final_out / "depth_vis.png", optimize=True)
    Image.fromarray(np.clip(conf_s * 255.0, 0, 255).astype(np.uint8), mode="L").save(final_out / "confidence.png", optimize=True)
    Image.fromarray(normals_u8, mode="RGB").save(final_out / "normals.png", optimize=True)
    Image.fromarray(fused_u8, mode="RGB").save(final_out / "fused_lrgb.png", optimize=True)
    Image.fromarray(mono3_u8, mode="L").save(final_out / "fused_mono3.png", optimize=True)

    ply_path = final_out / "pointcloud.ply"
    n_pts = write_binary_ply(ply_path, xyz_s, normals_s, fused_s_u8, valid_pts, units=ply_units)

    med_depth = float(np.median(depth_s[valid_pts])) if np.any(valid_pts) else float(np.median(depth_s))
    elapsed = time.monotonic() - t_start

    meta_line = (
        f"AOP-09 RTX 3D LAB [{backend.upper()}] :: {work_dir.name} | "
        f"MEDIAN DEPTH={med_depth:.0f}mm | 3D PTS={n_pts:,} | {elapsed:.2f}s"
    )
    render_comparison_board(single_u8, fused_u8, depth_vis_u8, normals_u8, meta_line, final_out / "fusion_compare.png")

    station = {
        "source": str(input_path),
        "backend": backend,
        "reference_camera": ref_cid,
        "source_cameras": src_ids,
        "stereo_resolution": [sw, sh],
        "fusion_resolution": [w_half, h_half],
        "planes": planes,
        "depth_range_mm": [min_depth_mm, max_depth_mm],
        "median_confident_depth_mm": round(med_depth, 1),
        "disparity_focus_mm": ref_p["meta"].get("disparity_focus_mm"),
        "pointcloud_points": n_pts,
        "pointcloud_units": ply_units,
        "elapsed_sec": round(elapsed, 2),
        "pose_sidecar": pose_sidecar,
        "outputs": {
            "pointcloud": "pointcloud.ply",
            "depth_npy": "depth_mm.npy",
            "depth_16bit_mm": "depth_16bit_mm.png",
            "depth_vis": "depth_vis.png",
            "normals": "normals.png",
            "confidence": "confidence.png",
            "fused_lrgb": "fused_lrgb.png",
            "fused_mono3": "fused_mono3.png",
            "fusion_compare": "fusion_compare.png",
        },
    }
    (final_out / "scan_station.json").write_text(json.dumps(station, indent=2), encoding="utf-8")

    print(f"[+] Median confident depth: {med_depth:.1f} mm (ASIC AF disparity_focus_mm={ref_p['meta'].get('disparity_focus_mm')})")
    print(f"[+] Wrote {n_pts:,} colored 3D points -> {ply_path}")
    print(f"[+] Wrote 2x2 studio review board -> {final_out / 'fusion_compare.png'}")
    print(f"[+] Total elapsed: {elapsed:.2f}s ({backend})")
    return station


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Nokia 9 PureView 5-Camera RTX CUDA / CPU 3D Scanner (Metric Depth, Binary PLY Point Cloud, and L-RGB Fusion)"
    )
    parser.add_argument("input_path", type=Path, help="Path to a .lri file OR its _unpacked directory")
    parser.add_argument("-o", "--out", type=Path, default=None, help="Output directory")
    parser.add_argument("--device", default="auto", choices=["auto", "cuda", "torch-cpu", "cpu"], help="Compute backend (default: auto -> CUDA if available)")
    parser.add_argument("--stereo-width", type=int, default=800, help="Stereo plane-sweep working width in px (default: 800; try 1200-1600 on RTX GPU)")
    parser.add_argument("--planes", type=int, default=64, help="Number of inverse-depth planes (default: 64; try 96-128 on RTX GPU)")
    parser.add_argument("--min-depth-mm", type=float, default=150.0, help="Near depth plane in mm (default: 150)")
    parser.add_argument("--max-depth-mm", type=float, default=5000.0, help="Far depth plane in mm (default: 5000)")
    parser.add_argument("--window", type=int, default=7, help="ZNCC patch window size (odd int, default: 7)")
    parser.add_argument("--conf-thresh", type=float, default=0.08, help="Min confidence [0..1] for 3D point cloud export (default: 0.08)")
    parser.add_argument("--units", default="mm", choices=["mm", "m"], help="Coordinate units for pointcloud.ply (default: mm)")
    args = parser.parse_args()

    if not args.input_path.exists():
        print(f"[ERROR] Input not found: {args.input_path}", file=sys.stderr)
        return 2

    run_lri_3d_pipeline(
        args.input_path,
        args.out,
        device=args.device,
        stereo_width=args.stereo_width,
        planes=args.planes,
        min_depth_mm=args.min_depth_mm,
        max_depth_mm=args.max_depth_mm,
        window=args.window if args.window % 2 == 1 else args.window + 1,
        conf_thresh=args.conf_thresh,
        ply_units=args.units,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
