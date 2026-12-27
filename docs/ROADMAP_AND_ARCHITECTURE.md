# PureView 9 Camera OS (`AOP_sprout` / `beholder`) — Master Roadmap & Hardware/Software Plan

> **Vision:** Transform an end-of-life **Nokia 9 PureView** (5× 12MP ZEISS Sony IMX386 — 3× true monochrome + 2× RGB + Light Lux Capacitor ASIC + Snapdragon 845) into a modular **computational cinema & light-field camera** that operates in **two seamless modes**:
> 1. **Tethered Studio Sensor-Head** — USB-C 3.1 / 5 GHz Wi-Fi streaming straight into a **NixOS + NVIDIA RTX 2000** workstation (Rust Ratatui sci-fi telemetry deck, NVDEC monitor, v4l2loopback webcam, zero-phone-storage RAW/LRI/MKV capture, Apple Watch & iPhone remote).
> 2. **Untethered Field Cinema Rig** — A **3D-printed modular camera cage** with passive/active rear cooling, USB-C PD power-bank/NP-F battery grip, cold-shoe lighting, and a **direct USB-C NVMe SSD** for high-bitrate `.mkv` + `.lri` + multi-sensor raw video capture processed later on the RTX 2000.

---

## 1. Current Baseline (Already Built & Verified on Hardware)

- **Reconnaissance (`tools/recon/`):** Verified on `AOP_sprout` build `00WW_5_25Y` (Android 10, slot `_a`).
  - Confirmed 2 logical Camera2 endpoints (`0` = 5-cam rear array behind Light ASIC, `1` = front).
  - Discovered real runtime keys: `CaptureRequest.Key(co.light.stacked_capture_state)`, `CaptureResult.Key(co.light.stacked_capture_total_size)`, `com.qti.chi.multicamerasensorconfig.sensorsyncmodeconfig` (`byte[8]`), `org.codeaurora.qcamera3.sensor_meta_data.EEPROMInformation` (`13 KB`).
  - Confirmed 5-camera capture flow: `com.hmdglobal.camera2` (`/system/app`) writes transient 80–120 MB `.lri` containers to `/sdcard/DCIM/Camera/IMG_*.lri`, submits to `co.light.lightprocessingservice` & `com.hmdglobal.camera2.lmediaprocessing`, and deletes the `.lri` ~9.3s later (`Delete LRI true`).
