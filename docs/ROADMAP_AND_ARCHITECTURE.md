# PureView 9 Camera OS (`AOP_sprout` / `beholder`) — Master Roadmap & Hardware/Software Plan

> **Vision:** Transform an end-of-life **Nokia 9 PureView** (5× 12MP ZEISS Sony IMX386 — 3× true monochrome + 2× RGB + Light Lux Capacitor ASIC + Snapdragon 845) into a modular **computational cinema & light-field camera** that operates in **two seamless modes**:
> 1. **Tethered Studio Sensor-Head** — USB-C 3.1 / 5 GHz Wi-Fi streaming straight into a **NixOS + NVIDIA RTX 2000** workstation (Bubble Tea sci-fi telemetry deck, NVDEC monitor, v4l2loopback webcam, zero-phone-storage RAW/LRI/MKV capture, Apple Watch & iPhone remote).
> 2. **Untethered Field Cinema Rig** — A **3D-printed modular camera cage** with passive/active rear cooling, USB-C PD power-bank/NP-F battery grip, cold-shoe lighting, and a **direct USB-C NVMe SSD** for high-bitrate `.mkv` + `.lri` + multi-sensor raw video capture processed later on the RTX 2000.

---

## 1. Current Baseline (Already Built & Verified on Hardware)

- **Reconnaissance (`tools/recon/`):** Verified on `AOP_sprout` build `00WW_5_25Y` (Android 10, slot `_a`).
  - Confirmed 2 logical Camera2 endpoints (`0` = 5-cam rear array behind Light ASIC, `1` = front).
  - Discovered real runtime keys: `CaptureRequest.Key(co.light.stacked_capture_state)`, `CaptureResult.Key(co.light.stacked_capture_total_size)`, `com.qti.chi.multicamerasensorconfig.sensorsyncmodeconfig` (`byte[8]`), `org.codeaurora.qcamera3.sensor_meta_data.EEPROMInformation` (`13 KB`).
  - Confirmed 5-camera capture flow: `com.hmdglobal.camera2` (`/system/app`) writes transient 80–120 MB `.lri` containers to `/sdcard/DCIM/Camera/IMG_*.lri`, submits to `co.light.lightprocessingservice` & `com.hmdglobal.camera2.lmediaprocessing`, and deletes the `.lri` ~9.3s later (`Delete LRI true`).
- **Stage-1 Locked-Bootloader Appliance (`tools/appliance/`):** Non-destructive user-0 debloat (~45 GMS/telephony/Evenwell packages stripped while strictly protecting `com.hmdglobal.camera2*`, `co.light.*`, PureDisplay), Wi-Fi/BT radio lockdown, and `au.pureview.appliance` set as default `HOME` launcher.
- **Tethered Streaming & Control (`app/` + `tools/tui/` + `tools/companion/`):**
  - `PV9S` v1 binary protocol (`:9095`) with two-tier lossless priority queue (`RAW_DNG`, `LIGHT_LRI`, `GYRO_BATCH`, `META_JSON` never dropped) + adaptive congestion bitrate control for Wi-Fi.
  - Wired profiles (`usb-studio` 4K30 100 Mbps HEVC, `usb-1080p60` 80 Mbps) & wireless profiles (`wifi-5g` 28 Mbps adaptive, `wifi-safe` 10 Mbps adaptive).
  - Live verified on Nokia 9 → NixOS RTX 2000: 4K30 99 Mbps HEVC (`1% CPU`, `25°C` host), zero-reencode `.mkv` + Gyroflow `.gcsv`, 23.2 MB RAM-offloaded RAW16 `.dng`, pure-black OLED blackout.
  - Charmbracelet Bubble Tea + Lip Gloss sci-fi telemetry deck (`pureview-tui`), responsive for XMonad tiling splits, with decoupled keyframe-aligned recording (`R`, `--auto-record`), Web UI launcher (`W`), and `5-CAM` launcher (`L`).
  - Apple Watch Shortcuts (`/watch/toggle-rec`, `/watch/shutter`, `/watch/status`, `/watch/blackout`) and mobile iPhone remote (`/remote`) bridged over LAN (`--remote-port 8088`).
  - Zero-RAM `.lri` live interceptor (`HybridLightPipeline.kt` → `TYPE_LIGHT_LRI = 6`) + `pureview-lri-inspect` CLI.
