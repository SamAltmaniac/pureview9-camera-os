# Pre-Rust Port Checkpoint & Parity Specification (`main` @ `e794685+`)

> **Date:** 2026-12-26  
> **Branching Point:** `main` → new port branch `feat/rust-wgpu-lab`  
> **Goal:** Replace the Python + unfree PyTorch CUDA (`~2.5 GiB`) + unfree Gyroflow (`~3.2 GiB` local compile) host processing stack with a single **100% free, native Rust + `wgpu` (Vulkan Compute)** binary (`pureview-lab`) targeting the **NVIDIA RTX 2000 Ada** (with automatic multi-core `rayon` CPU fallback) at **full feature parity** with this checkpoint.

---

## 1. Visual & Quantitative Evaluation of Pre-Port Baseline

Verified on real captured Nokia 9 PureView 5-camera `.lri` (`PV9_5CAM_20261227_013125_206_7592875600243.lri`, 72.60 MB, 7 `LELR` blocks):

| Metric | Raw ZNCC Pass (v1) | Guided + Affine L-RGB Pass (v2 — Checkpoint) |
|---|---|---|
| **Median Confident Depth** | `244.0 mm` (ASIC AF `270.0 mm`) | **`240.8 mm`** (ASIC AF `270.0 mm`) |
| **Exported 3D Points (`pointcloud.ply`)** | `16,812` pts | **`18,615` pts** |
| **Runtime (CPU NumPy/SciPy)** | `12.19 s` (`5.91s` stereo + `1.10s` fusion) | **`11.61 s`** (`5.90s` stereo + `1.31s` fusion) |
| **Textureless Depth Quality** | Salt-and-pepper confetti on black screen | **Clean, smooth 3D gradient** (`~220 mm` keyboard → `~260 mm` screen → `~500 mm` flash virtual reflection) |
| **3D Surface Normals** | Noisy in flat areas | **Sharp keyboard-to-screen hinge crease** + smooth flat screen plane |
| **5-Sensor L-RGB Shadow Quality** | Faint grey/purple shadow veil | **Deep jet-black screen, crisp terminal text, visibly cleaner shadows than single RGB `A1`** |

---

## 2. Rust + `wgpu` Port Parity Contract (`tools/pureview-lab/`)

The Rust port is NOT considered complete until every single capability below is implemented, unit-tested, and Nix-packaged:

| # | Subcommand / CLI Wrapper | Reference | Required Parity Deliverables | Status |
|---|---|---|---|---|
| 0a | `pureview-lab tui` (`pureview-tui`) | `tools/tui/` (Go Bubble Tea) | Native Rust **`ratatui` + `crossterm`** cyberpunk sci-fi telemetry deck, all 18 hotkeys, 7 unified recording presets, shared 24-byte `PV9S` slow-chunk reader (`src/pv9s.rs`), pure-std LAN Watch/iPhone reverse proxy (`/watch/toggle-rec` intercept), NVDEC `mpv` / `v4l2` / keyframe-aligned `.mkv`+`.gcsv` / `.dng`/`.lri`+`.pose.json` sinks, responsive XMonad layouts. | ✅ Complete |
| 0b | `pureview-lab stream-rx` (`pureview-stream-rx`) | `tools/companion/pureview_stream_rx.py` | Headless PV9S USB-C / 5 GHz Wi-Fi studio receiver sharing `src/pv9s.rs`: all 7 presets & 4 profiles, auto-reconnect, busy-port ADB forward, NVDEC `mpv` / `v4l2` / `.mkv`+`.gcsv` / atomic `.dng` & `.lri` + `.pose.json`, LAN Watch/iPhone bridge, clean `SIGINT`/`SIGTERM` shutdown. | ✅ Complete |
| 0c | `pureview-lab dng-receiver` (`pureview-dng-receiver`) | `tools/companion/pc_dng_receiver.py` | Multi-threaded pure-Rust HTTP/WebDAV Wi-Fi DNG/JPEG receiver (`PUT /upload/<name>`, `POST /upload` + `X-Filename`), Bearer / `X-Appliance-Token` auth, filename sanitizer, auto-dedup `_1/_2`, built-in FIPS 180-4 SHA-256 streaming digest, NixOS systemd service compatible. | ✅ Complete |
| 1 | `pureview-lab inspect` (`pureview-lri-inspect`) | `tools/lri/inspect_lri.py` | Parse all `LELR` blocks (`LightHeader`, `ViewPreferences`, `GPSData`), raw/proto byte sizes, protobuf wire field histogram, `--json`, `--dump-headers`. | ✅ Complete |
| 2 | `pureview-lab unpack` (`pureview-lri-unpack`) | `tools/lri/unpack_lri.py` | Full `LightHeader` protobuf decoder (frames, `HwInfo`, `GeometricCalibration` scanning all `focus_bundles`, `ColorCalibration` 6-illuminant matrices + `rg_ratio`/`bg_ratio`, `tof_range`, `disparity_focus_mm`); `rayon` parallel little-endian 4 px / 5 byte `RAW_PACKED_10BPP` unpack; 5× 16-bit **Adobe DNG 1.4** (3× LinearRaw Mono + 2× RGGB Bayer CFA with D65 `ColorMatrix1`/`ForwardMatrix1`/`AsShotNeutral`); half-res previews; 3×2 `contact_sheet.png` with 2D baseline plot; `calibration.json`; NumPy-compatible `--save-npz` (`uint16` `.npy` inside ZIP). | ✅ Complete |
| 3 | `pureview-lab 3d` (`pureview-lri-3d`) | `tools/lri/lri_3d_lab.py` | Accepts `.lri` OR `_unpacked` dir; **`wgpu` Vulkan/WGSL fused GPU compute** (`plane_sweep.wgsl` validated by `naga`, runs natively on RTX 2000 Ada via `/run/opengl-driver/lib`) + automatic **`rayon` multi-core CPU fallback**; 5-cam 2D plane-sweep ZNCC stereo with best-`(N-1)`-of-`N` occlusion + sub-plane parabolic inverse-depth refinement; `O(N)` multi-scale confidence-weighted hole filling + He et al. Guided Filter; affine `[p15..p90]` black-level-exact 5-sensor L-RGB + 3-mono fusion with shadow chroma roll-off; 3D normals; binary little-endian `pointcloud.ply` (`mm` or `m`); `depth_mm.npy`, `depth_16bit_mm.png`, `depth_vis.png`, `normals.png`, `confidence.png`, `fused_lrgb.png`, `fused_mono3.png`, `fusion_compare.png`, `scan_station.json` (merging `.pose.json`). | ✅ Complete |
| 4 | `pureview-lab stabilize` (`pureview-stabilize`) | `tools/video/stabilize_video.py` | Factory Nokia 9 Gyroflow v1.0 lens profile generator (`--export-lens-profile`, `--calibration`, 4:3→16:9 crop scaling); **built-in `--engine gyro` single-pass RTX Vulkan / `rayon` CPU 200 Hz `.gcsv` offline stabilizer** (NVDEC decode → zero-phase-lag bidirectional SLERP quaternion filter + `--horizon-lock` → GPU homography warp → `hevc_nvenc` encode, eliminating unfree `mdk-sdk`/Gyroflow compile AND 2.1 fps CPU `vidstab`!); plus `--engine gyroflow` and `--engine vidstab` compatibility & auto-skip `*_stab.*`. | ✅ Complete |
| 5 | `pureview-lab live-stab` (`pureview-live-stab`) | `tools/video/live_gyro_stab.py` | Multi-client `PV9S` TCP `:9095` client (`--adb`, `--host`, `--port`, `--codec`, `--width`, `--height`, `--fps`, `--buffer-frames`, `--smoothness`, `--zoom`, `--horizon-lock`, `--v4l2`, `--preview`, `--record`) with `wgpu` Vulkan GPU + `rayon` CPU homography warp. | ✅ Complete |
| 6 | **NixOS Packaging (`nix/packages.nix` & `flake.nix`)** | Existing Python wrappers | 100% free `pkgs.rustPlatform.buildRustPackage` with pinned `Cargo.lock`, Vulkan `/run/opengl-driver/lib` + `vulkan-loader` wrapper, drop-in CLI binaries (`pureview-lab`, `pureview-lri-inspect`, `pureview-lri-unpack`, `pureview-lri-3d`, `pureview-stabilize`, `pureview-live-stab`). | ✅ Complete |