- **Stage-1 Locked-Bootloader Appliance (`tools/appliance/`):** Non-destructive user-0 debloat (~45 GMS/telephony/Evenwell packages stripped while strictly protecting `com.hmdglobal.camera2*`, `co.light.*`, PureDisplay), Wi-Fi/BT radio lockdown, and `au.pureview.appliance` set as default `HOME` launcher.
- **Tethered Streaming & Control (`app/` + `tools/pureview-lab/` + `tools/companion/`):**
  - `PV9S` v1 binary protocol (`:9095`) with two-tier lossless priority queue (`RAW_DNG`, `LIGHT_LRI`, `GYRO_BATCH`, `META_JSON` never dropped) + adaptive congestion bitrate control for Wi-Fi.
  - Wired profiles (`usb-studio` 4K30 100 Mbps HEVC, `usb-1080p60` 80 Mbps) & wireless profiles (`wifi-5g` 28 Mbps adaptive, `wifi-safe` 10 Mbps adaptive).
  - Live verified on Nokia 9 → NixOS RTX 2000: 4K30 99 Mbps HEVC (`1% CPU`, `25°C` host), zero-reencode `.mkv` + Gyroflow `.gcsv`, 23.2 MB RAM-offloaded RAW16 `.dng`, pure-black OLED blackout.
  - Native Rust Ratatui + Crossterm sci-fi telemetry deck (`pureview-tui` / `pureview-lab tui`), responsive for XMonad tiling splits, with decoupled keyframe-aligned recording (`R`, `--auto-record`), Web UI launcher (`W`), and `5-CAM` launcher (`L`).
  - Apple Watch Shortcuts (`/watch/toggle-rec`, `/watch/shutter`, `/watch/status`, `/watch/blackout`) and mobile iPhone remote (`/remote`) bridged over LAN (`--remote-port 8088`).
  - Zero-RAM `.lri` live interceptor (`HybridLightPipeline.kt` → `TYPE_LIGHT_LRI = 6`), `pureview-lri-inspect`, and `pureview-lri-unpack` (verified on real 72.60 MB Nokia 9 `.lri`: 5× 16-bit Adobe DNG 1.4, `contact_sheet.png` with real 25.80 mm 2D lens baseline plot, `calibration.json`, `raw_stack.npz`).
  - Full 9-sensor 3D-scanner hub (`RigSensorHub.kt`: 9-DOF IMU, hardware `stationary_detect` tripod lock, `bosch_bmp285` barometer `ΔALT`, `cm36686` Lux + wave-to-shoot, `bosch_bmm150` 3D Hall-effect magnetic trigger & 6-slot clip-on filter ID, automatic `.pose.json` sidecars).
  - **`pureview-lab` (Unified 8-Tool 100% Free Native Rust + `wgpu` Vulkan Compute + `ratatui` + `rayon` Binary):** Consolidates `tui`, `stream-rx`, `dng-receiver`, `inspect`, `unpack`, `3d`, `stabilize`, and `live-stab` with zero unfree dependencies (eliminating `torch-bin`, `mdk-sdk`/Gyroflow, Go, and Python runtime bloat).
  - **`pureview-lri-3d` (Verified on RTX 2000 Ada Vulkan):** 5-camera 2D plane-sweep multi-view stereo (`1200×898 × 96` planes in **`0.47s`**) + guided edge refinement + 5-sensor L-RGB & 3-mono fusion (`2016×1508` in **`0.18s`**) → **`1.64s` total end-to-end** producing `37,515` colored metric 3D points (`236.1 mm` median depth vs `270.0 mm` AF), `depth_mm.npy`, `depth_16bit_mm.png`, `normals.png`, and `scan_station.json`.
  - **3-Tier Video Stabilization Suite & 8 Unified Recording Profiles (`--preset`):** On-phone Camera2 EIS (`CONTROL_VIDEO_STABILIZATION_MODE`, `V` key / Web / iPhone), post-shoot `pureview-stabilize` (**verified on RTX 2000 Ada Vulkan + `hevc_nvenc` at `21.4 fps` / `38.56s`** for 824 frames of 4K30 100 Mbps HEVC with 5,540 200 Hz `.gcsv` IMU samples + `--horizon-lock`), real-time `pureview-live-stab` (live 200 Hz gyro SLERP Vulkan homography warp → `/dev/video10` / `mpv` / `.mkv`), and 8 atomic multi-axis presets (`cinema-4k-gyro`, `webcam-1080p60-eis`, `handheld-wifi-eis`, `scanner-5cam-3d`, `monochrome-raw-studio`, `lowlight-longrange`, `security-night-close`, `lowlight-close-stealth`).
- **Declarative NixOS Integration (`flake.nix`, `nix/`):** Overlay, `hardware.pureview9` udev + `v4l2loopback` module, `services.pureview9-dng-receiver` daemon, host Nix shell, and Android SDK build devShell (100% free software).

---

## 2. Phase A — 5-Sensor `.lri` Still Pipeline & RTX 2000 GPU Lab

Every captured `.lri` (`LELR` protobuf container) holds **all 5 simultaneous 10-bit raw IMX386 frames** (3× filterless monochrome + 2× RGB) plus **per-lens 3D intrinsic/extrinsic optical calibration**.

### Built & Verified on Hardware (`tools/pureview-lab/`)
1. **`pureview-lri-unpack` (`pureview-lab unpack`):**
   - Native Rust + Rayon decoder for `LightHeader` protobuf (`camera_module`, `raw_image`, `geometric_calibration`, `color_calibration`).
   - Unpacks Light's little-endian 4 px / 5 byte `RAW_PACKED_10BPP` into 5× 16-bit Adobe DNG 1.4 frames (3× LinearRaw Mono + 2× RGGB Bayer CFA with D65 `ColorMatrix1`/`ForwardMatrix1`/`AsShotNeutral`), previews, `contact_sheet.png`, `calibration.json`, and `raw_stack.npz`.
