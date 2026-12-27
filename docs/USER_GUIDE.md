# PureView 9 Camera OS — Complete User Guide

This guide covers every implemented feature of **PureView 9 Camera OS** (`au.pureview.appliance` + NixOS RTX Studio toolchain), how all components fit together, and step-by-step instructions for every workflow—from studio video streaming and 5-camera RAW `.lri` extraction to 3D scanning, Hall-effect magnetic rig triggers, and Apple Watch / iPhone remote control.

> **Related Docs:**
> - [`HARDWARE_AND_FIRMWARE_DISCOVERIES.md`](HARDWARE_AND_FIRMWARE_DISCOVERIES.md) — Empirical reverse-engineering reference (Light ASIC firmware, exact 5-lens 3D geometry, Camera2 vendor tags, and hardware sensor inventory).
> - [`ROADMAP_AND_ARCHITECTURE.md`](ROADMAP_AND_ARCHITECTURE.md) — Master engineering roadmap (RTX 2000 GPU lab, untethered NVMe capture, Stage-2 root).
> - [`../hardware/rig-openscad/BUILD_PLAN.md`](../hardware/rig-openscad/BUILD_PLAN.md) — 3D-printed cooled cinema cage BOM, OpenSCAD CAD, and print settings.
> - [`../rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md`](../rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md) — Optional Stage-2 bootloader unlock, `/persist` backup, and Magisk `priv-app` guide.

---

## 0. Feature Matrix

| Capability | Tool / Component | Locked Stage 1 | Stage 2 Root | Transport / Compute | Status |
|---|---|:---:|:---:|---|---|
| **Dedicated Camera OS Launcher** | `au.pureview.appliance` + `pureview-provision` | ✅ | ✅ | Android 10 user-0 debloat (reversible) | Verified on HW |
| **4K30 100M / 1080p60 80M Video** | `PV9S` (`:9095`) + `pureview-tui` / `pureview-stream-rx` (`pureview-lab`) | ✅ | ✅ | USB-C 3.1 + RTX NVDEC (~1% CPU), native Rust | Verified on HW |
| **Adaptive Wi-Fi Video (5G / Safe)** | `wifi-5g` (28M) / `wifi-safe` (10→4M) | ✅ | ✅ | 5 GHz / 2.4 GHz LAN, lossless RAW/IMU | Verified on HW |
| **8 Unified Recording Presets** | `--preset`, TUI `X`, Web `/`, iPhone `/remote`, `/api/preset` | ✅ | ✅ | Atomic multi-axis camera + tether + night/stealth switch | Built & Tested |
| **In-Camera Real-Time EIS** | `FastCamera2Engine` (`V` key / `--eis` / Web & iPhone) | ✅ | ✅ | Snapdragon 845 Camera2 EIS | Built & Tested |
| **Night Security & Stealth Low-Light** | `security-night-close` & `lowlight-close-stealth` (`N`, `T`, 0-nit OLED) | ✅ | ✅ | ISP HQ temporal NR + hot-pixel removal + 0-nit blackout (no hint text) | Built & Tested |
| **200 Hz Gyroflow `.gcsv` + Auto-Stab** | `ImuGyroStreamer` + `pureview-stabilize` (`pureview-lab`) | ✅ | ✅ | **100% Free Rust+`wgpu` RTX Vulkan** single-pass 200 Hz `.gcsv` warp + NVENC + Factory `K` + `vidstab` | Verified on HW (`21.4 fps` 4K30) |
| **Real-Time Live RTX Gyro Stab** | `pureview-live-stab` (`pureview-lab live-stab`) | ✅ | ✅ | Live `PV9S` → **Rust+`wgpu` Vulkan** / Rayon CPU warp → `v4l2`/mpv/MKV | Built & Tested |
| **Zero-Storage RAM RAW16 `.dng`** | `Space` / `--raw-offload` | ✅ | ✅ | 12 MP single-eye DNG streamed from RAM | Verified on HW |
| **5-Cam `.lri` Live Interceptor** | `HybridLightPipeline` (`L` key) + `pureview-lri-inspect` (`pureview-lab`) | ✅ | ✅ | Captures 72–120 MB 5-sensor `.lri` before deletion | Verified on HW |
| **5-Sensor `.lri` Unpacker** | `pureview-lri-unpack` (`pureview-lab unpack`) | ✅ | ✅ | Native Rust+Rayon → 5× 16-bit Adobe DNG 1.4 + `contact_sheet.png` + `calibration.json` + `.npz` | Verified on HW |
| **5-Cam 3D Scanner & L-RGB Lab** | `pureview-lri-3d` (`pureview-lab 3d`) | ✅ | ✅ | **100% Free Rust+`wgpu` RTX Vulkan** / Rayon CPU 5-cam plane-sweep stereo, scale-aware guided depth, `.ply` cloud, L-RGB fusion | Verified on HW (`1.64s` 1200px×96) |
| **Multi-Station 3D Scan Merger** | `pureview-scan-merge` (`pureview-lab scan-merge`) | ✅ | ✅ | Native Rust IMU/barometer/turntable pose seed + trimmed Point-to-Plane ICP + voxel fusion + 3DGS `transforms.json` | Built & Tested |
| **3-Mono Super-Res (27–48 MP)** | `pureview-lri-superres` (`pureview-lab superres`) | ✅ | ✅ | 3× full-res mono Drizzle → 16-bit LinearRaw DNG + 16-bit L-RGB TIFF + 32-bit float PFM | Built & Tested |
| **Single-Shot HDR & Astro Stack** | `pureview-lri-hdr` (`pureview-lab hdr`) | ✅ | ✅ | Calibrated 5-cam radiance `.hdr` + ACES tonemap + multi-shot sigma-clipped L-RGB stack | Built & Tested |
| **Synthetic 25mm Bokeh & Relight** | `pureview-lri-bokeh` (`pureview-lab bokeh`) | ✅ | ✅ | Thin-lens CoC bokeh, `--focus-sweep` rack focus, 3D surface-normal relighting | Built & Tested |
| **Stokes Polarization & NDVI Lab** | `pureview-lri-filters` (`pureview-lab filters`) | ✅ | ✅ | Clip-on 3-mono mask: `0°/45°/90°` glare removal (DoLP/AoLP) & zero-Bayer multispectral/NDVI | Built & Tested |
| **9-Sensor Pose & 3D Hall Triggers** | `RigSensorHub` (`Z` key, `.pose.json`, `/api/sensors`) | ✅ | ✅ | 9-DOF IMU, Baro `ΔALT`, Lux, `BMM150` 3D Hall, Wave-to-shoot | Verified on HW |
| **iPhone / Apple Watch / Web Remotes** | `:8080` bridged on `:8088` (`/`, `/remote`, `/watch/*`) | ✅ | ✅ | LAN HTTP + Shortcuts + Portrait iOS UI | Verified on HW |
| **Bluetooth HID Remote Shutter** | `BluetoothShutterController` | ✅ | ✅ | Any BT clicker (cross-key debounced) | Verified on HW |
| **OLED Blackout + USB-C PD Pass** | `B` key / `--blackout` | ✅ | ✅ | Pure-black P-OLED (`0W`) + PD charging | Verified on HW |
| **Direct `/vendor/bin/lcc` & ASIC I2C** | Stage-2 `priv-app` + Magisk | ❌ *(SELinux)* | ✅ | 4K mono IDI MUX, burst `.lri`, SPI NOR FW R&D | Planned (Stage 2) |