- **Declarative NixOS Integration (`flake.nix`, `nix/`):** Overlay, `hardware.pureview9` udev + `v4l2loopback` module, `services.pureview9-dng-receiver` daemon, host & Android SDK build devShells.

---

## 2. Phase A — 5-Sensor `.lri` Still Pipeline & RTX 2000 GPU Lab

Every captured `.lri` (`LELR` protobuf container) holds **all 5 simultaneous 10-bit raw IMX386 frames** (3× filterless monochrome + 2× RGB) plus **per-lens 3D intrinsic/extrinsic optical calibration**.

### Planned Deliverables (`tools/lri/`)
1. **`pureview-lri-unpack` (Python / Rust):**
   - Decode `LightHeader` protobuf (`camera_module`, `raw_image`, `geometric_calibration`, `color_calibration`).
   - Unpack 10-bit MIPI packed RAW (`RAW10`) into 5 calibrated 16-bit TIFF/DNG frames (`mono_1.dng`, `mono_2.dng`, `mono_3.dng`, `rgb_1.dng`, `rgb_2.dng`) + `calibration.json` (camera matrices $K_i$, extrinsics $[R_i \mid t_i]$, distortion, per-sensor ISO/exposure/focus).
2. **RTX 2000 CUDA / PyTorch Multi-Camera Processing Pipelines:**
   - **GPU L-RGB Fusion:** Register the 3× monochrome sensors into a single ultra-clean, zero-demosaic Luminance (`L`) channel (~2.9× photon efficiency per sensor) and warp/low-pass-blend the 2× RGB sensors strictly for Chroma (`a, b`), outputting 16-bit linear DNG/EXR without mobile "oil-painting" denoising.
   - **3-Sensor Monochrome Super-Resolution (24–36 MP Native B&W):** Simultaneous sub-pixel Drizzle / multi-frame super-resolution from the 3 mono sensors (works on moving subjects because all shutters fire in the same millisecond).
   - **2D Light-Field Depth & Synthetic Large-Format Bokeh:** Because the 5 lenses span a ~25 mm **2D** baseline (horizontal + vertical parallax), run GPU plane-sweep stereo / RAFT-Stereo using the `.lri` extrinsics to synthesize metric depth maps, post-capture refocusing, physically accurate ~25 mm virtual aperture bokeh (with real optical occlusion), and surface-normal relighting.
   - **Single-Shot Spatial 3D & Photogrammetry:** Export distortion-corrected stereo pairs (VR / Vision Pro / wigglegrams) or 5-view calibrated point clouds / 3D Gaussian Splatting seeds of moving subjects.
   - **Zero-Ghosting Single-Shot HDR & L-RGB Astrophotography:** Reconstruct 32-bit float HDR radiance maps from staggered-exposure `.lri` captures, or stack intervalometer `.lri` bursts (30 shots × 5 sensors = 150 raw frames) for pocket L-RGB astrophotography.
   - **Physical Optical Filter Experiments (Clip-On Front Mask):**
     - Linear polarizers at `0°`, `45°`, `90°` over the 3 mono lenses → single-shot Stokes polarization for post-capture glare/reflection removal.
     - Narrowband / spectral band-pass filters over the 3 filterless mono lenses → true single-shot zero-Bayer multispectral imaging.

---

## 3. Phase B — Multi-Sensor "Video `.lri`" & Rooted ASIC Exploration (Stage 2)

### Hardware Signal-Path Reality
```text
[5× Sony IMX386] ──(5× MIPI CSI-2)──► [Light Lux Capacitor ASIC] ──(MIPI CSI-2)──► [Snapdragon 845 Spectra 280] ──► [USB 3.1 (5 Gbps)]
```
All 5 sensors connect through the Light ASIC (running RTOS firmware loaded by the kernel). Full 12 MP × 5 × 10-bit @ 30fps (~2.25 GB/s) exceeds MIPI/USB bandwidth, **but 2×2 binned (`2016×1508`) or 1080p multi-sensor modes fit cleanly within USB 3.1 (300–400 MB/s) and Venus 4K HEVC**:

| Multi-Sensor Video Mode | Sensors | Per-Sensor Res | Raw 10-bit @ 24fps | Tiled 4K HEVC? |
|---|---|---|---|---|
| **5-Cam Light-Field / Volumetric Video** | 5 (3M + 2C) | 1080p / binned | ~180–240 MB/s | Yes (3×2 mosaic) |
| **Stereoscopic 3D / Spatial Video** | 2× RGB or 2× Mono | 1080p / 2K | ~120 MB/s | Yes (`3840×1080` SBS) |
| **Hardware L-RGB Night Cinema** | 1× Mono + 1× RGB | 1080p / 2K | ~120 MB/s | Yes (2×1 tile) |
| **Zero-Ghosting Dual-EV HDR Video** | 2× Mono (`0` / `-3 EV`) | 1080p30 | ~150 MB/s | Yes (2×1 tile) |
| **Native Monochrome 4K Cinema** | 1× Mono IMX386 | 4K30 (`3840×2160`) | ~310 MB/s | Yes (100 Mbps HEVC) |

### Investigation & Root Unlock Path (`rom/stage2-aosp-privapp/`)
1. **Zero-Root Pre-Check (Before Unlocking):**
   - Pull stock APKs locally (`pureview-probe --pull-stock-camera`, git-ignored) and inspect `com.hmdglobal.camera2` & `co.light.lightprocessingservice` interfaces in `jadx` for all `co.light.*` Camera2 keys and live Bokeh/depth-preview multi-sensor modes.
   - Audit HMD's published GPLv2 `AOP_sprout` kernel source for the Light ASIC (`lcc` / `light_asic`) I2C/SPI command table (per-sensor enable bitmasks, 2×2 binning modes, MIPI virtual-channel multiplexing, independent exposure/focus registers).
2. **Stage-2 Unlock & Root (Only When Ready — Preserves Stock `/vendor` & `/persist`):**
   - **Mandatory first step:** Back up `/persist` (unique per-unit 5-lens factory optical calibration — irreplaceable!).
   - Unlock bootloader via `HCTSW Care UU4`, patch stock boot image with Magisk (`rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md`).
   - Install `au.pureview.appliance` as a `/system/priv-app` Magisk module with `privapp-permissions-pureview.xml`.
   - Explore Magisk-overlaid `/vendor/etc/camera/camxoverridesettings.txt`, custom CamX/CHI multi-VC nodes, or direct `/dev/light*` / V4L2 capture to stream tiled multi-sensor video or binned multi-sensor raw sequences straight to NVMe / RTX 2000.
   - Add battery charge-limit daemon (`acc`) to hold battery at 60–70% during multi-hour power-connected shoots.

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

### 5.2 Modular 3D-Printed Architecture (`hardware/rig-openscad/` — Planned)
We can author the entire rig parametrically in **OpenSCAD** right inside this repo (and render `.stl` / `.3mf` builds cleanly via Nix `pkgs.openscad`!):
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

## 6. Recommended Execution Order

1. **Test Option 1 Right Now (10 mins):** Rebuild/install latest APK, press `L` in `pureview-tui`, snap a 5-camera shot, and run `pureview-lri-inspect` on the captured `.lri`.
2. **Test USB-C Dock + NVMe + PD Passthrough on the Phone (15 mins):** Plug in a USB-C PD hub + USB SSD + power bank to confirm simultaneous OTG SuperSpeed + charging + exFAT/FAT32 behavior on Android 10.
3. **Build Phase A (`.lri` Unpacker + RTX 2000 CUDA Lab):** Unpack the real `.lri` into 5 calibrated DNGs and prototype GPU L-RGB fusion & 2D light-field depth.
4. **Build Phase C (On-Device Untethered NVMe Recorder):** Add SAF/NVMe direct `.mkv` + `.gcsv` + `.lri` recording and `pureview-ingest` batch processor on NixOS.
5. **Build Phase D (Parametric OpenSCAD 3D-Printed Rig):** Measure your chosen NVMe dock, power bank, and heatsink, then generate printable `.stl` files in `hardware/rig-openscad/`.
6. **Optional Phase B (Stage-2 Root + Multi-Sensor "Video `.lri`"):** Back up `/persist`, unlock via UU4, and unlock tiled multi-sensor / native monochrome 4K video via the Light ASIC / CamX CHI layer.