2. **`pureview-lri-3d` (`pureview-lab 3d`):**
   - **100% Free Native Rust + `wgpu` (Vulkan Compute) 5-Camera Plane-Sweep Stereo** on RTX 2000 Ada (`0.47s` for `1200×898 × 96` planes, automatic Rayon CPU fallback): computes metric depth (`depth_mm.npy`, `depth_16bit_mm.png`, Turbo `depth_vis.png`), scale-aware texture-gated confidence propagation + two-pass guided edge refinement, stereo confidence, 3D surface normals, and binary little-endian colored **`pointcloud.ply`** ready for Blender / CloudCompare / MeshLab.
   - **Depth-Warped 5-Sensor L-RGB & 3-Mono Fusion (`0.18s` on RTX Vulkan):** Warps the 3 filterless monochrome sensors (~2.4× higher photon efficiency) and secondary RGB sensor into `A1` via per-pixel 3D depth to produce `fused_lrgb.png`, `fused_mono3.png`, and `fusion_compare.png`, merging `RigSensorHub` `.pose.json` into `scan_station.json`.
3. **`pureview-scan-merge` (`pureview-lab scan-merge`):**
   - **Native Rust Multi-Station 3D Scanner Merger:** Combines 2+ `.lri` captures or `*_3d/` station folders into a unified metric **`merged_cloud.ply`**, Nerfstudio / **3D Gaussian Splatting (3DGS)** **`transforms.json`**, and **`merge_report.json`**. Seeds initial 6-DOF poses from `RigSensorHub` 9-DOF IMU quaternions + `bosch_bmp285` barometer `ΔALT` (or `--turntable-step-deg` for tripod turntable scanning), refines alignment via multi-scale trimmed Point-to-Plane + Point-to-Point Gauss-Newton ICP (`rayon`), and performs metric voxel-grid fusion + Statistical Outlier Removal (SOR).
4. **`pureview-lri-superres` (`pureview-lab superres`):**
   - **3-Sensor Simultaneous Monochrome Drizzle Super-Resolution (27.4–48.6 MP Native B&W):** Depth-projects all 3 full-resolution `4032×3016` filterless monochrome sensors (`A2`, `A3`, `A4`) onto a `--scale 1.5` or `2.0` sub-pixel Gaussian Drizzle grid (zero motion blur on moving subjects since all shutters fire in the same millisecond) and exports **16-bit LinearRaw Adobe DNG 1.4** (`superres_mono.dng`), **16-bit Linear RGB TIFF** (`lrgb_master_16bit.tif`), and **32-bit float linear PFM** (`lrgb_master_linear.pfm`).
5. **`pureview-lri-hdr` (`pureview-lab hdr`):**
   - **Zero-Ghosting Single-Shot 5-Cam HDR & Multi-Shot L-RGB Astrophotography Stacker:** Single `.lri` mode reconstructs calibrated linear radiance across staggered sensor exposures/gains (Debevec hat weights + highlight recovery → 32-bit Radiance `.hdr` + ACES Filmic `hdr_tonemapped.png` + 16-bit TIFF); multi-`.lri` mode aligns and sigma-clips (`--sigma 2.5`) all `N × 5` raw frames for pocket L-RGB astrophotography.
6. **`pureview-lri-bokeh` (`pureview-lab bokeh`):**
   - **Physically Accurate ~25 mm Virtual-Aperture Bokeh, Post-Capture Refocus & 3D Normal Relighting:** Computes thin-lens Circle of Confusion from `depth_mm.npy`, renders foreground-protected Vogel-disc bokeh with specular highlight bloom, supports `--focus-sweep N` rack-focus sequences, and applies Lambertian + Blinn-Phong 3D surface-normal relighting (`--relight-dir`, `--relight-strength`, `--relight-color`).
7. **`pureview-lri-filters` (`pureview-lab filters`):**
   - **Physical Clip-On Optical Filter Lab (`magAccessorySlot` auto-ID):**
     - `--mode polarize` (`0°`/`45°`/`90°` linear polarizers over `A2`/`A3`/`A4`): exact Stokes vector `(S0, S1, S2)`, DoLP, AoLP HSV map, specular-free glare-removed diffuse image, and specular-only layer.
     - `--mode multispectral` (narrowband / NIR+R+G filters over `A2`/`A3`/`A4`): zero-Bayer false-color CIR composite and NDVI vegetation health map.