---

## 1. System Architecture at a Glance

```text
                       ┌───────────────────────────────────────────────┐
                       │     Nokia 9 PureView (AOP_sprout, Android 10) │
                       │  • HOME launcher: au.pureview.appliance       │
                       │  • 5× 12MP ZEISS IMX386 + Light ASIC          │
                       │  • Camera2 EIS + 7 Unified Recording Presets  │
                       │  • RigSensorHub (9-DOF IMU, BMM150 3D Hall,   │
                       │    BMP285 Barometer, CM36686 Lux/Proximity)   │
                       │  • PV9S Binary Server (:9095) + HTTP (:8080)  │
                       │  • Live 5-Cam .lri Interceptor (0B left)      │
                       └───────────────┬──────────────────┬────────────┘
                                       │                  │
                      USB-C 3.1 (adb forward)      5 GHz Wi-Fi LAN
                     100 Mbps HEVC + RAW + LRI    28 Mbps Adaptive HEVC
                                       │                  │
                                       ▼                  ▼
                       ┌───────────────────────────────────────────────┐
                       │ NixOS Host + NVIDIA RTX 2000 (pureview-lab)   │
                       │  Single 100% Free Native Rust + wgpu Binary:  │
                       │  • pureview-tui (Ratatui sci-fi deck)         │
                       │  • pureview-stream-rx / pureview-dng-receiver │
                       │  • mpv NVDEC monitor + pureview-live-stab     │
                       │  • Zero-reencode .mkv + 200 Hz Gyroflow .gcsv │
                       │  • pureview-stabilize (wgpu 200Hz gyro)       │
                       │  • pureview-lri-inspect / pureview-lri-unpack │
                       │  • pureview-lri-3d -> .ply + L-RGB (Vulkan)   │
                       │  • LAN Reverse Proxy (:8088)                  │
                       └───────────────────────┬───────────────────────┘
                                               │ LAN HTTP (:8088)
                                ┌──────────────┴──────────────┐
                                ▼                             ▼
                       [iPhone / Android]               [Apple Watch]
                         /remote (UI)                 /watch + Shortcuts
```

---

## 2. First-Time Setup (NixOS + Locked Nokia 9 PureView)

Everything in **Stage 1** works on a **locked bootloader** running stock Android 10 (`00WW_5_25Y`) and is **100% non-destructive and reversible**.

### 2.1 NixOS Host Setup
Option A — **Declarative system module** (recommended: installs udev rules for FIH/Nokia/HMD/Qualcomm, `pureview9-tools`, and optional `v4l2loopback` virtual webcam):
```nix
# In your NixOS flake configuration:
hardware.pureview9 = {
  enable = true;
  users = [ "youruser" ];
  virtualWebcam.enable = true; # optional: exposes /dev/video10
};
networking.firewall.allowedTCPPorts = [ 8088 ]; # for iPhone / Apple Watch remote bridge
```

Option B — **Ad-hoc dev shell** (no system rebuild needed):
```bash
cd ~/src/pureview9-camera-os
git pull
nix develop
```
If port `8088` is not permanently opened in NixOS, temporarily allow it after boot:
```bash
sudo iptables -I nixos-fw -p tcp --dport 8088 -j ACCEPT
```

### 2.2 Connect the Phone Over ADB
1. On the phone: **Settings → About phone → tap Build number 7×**, then **Settings → System → Developer options → enable USB debugging**.
2. Plug in via a USB-C 3.0/3.1 data cable, unlock the phone, and verify:
   ```bash
   adb devices
   # Expected: AOPGA1I940301477    device
   ```
   > **Important:** Never run `sudo adb` — running the ADB daemon as `root` uses root's RSA keys and causes `unauthorized` errors for your normal user shell.