---

## 3. Master Remaining TODO Actions (Post-Rust Parity)

### Phase A — RTX GPU Lab Expansion (Build directly in Rust + `wgpu` once at parity)
- [ ] **Multi-Station 3D Scanner Merger (`pureview-lab merge-scans`):** Fuse multiple `.lri` stations using `scan_station.json` 9-DOF quaternions + barometer `ΔALT` + ICP → watertight mesh / COLMAP / 3DGS export.
- [ ] **3-Sensor Monochrome Super-Resolution (24–36 MP Native B&W)** + 16-bit linear DNG/EXR L-RGB master export.
- [ ] **Synthetic Large-Format Bokeh & Post-Capture Refocus** (`depth_mm.npy` + 5-view disocclusion).
- [ ] **Single-Shot HDR / Astro Stacking & Clip-On Filter Modes** (Stokes `0°/45°/90°` polarization + narrowband multispectral via `magAccessorySlot`).

### Phase C — Untethered Field Capture (USB-C PD Dock + NVMe SSD)
- [ ] Hardware check on phone: verify USB-C PD + M.2 2230 NVMe simultaneous OTG SuperSpeed + charging + `exFAT`/`FAT32` on Android 10.
- [ ] Android `NvmeStorageManager.kt` + on-device untethered 4K30 HEVC / 200 Hz `.gcsv` / `.lri` recorder (3.8 GB safe splitting + thermal/space watchdog).
- [ ] NixOS `pureview-ingest` batch processor (auto-stabilize + 5-cam 3D/L-RGB via `pureview-lab`).
- [ ] Optional BLE GATT field remote.

### Phase D — 3D-Printed Cooled Cinema Rig (`hardware/rig-openscad/`)
- [ ] Measure chosen NVMe dock, power bank, and heatsink; parameterize `pureview9_cage.scad`; export `.stl`s; print in PETG/PETG-CF/ASA; assemble cooling stack + Hall-effect magnetic shutter lever & filter ring.

### Phase B (Optional) — Stage-2 Root & Light ASIC Multi-Sensor Video (`rom/stage2-aosp-privapp/`)
- [ ] Mandatory `/persist` + `/dev/mtd0` backup → bootloader unlock (`UU4`) + Magisk `priv-app` + `acc` 60–70% battery cap.
- [ ] Test `/vendor/bin/lcc` for native filterless 4K30 monochrome video (IDI MUX) & 1080p/720p synchronized 5-cam `.lri` bursts.
- [ ] Optional Ghidra Cortex-R4 patch of `usecase_preview.cpp` in `asic_fw_fl5.bin` for continuous dual-CSIPHY multi-sensor video.