> **Phase A Status: 100% Complete** — All 7 computational photography & 3D scanning modules are built, unit-tested, and compiled into the single 100% free native Rust + `wgpu` binary (`pureview-lab`). Ready for **Phase B (Stage-2 root & Light ASIC video)** whenever desired.

---

## 3. Phase B — Multi-Sensor "Video `.lri`" & Rooted ASIC Exploration (Stage 2)

### 3.1 Verified Light ASIC Hardware & Firmware Findings (Binary Analysis Complete)
Direct inspection of the Nokia 9 PureView (`AOP_sprout` / `Beholder`) Linux kernel device tree (`arch/arm64/boot/dts/fih/AOP/sdm845-light-camera.dtsi`, `asic-flash_aop-evb.dtsi`), `fl5_i2c.json`, the Light ASIC firmware (`vendor/etc/asic_fw_fl5.bin`), Qualcomm CamX CHI override (`vendor/lib64/hw/com.qti.chi.override.so`), `com.qti.sensormodule.lightimx386.bin`, and `/vendor/bin/lcc` establishes the exact ground truth:

```text
[5× Sony IMX386 (A1–A5) + 5× LC898214 VCM + ToF(0x29) + Flash(0x63) + Gyro(0x68) + INA231(0x40)]
        │ (5× MIPI CSI-2 RX + internal I2C + SyncIO)
        ▼
[Light Lux Capacitor ASIC — ARM Cortex-R4 FreeRTOS ("AsicFwS2" / "libra")]
   • Onboard LPDDR frame buffer, MIPI2AXI, AXI2MIPI, IDI MUX, SyncIO
   • Control: I2C i2c-5 @ 0x10 (1 MHz) + IRQ (tlmm 128) + UART (qupv3_se12)
   • Firmware storage: External JEDEC SPI NOR flash (m25p80 / /dev/mtd0, offset 0x70000)
     – 478 KB unencrypted plaintext ARM Cortex-R4 binary (0x00001234 header + SHA-256 hash;
       no RSA/ECDSA signature block in header; flashed via update_asic_fw.sh + mtd_debug)
        │
        ├──► CSIPHY1 (csiphy-sd-index = <1>)  ──┐
        └──► CSIPHY0 (csiphy1-sd-index = <0>) ──┼──► [Snapdragon 845 Spectra 280 Dual RDI / ISP] ──► [USB 3.1 (5 Gbps)]
                                                │     (CamX UsecaseLightRaw: LightRawLri0 + LightRawLri1)
```

#### Answer: Does the Light ASIC firmware already support live multi-sensor video?
1. **Live continuous preview/video (`AsicFwS2/src/usecase_preview.cpp`) — NO (explicitly blocked in stock firmware):**
   - `asic_fw_fl5.bin` contains **only two** capture usecases: `usecase_preview.cpp` and `usecase_hires.cpp`.
   - `usecase_preview.cpp` has a hardcoded guard: **`"Number of preview cameras > 1 not supported"`**.
   - In preview/video mode, the ASIC routes **one** sensor through its internal **IDI MUX** (`Will use IDI MUX for preview camera channel %d to MIPI RX channel %d`) straight to Snapdragon 845, and disables stereo disparity AF (`Not using disparity target_hc of %d for video`).
2. **Synchronized multi-sensor RAW bursts ("burst-video" `.lri`) (`AsicFwS2/src/usecase_hires.cpp`) — YES (built into stock firmware & CamX CHI):**
   - `usecase_hires.cpp` triggers 2–5 sensors in lockstep via `SyncIO` into onboard LPDDR, generates `ltpb.LightHeader` on-ASIC, and drains RAW10 + header over **both CSI-2 PHYs (`LightRawLri0` + `LightRawLri1`)** using MIPI Virtual Channels (`Tx virtual channel %u`).
   - Supports multi-frame synchronized bursts via `co.light.burst_count`, `co.light.burst_fps`, `co.light.burst_capture_offset`, and `co.light.stacked_capture_num_transfers` (`Setting burst frame time to %f`, `Allocating burst memory`), bounded per burst by the ASIC's LPDDR heap (`Invalid burst request, not enough capture memory`).
   - `com.qti.sensormodule.lightimx386.bin` already defines sensor modes for `4032×3016`, `4032×2268`, **`1920×1080`**, and **`1280×720`** — if `usecase_hires` accepts 1080p/720p binned frames, LPDDR holds 4×–9× more frames per burst and dual-CSI drains fast enough for short synchronized multi-sensor RAW clips.
   - Factory CLI **`/vendor/bin/lcc`** is already on-device (supports Camera3 HAL workflows `-f`, `-S`, `-R`, `-F`, `-e`, `-g`, raw I2C passthrough `-p`, and direct `/sdcard/DCIM/Camera/RDI_*.lri` output via `persist.vendor.camera.enableLightRawCaptureWithLcc=TRUE`).
   - `disparityfocus.cpp` also already demonstrates capturing a **second aux sensor synchronized to live preview** via `SyncIO` + `MIPI2AXI` without stopping the live preview stream.