### 2.3 Build & Install the Camera Appliance APK
```bash
nix develop .#android-build -c gradle assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

### 2.4 Provision the Phone as a Dedicated Camera Appliance (Stage 1)
Preview first, then apply:
```bash
nix run .#pureview-provision -- --dry-run
nix run .#pureview-provision -- --apply
```
What `--apply` does (all user-0, non-destructive):
- Installs `app-debug.apk` and grants camera/storage/sensor permissions.
- Disables cellular modem & NFC (keeps **Wi-Fi + Bluetooth** enabled).
- Disables ~45 background GMS, telephony, browser, and Evenwell telemetry packages for user 0 (freeing RAM & reducing heat), while **strictly protecting** `com.hmdglobal.camera2*`, `co.light.lightprocessingservice`, `com.hmdglobal.camera2.lmediaprocessing`, and PureDisplay services.
- Sets `au.pureview.appliance/.ui.MainActivity` as the default **`HOME` launcher**.

### 2.5 Optional Hardware Recon Profile
To run a full HAL / Vendor-Tag dump and push your device's vendor profile onto the phone:
```bash
nix run .#pureview-probe -- --trace-capture
adb push local_dumps/recon_*/light_vendor_profile.json /sdcard/PureViewAppliance/light_vendor_profile.json
```

### 2.6 Rollback to Stock Anytime
```bash
nix run .#pureview-restore
```
Re-enables all disabled user-0 packages and restores stock launcher & radio settings without wiping photos.

---

## 3. Studio Telemetry Deck (`pureview-tui`), Recording Profiles & Video Stabilization

### 3.1 Unified Multi-Axis Recording Profiles (`--preset`)
Instead of juggling 8 separate flags every time you change shoots, use a **Recording Profile** via `--preset <id>` (or press **`X`** in `pureview-tui`, pick it on your iPhone `/remote` or Web Studio `/`, or `POST /api/preset`). Every axis can still be overridden individually afterward.

| Preset ID | Transport | Video Mode | Engine / ASIC | In-Cam EIS | RAW Offload | OLED Blackout | Recommended Stab Workflow |
|---|---|---|---|---|:---:|:---:|---|
| **`cinema-4k-gyro`** | `usb-studio` | 4K30 100M HEVC | `FAST_CAMERA2_PRO` / `NONE` | **OFF** | **ON** | **ON** | Post-shoot `pureview-stabilize` (Gyroflow 200 Hz `.gcsv`) |
| **`webcam-1080p60-eis`** | `usb-1080p60` | 1080p60 80M HEVC | `FAST_CAMERA2_PRO` / `NONE` | **ON** | OFF | **ON** | Live Camera2 EIS (or EIS OFF + `pureview-live-stab-gpu`) |
| **`handheld-wifi-eis`** | `wifi-5g` | 1080p30 28M adaptive | `FAST_CAMERA2_PRO` / `NONE` | **ON** | OFF | OFF | Live Camera2 EIS (viewfinder awake handheld) |
| **`scanner-5cam-3d`** | `usb-studio` | 4K30 link + 5-Cam `.lri` | `LIGHT_5CAM_DIRECT` / `DEPTH_1200` | **OFF** | **ON** | OFF | Hardware `LOCK` tripod detect + `.pose.json` |
| **`monochrome-raw-studio`** | `usb-studio` | 4K30 link + 5-Cam `.lri` | `LIGHT_5CAM_DIRECT` / `MONO_3CAM` | **OFF** | **ON** | OFF | Tripod / `pureview-lri-3d-gpu` L-RGB & 3-mono |
| **`lowlight-longrange`** | `wifi-safe` | 720p30 10→4M adaptive | `FAST_CAMERA2_PRO` / `NONE` | **OFF** | OFF | OFF | Post-shoot Gyroflow (EIS off prevents dark smear) |
| **`security-night-close`** | `usb-studio` *(or `--host` Wi-Fi)* | **1080p24 18M HEVC** *(gritty B&W ISP mono, ISO 3200, 1/24s, 0.8 m focus lock)* | `FAST_CAMERA2_PRO` / `MONO_3CAM` | **OFF** | **ON** | **ON** *(0-nit stealth)* | Raw handheld Blair Witch / security-cam (`T` toggles Torch LED) |
| **`lowlight-close-stealth`** | `usb-studio` *(or `--host` Wi-Fi)* | **1080p24 35M HEVC** *(HQ color, AE up to 1/24s, 0.7 m focus lock, Spectra 280 HQ temporal NR + hot-pixel removal, torch OFF)* | `FAST_CAMERA2_PRO` / `NONE` | **OFF** | **ON** | **ON** *(0-nit, no hint text)* | Covert / long-runtime stealth monitor (zero visible indicators, ~15.7 GB/hr, 200 Hz gyro) |

```bash
# One-command cinema studio launch (4K30 100M, clean Gyroflow IMU, OLED blackout, NVMe RAW):
nix run .#pureview-tui -- --preset cinema-4k-gyro --remote-port 8088 --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# One-command Stealth Low-Light Close HQ (1080p24 35M color, zero torch/LED/screen glow, HQ temporal NR, auto-record):
nix run .#pureview-tui -- --preset lowlight-close-stealth --auto-record --remote-port 8088 --record ./StudioCaptures

# One-command Night Security / Blair Witch close-range mode (1080p24 B&W, ISO 3200, 1/24s, 0.8m focus lock, stealth OLED):
nix run .#pureview-tui -- --preset security-night-close --remote-port 8088 --record ./StudioCaptures
# Add --host <phone-ip> to run the exact same preset untethered handheld over 5 GHz Wi-Fi; press T for Torch LED!

# One-command 1080p60 live webcam with in-camera EIS:
nix run .#pureview-stream-rx -- --preset webcam-1080p60-eis --v4l2 /dev/video10