3. **True continuous multi-sensor video (Custom/Patched ASIC Firmware) — Physically feasible on the silicon:**
   - The `> 1 preview camera` limit is purely a firmware check: `hal_axi2mipi.cpp` already implements continuous-frame TX (`hal_axi2mipi_set_frame_mode(..., axi2mipi_cont_frame_t)`) across **two independent 4-lane CSI-2 PHYs** with MIPI Virtual Channels.
   - Because the SPI NOR flash is switchable to the Snapdragon via `/sys/devices/platform/soc/soc:spi_switch/control/mode` (`qcom` ↔ `asic`) and flashed with `mtd_debug`, a bad ASIC firmware experiment is recoverable from the Snapdragon side.

### 3.2 Target Multi-Sensor Video Modes & Bandwidth Budget
Full 12 MP × 5 × 10-bit @ 30fps (~2.25 GB/s) exceeds MIPI/USB bandwidth, **but 2×2 binned (`2016×1508`) or 1080p multi-sensor modes fit cleanly within dual-CSIPHY + USB 3.1 (300–400 MB/s) + Venus 4K HEVC**:

| Multi-Sensor Video Mode | Sensors | Per-Sensor Res | Raw 10-bit @ 24fps | Tiled 4K HEVC? | Path |
|---|---|---|---|---|---|
| **5-Cam Burst-Video `.lri`** | 5 (3M + 2C) | 12 MP or binned 1080p/720p | Burst-rate (LPDDR-bound) | Offline RTX 2000 | Stock ASIC FW (`usecase_hires` + `lcc` / CHI) |
| **Live Preview + Synced Aux** | 1 RGB + 1 Mono | 4K/1080p + aux | ~120–150 MB/s | Yes | Stock ASIC FW (`disparityfocus` pattern) |
| **Stereoscopic 3D / L-RGB Cinema** | 2× RGB or 1M + 1C | 1080p / 2K | ~120 MB/s | Yes (`3840×1080` SBS) | Patched ASIC FW (`CSIPHY0` + `CSIPHY1`) |
| **Zero-Ghosting Dual-EV HDR Video** | 2× Mono (`0` / `-3 EV`) | 1080p30 | ~150 MB/s | Yes (2×1 tile) | Patched ASIC FW (`CSIPHY0` + `CSIPHY1`) |
| **5-Cam Continuous Light-Field Video** | 5 (3M + 2C) | 1080p / 720p binned | ~180–240 MB/s | Yes (3×2 mosaic) | Patched ASIC FW (dual-CSIPHY VC-mux) |
| **Native Monochrome 4K Cinema** | 1× Mono IMX386 | 4K30 (`3840×2160`) | ~310 MB/s | Yes (100 Mbps HEVC) | Single-sensor IDI MUX select (`A3`/`A4`/`A5`) |

### 3.3 Investigation & Root Unlock Path (`rom/stage2-aosp-privapp/`)
1. **Zero-Root Pre-Check (Before Unlocking):**
   - Test whether `cameraserver` permits non-privileged apps to set `co.light.stacked_capture_state`, `co.light.burst_count`, `co.light.burst_fps`, and check permissions on `/vendor/bin/lcc` and `/sys/class/i2c-adapter/i2c-5/5-0010/`.
   - Capture real `.lri` files via our live interceptor (`pureview-tui` → `L`) and inspect with `pureview-lri-inspect`.
2. **Stage-2 Unlock & Root (Only When Ready — Preserves Stock `/vendor` & `/persist`):**
   - **Mandatory first step:** Back up `/persist` (unique per-unit 5-lens factory optical calibration — irreplaceable!) AND dump `/dev/mtd0` (stock Light ASIC SPI NOR flash + factory ASIC calibration partitions `0x110000`–`0x150000`).
   - Unlock bootloader via `HCTSW Care UU4`, patch stock boot image with Magisk (`rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md`).
   - Install `au.pureview.appliance` as a `/system/priv-app` Magisk module with `privapp-permissions-pureview.xml`.
   - Test `/vendor/bin/lcc` directly: (a) select a single monochrome sensor (`A1`–`A5`) for true filterless 4K30 mono video, (b) benchmark `usecase_hires` multi-frame bursts at `1920×1080` and `1280×720`, and (c) dump raw `UsecaseLightRaw` dual-RDI streams.
   - Add battery charge-limit daemon (`acc`) to hold battery at 60–70% during multi-hour power-connected shoots.
   - Optional deep R&D: disassemble `usecase_preview.cpp` in `asic_fw_fl5.bin` (Ghidra ARM Cortex-R4) to enable dual-CSIPHY simultaneous 2-sensor or VC-muxed 5-sensor live streaming.

---

## 4. Phase C — Untethered USB-C Dock + NVMe SSD + Power Capture

**Yes—completely feasible.** The Nokia 9 PureView's Snapdragon 845 has a **USB 3.1 Gen 1 (5 Gbps)** Type-C controller (`~300–400 MB/s` real-world sequential throughput), which is fast enough to write:
- **4K30 100 Mbps HEVC + 200 Hz Gyroflow `.gcsv`** = `12.5 MB/s` (<4% of USB 3.1 bandwidth — hours of recording on a 1 TB NVMe).
- **Rapid 5-camera `.lri` bursts / timelapses** (`~90 MB` each) = `~0.3s` write per shot straight to NVMe.
- **Future Stage-2 multi-sensor raw video** (`120–240 MB/s`) = fits comfortably inside USB 3.1 Gen 1 → M.2 NVMe.

### 4.1 Hardware Architecture (Power + NVMe Simultaneously)
```text
 [PD Power Bank or NP-F Battery] ──(USB-C PD In)──┐
                                                  ▼
 [Nokia 9 PureView] ◄══(90° 10Gbps USB-C)══► [Compact USB-C PD + M.2 2230 NVMe Dock]
                                                  │
                              ┌───────────────────┼────────────────────┐
                              ▼                   ▼                    ▼
                     [1–2 TB M.2 2230 NVMe]   [5V Quiet Fan]    [Optional BT/USB Trigger]
```
- **Recommended Dock/SSD Form Factor:** A tiny **M.2 2230 NVMe enclosure with built-in USB-C PD passthrough** (the same ultra-compact class built for iPhone 15/16 Pro external ProRes recording — e.g. Sharge Disk Plus / Hagibis MC100 / Dockcase Pocket 2230 + PD, or a slim 10Gbps PD hub + M.2 2230 stick).
- **Power:** 10,000 mAh USB-C PD power bank (5V/3A = 15W easily powers the phone at ~3–4W + NVMe SSD at ~2–3W + 5V cooling fan at ~0.5W = **~7W total**, giving **~4–5 hours** of untethered recording). Alternatively, a **Sony NP-F550/F750 battery plate with USB-C PD output** doubles as an ergonomic counterweight.
- **Critical Hardware Compatibility Check (Before Printing Rig):**
  1. Verify that your specific USB-C PD hub negotiates **USB Host (OTG) + Simultaneous Charging (PR_SWAP)** on the Nokia 9 PureView's Android 10 kernel.
  2. Verify filesystem mount (`exFAT` vs `FAT32`): if Android 10 mounts `exFAT`, arbitrary file sizes work; if `FAT32`, our app will auto-split `.mkv` clips cleanly at **3.8 GB** boundaries on IDR keyframes so no recording ever fails.
  3. Measure sustained sequential write speed over USB-C to confirm USB 3.1 Gen 1 (SuperSpeed, ~300 MB/s) rather than USB 2.0 fallback (~35 MB/s).