# One-command 5-camera 3D scanner session:
nix run .#pureview-tui -- --preset scanner-5cam-3d --remote-port 8088 --raw-out ./StudioCaptures/raw
```

* **Standby vs. Auto-Record:** By default, `pureview-tui` boots in **LIVE STANDBY** (live NVDEC monitor running, **not** writing `.mkv` to disk until you press **`R`**). Pass `--auto-record` to begin archiving immediately on launch.
* **Port `8080` Collision Safety:** If `localhost:8080` is already occupied on your laptop (e.g., by a local LLM server), `pureview-tui` and `pureview-stream-rx` automatically pick a free ephemeral localhost port and forward it to `phone:8080`.
* **Responsive XMonad Tiling:** Automatically adapts between full 2-column wide view, narrow stacked tiles (`<96` cols), and compact height splits (`<24` / `<18` rows).
* **Subtle Recording State Cue:** In Standby the deck pulses in **Cyan / Violet**; when recording is armed/active (`R`) it shifts cleanly into **Crimson / Amber** with an active `● REC` badge and `HH:MM:SS` clip timer.

### 3.2 Transport Profiles (Wired & Wireless — Zero Lost Critical Data)
The `PV9S` binary protocol (`:9095`) uses a **two-tier per-client queue**:
1. **Lossless Reliable Queue (Priority):** `VIDEO_CONFIG`, `META_JSON`, `RAW_DNG`, `LIGHT_LRI`, and `GYRO_BATCH` are **never dropped** and always preempt video frames.
2. **Bounded Video Queue with Adaptive Congestion Feedback:** On Wi-Fi profiles, if queue fill rises, the phone's Venus hardware encoder dynamically lowers bitrate (`PARAMETER_KEY_VIDEO_BITRATE`) *before* frames need to drop.

| Profile | Transport | Codec & Mode | Target Bitrate | Best For |
|---|---|---|---|---|
| `usb-studio` | USB-C 3.1 (`adb forward`) | 4K30 HEVC (`3840×2160`) | 100 Mbps fixed | Studio mastering, zero-compression-artifact capture |
| `usb-1080p60` | USB-C 3.1 (`adb forward`) | 1080p60 HEVC (`1920×1080`) | 80 Mbps fixed | Smooth 60 fps motion / virtual webcam (`--v4l2 /dev/video10`) |
| `wifi-5g` | 5 GHz Wi-Fi (`--host <ip>`) | 1080p30 HEVC | 28 Mbps adaptive | Untethered indoor wireless monitoring & capture |
| `wifi-safe` | 2.4/5 GHz Wi-Fi (`--host <ip>`) | 720p30 HEVC | 10 → 4 Mbps adaptive | Long-range or crowded RF environments |

### 3.3 `pureview-tui` Hotkey Reference
| Key | Label | Action |
|---|---|---|
| **`R`** | `REC / STOP` | Start/stop keyframe-aligned zero-reencode `.mkv` + 200 Hz Gyroflow `.gcsv` recording |
| **`Space`** | `PULSE` | Fire single-sensor RAM RAW16 `.dng` (streamed straight to `--raw-out`, 0 B phone storage) |
| **`X`** | `MODE` | Cycle the 7 unified multi-axis Recording Profiles (`cinema-4k-gyro`, `security-night-close`, etc.) |
| **`V`** | `EIS` | Toggle on-phone Camera2 electronic video stabilization (`EIS` vs clean `GYRO`) |
| **`T`** | `LED` | Toggle dual-LED continuous Torch (close-range Blair Witch spotlight / dark-room fill) |
| **`N`** | `B&W` | Toggle hardware ISP Monochrome (`CONTROL_EFFECT_MODE_MONO` + raw low-NR grain) |
| **`L`** | `5CAM` | Launch stock Nokia 5-camera app on phone with live `.lri` interceptor armed |
| **`Z`** | `ZERO` | Zero relative barometer altitude (`ΔALT = 0.0m`) and 3D Hall magnetic baseline for 3D scanning |
| **`W`** | `WEB` | Open the Web Studio UI in your default browser (`xdg-open`) |
| **`U`** | `LINK` | Start/stop the live PV9S video uplink |
| **`B`** | `DARK` | Toggle pure-black OLED Blackout (`0W` screen heat savings; touch screen to wake) |
| **`M`** | `MON` | Toggle the RTX NVDEC `mpv` live monitor window |
| **`P`** | `BUS` | Cycle transport profile (`usb-studio` → `usb-1080p60` → `wifi-5g` → `wifi-safe`) |
| **`O`** | `NVME` | Toggle RAW target between Host NVMe (`0B` phone storage) and Phone Disk |
| **`I`** | `GAIN` | Cycle manual ISO (`AUTO`, `100`, `200`, `400`, `800`, `1600`, `3200`) |
| **`S`** | `GATE` | Cycle manual shutter speed (`AUTO`, `1/1000` .. `1s`) |
| **`E`** | `CORE` | Cycle engine mode (`LIGHT_5CAM_DIRECT`, `FAST_CAMERA2_PRO`, `HYBRID_STOCK_5CAM`) |
| **`A`** | `MATX` | Cycle Light ASIC preset (`FUSION_5CAM`, `MONO_3CAM`, `DEPTH_1200`, `NONE`) |
| **`Q`** | `HALT` | Clean shutdown (closes recorder, stops stream, wakes phone OLED) |

### 3.4 Headless CLI Receiver (`pureview-stream-rx` / `pureview-lab stream-rx`)
All profiles, presets, and flags are also available in native Rust without the TUI for scripting or `v4l2loopback` virtual webcam use:
```bash
# Wired 1080p60 virtual webcam (/dev/video10 for OBS / OpenCV / Meet) with in-camera EIS:
nix run .#pureview-stream-rx -- --preset webcam-1080p60-eis --v4l2 /dev/video10

# Wireless 5 GHz handheld with EIS and auto-reconnect:
nix run .#pureview-stream-rx -- --preset handheld-wifi-eis --host <phone-ip> --reconnect \
  --record ./StudioCaptures --raw-out ./StudioCaptures/raw
```

### 3.5 Video Stabilization Suite (All 3 Options)
Because the Nokia 9 PureView intentionally omits floating hardware OIS to keep its 5 lenses rigidly calibrated, gyro stabilization is unusually accurate. Three complementary modes are built in:

1. **In-Camera Real-Time EIS (`CONTROL_VIDEO_STABILIZATION_MODE`):**
   - Press **`V`** in `pureview-tui`, pass `--eis`, or use the **In-Cam EIS** selector on Web Studio `/` or iPhone `/remote` (enabled automatically by `webcam-1080p60-eis` and `handheld-wifi-eis`).
   - *Rule of thumb:* Keep in-camera EIS **OFF** when recording for Gyroflow or `pureview-live-stab` so two stabilizers never double-warp the frame.

2. **Post-Shoot Auto-Stabilizer + Factory Gyroflow Lens Profile (`pureview-stabilize`):**
   - Every recorded `.mkv` clip automatically writes a matching 200 Hz `icm4x6xx` `.gcsv` IMU log.
   - Powered by our **100% free native Rust + `wgpu` (Vulkan Compute)** engine (`pureview-lab stabilize`), it automatically selects the built-in single-pass **`--engine gyro`** pipeline whenever `<clip>.gcsv` is present: **NVDEC decode → zero-phase-lag bidirectional 200 Hz quaternion SLERP (+ optional `--horizon-lock`) → RTX Vulkan GPU (or Rayon CPU) homography warp → `hevc_nvenc` encode** — with zero unfree dependencies (`mdk-sdk` / Gyroflow compilation completely eliminated!).
   - Also exports exact **Nokia 9 PureView Gyroflow v1.0 lens profiles** (`--export-lens-profile`), skips already-stabilized `*_stab.*` files automatically, and retains `--engine vidstab` / `--engine gyroflow` options:
   ```bash
   # Recommended — 100% Free Native Rust + wgpu RTX Vulkan 200 Hz .gcsv Stabilizer + Horizon Lock:
   nix run .#pureview-stabilize -- ./StudioCaptures/PV9_*.mkv --horizon-lock

   # Optical fallback (when no .gcsv exists):
   nix run .#pureview-stabilize -- ./StudioCaptures/PV9_*.mkv --engine vidstab

   # Export the factory Nokia 9 Gyroflow lens profile JSON for Gyroflow GUI:
   nix run .#pureview-stabilize -- --export-lens-profile ./Nokia9_4K30_lens.json --profile-res 3840x2160
   ```

3. **Real-Time RTX 2000 Live Gyro Stabilization (`pureview-live-stab`):**
   - Connects directly to the multi-client `PV9S` stream (`:9095`), integrates the live 200 Hz gyro + gravity vector with sample-rate-invariant SLERP smoothing (~2 frames / 33–66 ms latency), warps each frame via exact projective homography `H = K · R_corr · K⁻¹` on your **RTX 2000 Ada via Vulkan Compute (`wgpu`)** (with automatic multi-core `rayon` CPU fallback), and feeds `/dev/video10`, `mpv`, or `.mkv`:
   ```bash
   # 100% Free RTX Vulkan live stabilized webcam + horizon lock (keep in-cam EIS OFF on phone):
   nix run .#pureview-live-stab -- --adb --v4l2 /dev/video10 --horizon-lock --preview

   # Force CPU fallback if testing without GPU:
   nix run .#pureview-live-stab -- --adb --device cpu --width 1280 --height 720 --preview
   ```

---

## 4. 5-Camera `.lri` Live Interceptor & Unpacker

When you take a 5-camera photo in the stock Nokia Camera app, the Light ASIC captures **all 5× 12 MP 10-bit raw frames simultaneously** into a ~72–120 MB `.lri` container in `/sdcard/DCIM/Camera/IMG_*.lri`, submits it to `co.light.lightprocessingservice`, and **deletes the `.lri` ~9.3 seconds later**.

### 4.1 Capturing a 5-Camera `.lri` Automatically (Locked Bootloader)
1. Start `pureview-tui` (with `--raw-out ./StudioCaptures/raw`).
2. Press **`L`** in the TUI — this launches the stock 5-camera app on the phone while `HybridLightPipeline` keeps watching in the background.
3. Tap the shutter on the phone.
4. Within ~1–5 seconds, `HybridLightPipeline` copies the `.lri` to staging (~0.3s on UFS 2.1), streams it in 256 KB zero-RAM chunks over PV9S (`TYPE_LIGHT_LRI = 6`) with timeout-proof framing, saves `PV9_5CAM_<timestamp>.lri` + `PV9_5CAM_<timestamp>.lri.pose.json` on your NixOS host, and deletes the temporary phone copy (`0 B` left on phone; preserved on phone if a cable disconnect happens mid-transfer).

### 4.2 Inspecting an `.lri` Container (`pureview-lri-inspect`)
```bash
nix run .#pureview-lri-inspect -- ./StudioCaptures/raw/PV9_5CAM_*.lri
# Optional: --json or --dump-headers ./headers_out
```
Shows every `LELR` block (`LightHeader`, `ViewPreferences`, `GPSData`), raw payload size, protobuf header size, and wire field counts.

### 4.3 Unpacking into 5× 16-Bit RAW DNGs, Contact Sheet & Calibration (`pureview-lri-unpack`)
```bash
nix run .#pureview-lri-unpack -- ./StudioCaptures/raw/PV9_5CAM_*.lri --save-npz
```
Creates `<lri_stem>_unpacked/` containing:
| Output File | Description |
|---|---|
| `A1_rgb_f00.dng`, `A5_rgb_f00.dng` | Full 12 MP (`4032×3016`) 16-bit **Bayer CFA Adobe DNG 1.4** with factory `RGGB` pattern, `BlackLevel=64`, `WhiteLevel=1023`, `D65` `ColorMatrix1` + `ForwardMatrix1`, and `AsShotNeutral`. Opens natively in Darktable, RawTherapee, Lightroom, and `rawpy`. |
| `A2_mono_f00.dng`, `A3_mono_f00.dng`, `A4_mono_f00.dng` | Full 12 MP (`4032×3016`) 16-bit **True Filterless Monochrome LinearRaw Adobe DNG 1.4** (~2.4× cleaner luminance than the RGB sensors!). |
| `*_preview.png` | Fast half-res sRGB tone-mapped & white-balanced previews of each eye. |
| `contact_sheet.png` | 3×2 visual grid of all 5 sensors (with exposure, gain, focus hall code, die temp, stats) + **Tile 6: 2D Optical Array Baseline Map** plotted from the real decoded 3D `[R | t]` extrinsics. |
| `calibration.json` | Full per-sensor `K` intrinsics, 3D `[R | t]` extrinsics, polynomial distortion coefficients, 6-illuminant color matrices, exposure/gain/focus metadata, and ToF range. |
| `raw_stack.npz` *(with `--save-npz`)* | Compressed NumPy `uint16` 5-sensor tensor bundle ready for PyTorch / CUDA RTX 2000 processing. |

Useful flags: `--out <dir>`, `--no-dng`, `--no-preview`, `--save-npz`, `--no-flip`.

### 4.4 RTX 2000 Vulkan GPU 3D Scanner & 5-Sensor L-RGB Fusion Lab (`pureview-lri-3d`)
Turns any captured `.lri` (or `_unpacked/` folder) into a **metric 3D point cloud, 16-bit depth map, 3D surface normals, and depth-warped 5-sensor L-RGB fused photograph** using our **100% free native Rust + `wgpu` (Vulkan Compute)** engine (`pureview-lab 3d`), which automatically runs on your **NVIDIA RTX 2000 Ada** via NixOS `/run/opengl-driver/lib` (with automatic multi-core `rayon` CPU fallback — zero PyTorch or unfree CUDA wheels!):

```bash
# Default — automatically uses RTX 2000 Ada via Vulkan Compute (wgpu), or multi-core Rayon CPU:
nix run .#pureview-lri-3d -- ./StudioCaptures/raw/PV9_5CAM_*.lri --stereo-width 1200 --planes 96