### 4.2 Planned Android App Upgrades for Untethered NVMe Capture (`app/`)
1. **External NVMe Storage Backend (`NvmeStorageManager.kt`):**
   - **Locked Bootloader (Android 10):** Uses `ACTION_OPEN_DOCUMENT_TREE` once to grant persistent tree URI access to the mounted NVMe SSD, then opens raw native file descriptors (`contentResolver.openFileDescriptor(uri, "w")`) so `MediaMuxer` / `.lri` copier / `DngCreator` / Gyroflow CSV logger write straight to NVMe at native kernel speed with zero internal phone storage used.
   - **Rooted Stage-2:** Optional direct POSIX path (`/mnt/nvme/PureViewRig/`) for `ext4`/`exFAT` with `noatime` and direct raw C++/JNI streaming.
2. **On-Device Untethered Recorder Mode (Zero Laptop Required):**
   - Local `MediaMuxer` (or raw Annex-B + `.gcsv` writer) writing **4K30 100 Mbps HEVC** (or 1080p60) + **200 Hz `.gcsv` Gyroflow log** directly to the NVMe SSD in timestamped session folders (`SESSION_YYYYMMDD_HHMMSS/`).
   - Automatic **`.lri` NVMe Dump Mode:** Intercepts every 5-camera `.lri` and streams it straight to the NVMe SSD, freeing phone UFS storage immediately.
   - **Auto-Segmenting (3.8 GB safe chunks)** + **Free-Space & Thermal Watchdog** (warns on Apple Watch / phone remote if SSD < 5% or phone >= 46°C).
   - **Offline Sync & Batch Ingest on NixOS (`pureview-ingest`):** Plug the NVMe SSD into your NixOS RTX 2000 laptop after the shoot → auto-runs Gyroflow stabilization, `.lri` 5-sensor CUDA L-RGB fusion / super-res / depth extraction, and organizes deliverables into Darktable/Resolve-ready folders.