# Fast standard-resolution scan (800px x 64 planes):
nix run .#pureview-lri-3d -- ./StudioCaptures/raw/PV9_5CAM_*.lri
```

Creates `<lri_stem>_3d/` containing:
| Output File | Description |
|---|---|
| `pointcloud.ply` | Binary little-endian colored **3D point cloud with per-point surface normals** (`x, y, z, nx, ny, nz, r, g, b`, default millimeters; pass `--units m` for meters). Open directly in **Blender**, **CloudCompare**, **MeshLab**, or **Open3D**. |
| `fusion_compare.png` | **2×2 Studio Review Board:** Single RGB sensor (`A1`) vs 5-sensor L-RGB Fusion vs Turbo metric depth map vs 3D surface normals. |
| `fused_lrgb.png` | Depth-warped **5-sensor L-RGB fusion** combining the 3 filterless monochrome sensors (~2.4× higher photon efficiency) for luminance with both RGB sensors (`A1`+`A5`, factory D65 `ForwardMatrix` → sRGB) for chroma. |
| `fused_mono3.png` | Pure **3-sensor filterless monochrome** B&W master (zero Bayer demosaicing). |
| `depth_mm.npy` & `depth_16bit_mm.png` | Exact per-pixel metric depth in millimeters (`float32` NumPy array + `uint16` PNG encoding `0..65535 mm`). |
| `depth_vis.png`, `normals.png`, `confidence.png` | Google Turbo inverse-depth visualization (near=red → far=blue), 3D surface normal map, and ZNCC stereo confidence mask. |
| `scan_station.json` | Machine-readable station manifest merging optical stats with the capture's `RigSensorHub` `.pose.json` sidecar (9-DOF orientation, `ΔALT`, Lux, magnetic accessory slot). |

Useful flags: `--device auto|gpu|wgpu|cpu`, `--stereo-width 1200`, `--planes 96`, `--min-depth-mm 150`, `--max-depth-mm 5000`, `--window 7`, `--conf-thresh 0.08`, `--units mm|m`, `-o <dir>`.

### 4.4 Multi-Station 3D Scan Merger (`pureview-scan-merge` / `pureview-lab scan-merge`)
Combine 2 or more `.lri` captures (or pre-computed `*_3d/` station folders) into a unified metric 3D point cloud and a Nerfstudio / **3D Gaussian Splatting (3DGS)** pose dataset:
```bash
# Orbit / freehand multi-station scan (seeded automatically by 9-DOF IMU + barometer ΔALT):
nix run .#pureview-scan-merge -- ./StudioCaptures/raw/PV9_5CAM_*_3d -o ./MergedScan --voxel-mm 1.5

# Tripod turntable scan (e.g., object rotated 30° per shot; auto-runs pureview-lri-3d on raw .lri files):
nix run .#pureview-scan-merge -- ./StudioCaptures/raw/PV9_5CAM_*.lri --turntable-step-deg 30 -o ./TurntableScan
```
Produces:
- **`merged_cloud.ply`**: Unified binary little-endian colored + normal-oriented metric 3D cloud (voxel-fused & Statistical Outlier Removal denoised).
- **`transforms.json`**: Nerfstudio / 3DGS-compatible camera intrinsics + refined 4×4 `transform_matrix` per station linking each `fused_lrgb.png`.
- **`merge_report.json`**: Per-station ICP RMSE (mm), inliers, pose seed method, and final bounding box in mm.

### 4.5 Computational Photography Lab (`superres`, `hdr`, `bokeh`, `filters`)
All 4 Phase A optical & computational photography pipelines run natively in Rust on any `.lri` (or `*_unpacked/` / `*_3d/` folder):
```bash
# 1. 3-Sensor Monochrome Super-Resolution (~27.4 MP @ 1.5x or ~48.6 MP @ 2.0x) + 16-bit DNG/TIFF + 32-bit PFM:
nix run .#pureview-lri-superres -- ./StudioCaptures/raw/PV9_5CAM_*.lri --scale 1.5

# 2. Zero-Ghosting Single-Shot 5-Cam HDR (32-bit .hdr + ACES) OR Multi-Shot L-RGB Astro Stack (pass 2+ .lri files):
nix run .#pureview-lri-hdr -- ./StudioCaptures/raw/PV9_5CAM_*.lri --ev 0.0

# 3. Physically Accurate ~25mm Virtual-Aperture Bokeh + 5-Frame Rack-Focus Sweep + 3D Surface-Normal Relighting:
nix run .#pureview-lri-bokeh -- ./StudioCaptures/raw/PV9_5CAM_*_3d --aperture-mm 25 --focus-sweep 5 --relight-dir "0.6,-0.5,-0.7" --relight-strength 0.4

# 4. Clip-On 3-Mono Optical Filter Lab (Stokes Polarization Glare Removal OR Zero-Bayer Multispectral/NDVI):
nix run .#pureview-lri-filters -- ./StudioCaptures/raw/PV9_5CAM_*.lri --mode polarize
nix run .#pureview-lri-filters -- ./StudioCaptures/raw/PV9_5CAM_*.lri --mode multispectral
```

---

## 5. 3D Scanner Rig & Full 9-Sensor Hub (`RigSensorHub`)

Every non-privileged (`perm: n/a`) hardware sensor on the Nokia 9 PureView is wired into [`RigSensorHub.kt`](../app/src/main/java/au/pureview/appliance/sensor/RigSensorHub.kt), streamed into `pureview-tui`, exposed over HTTP, and **automatically stamped into `<filename>.pose.json` sidecars** next to every `.dng` and `.lri` capture.

### 5.1 Wired Sensors & 3D-Scanning Uses
| Sensor | Chip | Telemetry Exposed | 3D Scanner / Cinema Role |
|---|---|---|---|
| **9-DOF Rotation Vector** | `icm4x6xx` + `bmm150` DSP | `quaternionWxyz`, `headingDeg`, `pitchDeg`, `rollDeg` | Gravity-aligned & compass-oriented camera pose priors for COLMAP / 3D Gaussian Splatting; live TUI spirit level |
| **Gravity & Linear Accel** | `icm4x6xx` | `gravityMps2`, `linearAccelMps2`, `linearAccelMag` | Horizon leveling & motion-blur detection |
| **Stationary / Motion Detect** | Qualcomm DSP + fallback | `isStationary` (`LOCK` / `MOV` in TUI) | Hardware tripod-lock indicator for sharp multi-second & 5-cam scans |
| **Barometer** | `bosch_bmp285` | `pressureHpa`, `altitudeM`, `deltaAltitudeM` | ~10 cm relative elevation tracking for multi-height/jib 3D scans (`Z` key zeros `ΔALT`) |
| **Ambient Light** | `cm36686` | `lux`, `ev100` | Continuous incident light meter logged per capture |
| **Proximity** | `cm36686` | `proximityCm`, `isProximityNear` | Optional **wave-to-shoot** zero-shake shutter trigger (brief 60–900 ms hand wave over bezel) |
| **3-Axis Magnetometer (3D Hall)** | `bosch_bmm150` | `magCalUt`, `magRawUt`, `magDeltaUt`, `magTriggerActive`, `magAccessorySlot` | Compass + **3D Hall-effect magnetic rig trigger & clip-on filter ID** |
| **Laser ToF** | `ST VL53L0` (Light ASIC) | `tof_range_mm` in `.lri` / `calibration.json` | Active IR metric distance anchor for passive stereo scale calibration |

### 5.2 Hall Effect on the Nokia 9 PureView — How It Works & How to Use It
The **Hall effect** generates a measurable voltage when a magnetic field passes perpendicularly through a current-carrying semiconductor—giving wear-free, waterproof sensing through solid glass or plastic.
- While Android does not expose the phone's binary flip-cover Hall switch (`AH1902`), the phone's **Bosch `BMM150` 3-axis magnetometer (`TYPE_MAGNETIC_FIELD_UNCALIBRATED`)** is itself a full **3D magnetic field sensor**.
- Earth's ambient field is only ~50–60 µT; a small \$0.20 neodymium magnet 1–2 cm away spikes the raw field by **+200 to +1,500 µT**.
- **`RigSensorHub` turns this into three zero-wire, zero-battery hardware inputs:**
  1. **Physical Magnetic Shutter Lever:** Mount a small sliding magnet on the 3D-printed handle; when `magDeltaUt` crosses `magneticThresholdUt` (default `220 µT`, with hysteresis), it fires the shutter cleanly through the sealed IP67 body.
  2. **Automatic Clip-On Filter / Mask ID (`magAccessorySlot`):** Embed a small magnet at a distinct position/polarity in each magnetic front attachment; `RigSensorHub` classifies the dominant 3D field axis into `POS_X`, `NEG_X`, `POS_Y`, `NEG_Y`, `POS_Z`, or `NEG_Z` (`NONE` when clear).
  3. **3D-Scanner Turntable Pulse Trigger:** Tape a tiny magnet to a turntable rim so every rotation pulses `magneticTriggerEnabled` to snap a calibrated 5-cam frame automatically.

### 5.3 Configuring Sensors & Triggers via HTTP / `curl`
Both automated triggers (`waveToShootEnabled` and `magneticTriggerEnabled`) default to **`false`** for safety so pocket/desk motion never misfires. Arm or zero them anytime:
```bash
# Read live 9-DOF + barometer + Lux + 3D Hall magnetometer JSON:
curl -s http://127.0.0.1:8088/api/sensors | jq .

# Zero relative altitude (ΔALT=0.0m) and ambient magnetic baseline (same as pressing Z in TUI):
curl -s -X POST http://127.0.0.1:8088/api/sensors/config \
  -d '{"zeroAltitude": true, "zeroMagneticBaseline": true}' | jq .

# Arm magnetic rig trigger (220 uT threshold) and wave-to-shoot:
curl -s -X POST http://127.0.0.1:8088/api/sensors/config \
  -d '{"magneticTriggerEnabled": true, "magneticThresholdUt": 220, "waveToShootEnabled": true}' | jq .
```

### 5.4 Typical 3D-Scanner Capture Workflow
1. Launch `pureview-tui` with `--raw-out ./StudioCaptures/raw`.
2. Hold the rig at your starting scan height and press **`Z`** (zeros `ΔALT = 0.0m` and locks ambient magnetic baseline).
3. Press **`L`** to enter 5-camera mode; walk around your object pausing briefly until `POSE` shows green **`LOCK`** (or use a tripod/turntable) and snap 5-camera `.lri` shots at each station.
4. Each shot lands as `PV9_5CAM_<ts>.lri` + `PV9_5CAM_<ts>.lri.pose.json` (with 9-DOF quaternion, gravity, heading, relative altitude, and Lux).
5. Reconstruct metric depth, colored `.ply` point cloud, and L-RGB fusion per station using `pureview-lri-3d-gpu` (inside `nix develop .#gpu-lab`) or `nix run .#pureview-lri-3d -- ./StudioCaptures/raw/PV9_5CAM_*.lri`.

---

## 6. Phone App, Web Studio, iPhone & Apple Watch Remote Control

All web UIs and REST/Shortcut endpoints are served directly from the phone on port **`:8080`**, and mirrored onto your LAN by `pureview-tui` / `pureview-stream-rx` on **`--remote-port 8088`** (so your iPhone and Apple Watch work even when the Nokia 9 PureView is USB-C tethered with Wi-Fi turned off!).

### 6.1 Remote Interfaces
- **Desktop Web Studio:** `http://<laptop-or-phone-ip>:8088/` (or press **`W`** in `pureview-tui`) — live viewfinder preview, remote shutter, manual ISO/shutter/engine/preset controls, RAW `.dng` gallery download, and HAL vendor-tag inspector.
- **Control from Another Phone (iPhone / Android):** `http://<laptop-or-phone-ip>:8088/remote` — portrait dark-mode UI with big **START/STOP REC**, **SHUTTER**, **OLED Blackout**, toggleable preview, battery %, thermal °C warning, drop counter, and quick ISO/shutter/profile pickers. *(Tip: On iOS Safari, tap Share → Add to Home Screen for a full-screen remote app.)*
- **Apple Watch Web UI:** `http://<laptop-or-phone-ip>:8088/watch`.
- **Apple Watch Shortcuts (Action Button / Complication / Siri):** Create a 2-action Shortcut (`Get Contents of URL` → `Show Result` or `Speak Text`) pointing to:
  - `http://<laptop-ip>:8088/watch/toggle-rec` — starts/stops host `.mkv` clip recording (when bridged via `pureview-tui`) or phone stream + blackout.
  - `http://<laptop-ip>:8088/watch/shutter` — fires shutter.
  - `http://<laptop-ip>:8088/watch/status` — returns compact one-line status (e.g., `LIVE [usb-studio 100M D:0] | 38.4C | 86%(USB) | 12 shots`).
  - `http://<laptop-ip>:8088/watch/blackout` — toggles OLED blackout.