3. **Untethered Remote Control (No Wi-Fi Router Needed in the Field):**
   - **Option 1 (Zero extra hardware):** Enable Android Wi-Fi Hotspot on the Nokia 9 PureView (or connect to your iPhone's Personal Hotspot) → your iPhone `/remote` and Apple Watch Shortcuts work identically anywhere outdoors!
   - **Option 2 (Lowest power):** Add a **Bluetooth Low Energy (BLE) GATT Remote** service + physical **Bluetooth HID / USB-C handle shutter button** wired to start/stop NVMe recording and fire `.lri` bursts with zero Wi-Fi power draw.

---

## 5. Phase D — Modular 3D-Printed Cinema Rig & Thermal Solution

### 5.1 Mechanical & Thermal Design Goals
- **Phone Envelope:** Nokia 9 PureView = `155.0 mm (H) × 75.0 mm (W) × 8.0 mm (T)` (landscape orientation in rig), USB-C bottom center, power + volume buttons on right edge, 5-camera array + ToF + flash flush on upper rear glass.
- **Thermal Path (Why Cooling Transforms This Phone):**
  - The Snapdragon 845 + Light ASIC dump heat through the upper-middle rear Gorilla Glass 5 just beside/below the 5-lens ring.
  - **Passive + Optional Active Heatsink Stack (100% Reversible, Non-Destructive):**
    1. `1.0–1.5 mm` soft high-conductivity silicone thermal pad (`6–12 W/m·K`, e.g. Gelid GP-Extreme / Honeywell PTM) pressed cleanly against the rear glass over the SoC/ASIC zone (clear of the 5 lenses).
    2. `50 × 50 × 10 mm` (or `60 × 40 × 10 mm`) black anodized aluminum finned heatsink seated in a spring-tensioned pocket in the 3D-printed backplate.
    3. Optional **40 × 10 mm 5V ultra-quiet fan** (Noctua `NF-A4x10 5V` — 17.9 dBA, 0.25W, powered directly off a USB-A port on the dock) blowing across the fins.
    - *Expected drop:* **8–15°C cooler** steady-state SoC & battery temperatures, preventing Snapdragon 845 thermal throttling during long untethered shoots.
  - **Filament Choice:** Print the cage and heatsink mount in **PETG, ASA, or ABS** (glass transition `80–105°C`). **Do NOT use PLA** (`~55°C` softening point) anywhere near the heatsink or battery!

### 5.2 Modular 3D-Printed Architecture (`hardware/rig-openscad/` — Scaffolded)
Parametric CAD (`pureview9_cage.scad`), hardware BOM & print/assembly plan (`BUILD_PLAN.md`), and high-res concept render (`pureview9_cinema_rig_concept.jpg`) are ready in `hardware/rig-openscad/` (renderable via Nix `pkgs.openscad`):
1. **Main Phone Cage (2-piece clamshell or slide-in with M3 heat-set brass inserts):**
   - Full cutout window around the 5-camera + ToF + flash array with a **raised bezel + magnetic/bayonet front filter mount** (accepts 52 mm / 58 mm ND filters for 180° daylight shutter, or custom 5-aperture polarization/spectral masks!).
   - Cutout for USB-C **90° short flexible ribbon cable** (keeps cable flush inside the cage silhouette).
   - Rear thermal window with snap-in aluminum heatsink + 40 mm fan shroud.
2. **Bottom / Rear Dock & SSD Carrier:**
   - Captive cradle for the compact **M.2 2230 NVMe + PD passthrough hub** directly beneath or behind the cage, keeping the center of gravity balanced over a standard **Arca-Swiss / 1/4"-20 brass tripod insert**.
3. **Ergonomic Right Side Handle + Battery/Power Bay:**
   - Houses a slim 10,000 mAh PD power bank (or Sony NP-F battery plate) with a thumb/index recess for a **Bluetooth HID shutter trigger** (press to fire `.lri`/RAW, double-press or dedicated switch to start/stop NVMe video).
4. **Top Rail (2× Cold Shoes + 1/4"-20 Threads):**
   - Cold shoe #1: Compact bi-color LED video light (e.g. SmallRig Vibe / Aputure MC / Ulanzi VL49).
   - Cold shoe #2: Compact shotgun mic (connected via USB-C audio on the hub!) or external field monitor / phone mount.

---

## 6. Current Execution Order (See [`CHECKPOINT_PRE_RUST_PORT.md`](CHECKPOINT_PRE_RUST_PORT.md))

1. **Completed & Verified on Hardware:** 5-camera `.lri` live capture (`pureview-tui` → `L`), `pureview-lri-unpack`, `pureview-lri-3d` (guided depth `240.8 mm` vs `270 mm` AF + black-level-exact L-RGB fusion), `RigSensorHub` 9-sensor `.pose.json`, 3-tier video stabilization, and 7 unified recording presets.
2. **Completed on `feat/rust-wgpu-lab` (Full 8-Tool Parity Reached):** Ported `tui` (native Rust `ratatui` + `crossterm` cyberpunk deck), `stream-rx` (headless PV9S receiver), `dng-receiver` (multi-threaded HTTP/WebDAV receiver with built-in SHA-256), `inspect`, `unpack`, `3d`, `stabilize` (built-in single-pass 200 Hz `.gcsv` Vulkan GPU warp), and `live-stab` into a **single 100% free Rust binary** (`tools/pureview-lab/`, Nix-packaged via `rustPlatform.buildRustPackage` — zero Go, zero PyTorch, zero unfree `mdk-sdk`/Gyroflow, zero Python runtime on all 8 studio tools). Ready for real RTX 2000 Ada Vulkan + TUI test & merge to `main`.
3. **Phase A Expansion (on `pureview-lab`):** Multi-station 3D scanner merger (`merge-scans`), 3-mono super-resolution, synthetic bokeh, and polarization/astro modes.
4. **Phase C (Untethered NVMe Capture):** Verify USB-C PD + M.2 2230 NVMe hub on phone, build `NvmeStorageManager.kt` + `pureview-ingest`.
5. **Phase D (Parametric 3D-Printed Rig):** Measure chosen NVMe dock/power bank/heatsink, export `.stl`s from `hardware/rig-openscad/pureview9_cage.scad`, print in PETG/ASA.
6. **Optional Phase B (Stage-2 Root + ASIC Video):** Back up `/persist` & `/dev/mtd0`, unlock via UU4, test `/vendor/bin/lcc` for filterless 4K mono & burst `.lri` video.