### 6.2 Complete HTTP API Reference (`:8080` on phone / `:8088` via LAN bridge)
| Method & Path | Purpose |
|---|---|
| `GET /` | Desktop Web Studio HTML |
| `GET /remote` | Mobile portrait remote HTML |
| `GET /watch` | Apple Watch compact web remote HTML |
| `GET /api/preview.jpg` | Single live JPEG frame from viewfinder |
| `GET /api/status` | Full JSON: `settings` (incl. `videoStabilization`, `activePreset`), `eisSupported`, `tether`, `health`, `sensors`, `mediaCount`, upload stats |
| `GET /api/presets` | List all 7 unified multi-axis Recording Profiles + current `activePreset` |
| `POST /api/preset` | Apply a unified Recording Profile atomically (`{"preset": "security-night-close"}`) across camera, EIS, mono/torch, exposure/focus, tether, RAW offload, and OLED |
| `GET /api/sensors` | Dedicated live `RigSensorHub` JSON snapshot |
| `POST /api/sensors/config` | Configure triggers (`waveToShootEnabled`, `magneticTriggerEnabled`, `magneticThresholdUt`, `zeroAltitude`, `zeroMagneticBaseline`) |
| `POST /api/tether` | Configure/start/stop PV9S stream (`profile`, `videoStreaming`, `codec`, `width`, `height`, `fps`, `bitrateMbps`, `rawOffloadOnly`, `oledBlackout`) |
| `POST /api/capture` | Fire single-sensor shutter |
| `POST /api/launch-5cam` | Launch stock 5-camera engine (`com.hmdglobal.camera2`) with `.lri` interceptor armed |
| `POST /api/settings` | Patch `manualIso`, `manualExposureNs`, `manualFocusDiopters`, `videoStabilization`, `monochromeMode`, `torchEnabled`, `engineMode`, `lightPreset`, `format` |
| `GET /api/media` / `GET /media/<name>` | List and download captured `.dng` / `.jpg` files |
| `GET /api/probe` | Live Camera2 & Light ASIC vendor-tag reconnaissance JSON |

### 6.3 On-Device & Standalone Features
- **Bluetooth HID Shutter:** Any Bluetooth selfie/tripod shutter remote (mapped to `KEYCODE_VOLUME_UP`, `VOLUME_DOWN`, `CAMERA`, `ENTER`, `HEADSETHOOK`) fires the shutter with 400 ms debounce.
- **Standalone Wi-Fi Auto-Upload Receiver (`pureview-dng-receiver` / `pureview-lab dng-receiver`, native Rust):**
  ```bash
  nix run .#pureview-dng-receiver -- ./PureViewCaptures --port 9090
  ```
  Enter `http://<pc-ip>:9090/upload` in the phone's **Wi-Fi / BT** drawer to auto-push every DNG/JPEG over 5 GHz Wi-Fi without tethering (atomic `.part` writes, `YYYY-MM-DD/` date folders, built-in SHA-256 verification, optional `--token` Bearer auth).

---

## 7. Hardware Cinema Rig, Cooling & Untethered Field Capture

See [`../hardware/rig-openscad/BUILD_PLAN.md`](../hardware/rig-openscad/BUILD_PLAN.md) and [`../hardware/rig-openscad/pureview9_cage.scad`](../hardware/rig-openscad/pureview9_cage.scad) for the full parametric 3D-printed cinema cage featuring:
- Reversible rear thermal stack (`1.5 mm` silicone pad + `50×50×10 mm` aluminum heatsink + `40 mm` 5V Noctua fan) for **8–15 °C lower SoC/battery temperatures**.
- Captive **M.2 2230 NVMe + USB-C PD passthrough** dock bay + ergonomic power-bank side grip + dual forward-facing cold shoes (shotgun mic + LED light) + 52 mm/58 mm front filter/polarization-mask ring + Arca-Swiss tripod base.
- **Print material:** Print in **PETG / PETG-CF / ASA** (not PLA, which softens near warm batteries/heatsinks).

---

## 8. Troubleshooting & Quick Fixes

| Symptom | Cause | Fix |
|---|---|---|
| `adb devices` shows `unauthorized` | ADB daemon started as `root` (`sudo adb`) or RSA dialog not accepted | Run `sudo adb kill-server && adb start-server` as your **normal user**, unlock the phone, and tap **Allow**. |
| `iPhone /remote` doesn't load on `:8088` | NixOS firewall blocking TCP `8088` or wrong laptop IP | Check `ip a` for your Wi-Fi IP and open port `8088` (`networking.firewall.allowedTCPPorts = [ 8088 ]` or `sudo iptables -I nixos-fw -p tcp --dport 8088 -j ACCEPT`). |
| `localhost:8080` busy on laptop | Another local service (e.g., LLM server) uses `:8080` | Handled automatically! `pureview-tui` and `pureview-stream-rx` pick a free ephemeral local port and print it in the log. |
| `Empty HTTP response (EOF)` or immediate PV9S `EOF` over USB | Phone was asleep/locked or `au.pureview.appliance` wasn't running | `pureview-tui` and `pureview-stream-rx` now auto-wake & launch `au.pureview.appliance` over ADB; if PIN-locked, unlock the phone once. |
| Phone screen stays dark after closing TUI | OLED Blackout overlay active | Tap anywhere on the phone screen (or long-press) to wake, or press `B` in `pureview-tui`. |
| Want to return phone to factory state | Stage-1 user-0 changes active | Run `nix run .#pureview-restore` — restores all packages, radios, and default launcher without erasing photos. |
