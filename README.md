# PureView 9 Camera OS (`AOP_sprout` / `beholder`)

Turn an end-of-life **Nokia 9 PureView** (Android 10, Snapdragon 845, 5× 12MP ZEISS sensors + Light Lux Capacitor ASIC) into a stripped-down, dedicated **Wi-Fi + Bluetooth + USB-C Tethered & Untethered Computational Camera & 3D Scanner Rig**.

### Documentation Index
* **[Complete User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — Full manual covering every feature, CLI tool, TUI hotkey, 5-camera `.lri` interception/unpacking, 3D scanner & Hall-effect magnetometer workflows, Apple Watch / iPhone remotes, HTTP API reference, and troubleshooting.
* **[Hardware & Firmware Discoveries (`docs/HARDWARE_AND_FIRMWARE_DISCOVERIES.md`)](docs/HARDWARE_AND_FIRMWARE_DISCOVERIES.md)** — Verified findings from our real Nokia 9 PureView: Light ASIC Cortex-R4 firmware (`asic_fw_fl5.bin`), dual-CSIPHY bus, exact 25.80 mm 5-lens 3D geometry, Camera2 vendor tags, and all 9 non-privileged sensors.
* **[Master Roadmap & Architecture (`docs/ROADMAP_AND_ARCHITECTURE.md`)](docs/ROADMAP_AND_ARCHITECTURE.md)** — Phase A–D engineering roadmap (RTX 2000 GPU lab, Stage-2 root/ASIC video, untethered NVMe capture, cinema rig).
* **[3D-Printed Cinema Rig Build Plan (`hardware/rig-openscad/BUILD_PLAN.md`)](hardware/rig-openscad/BUILD_PLAN.md)** — Parametric OpenSCAD cage (`pureview9_cage.scad`), thermal cooling stack, BOM, concept render, and print settings.
* **[Stage-2 Root & Priv-App Guide (`rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md`)](rom/stage2-aosp-privapp/STAGE2_UNLOCK_AND_ROM_GUIDE.md)** — Optional bootloader unlock, mandatory `/persist` & `/dev/mtd0` backups, and Magisk `priv-app` install.

---

## Architecture Overview

1. **Light ASIC & Camera2 Recon Toolkit (`tools/recon/`)**
   - `probe_light_hal.sh`: Non-destructive ADB probe for locked Android 10. Extracts `dumpsys media.camera -v 2` (all logical/physical Camera IDs, RAW stream sizes, and registered Camera2 Vendor Tags), system camera package metadata, and live 5-camera logcat capture traces.
   - `parse_camera_dump.py`: Parses the raw dump into `vendor_tags_report.md` and a runtime `light_vendor_profile.json` loaded dynamically by the phone app.

2. **Stage-1 Locked-Bootloader Appliance Provisioner (`tools/appliance/`)**
   - `provision_appliance.sh`: Powers down cellular baseband & NFC while keeping **Wi-Fi + Bluetooth** active; strips ~45 background GMS, telephony, browser, and Evenwell telemetry packages for `user 0` while strictly protecting `com.hmdglobal.camera2*`, Light processing services, and PureDisplay; installs **PureView 9 Camera OS** and sets it as the default `HOME` launcher.
   - `restore_stock.sh`: One-command non-destructive rollback restoring stock packages and radio settings without wiping photos.

3. **Purpose-Built Camera & 3D-Scanner Appliance App (`app/` — `au.pureview.appliance`)**
   - **Zero-Bloat Standalone APK (~1.5 MB):** Pure Android Camera2 / MediaCodec / DngCreator / NIO stack — boots straight into a pure-black 18:9 P-OLED landscape viewfinder as the OS `HOME` launcher.
   - **Tethered Sensor-Head (`PV9S` `:9095`) & Live `.lri` Interceptor:** Streams 4K30 100 Mbps HEVC (USB-C) or adaptive 5 GHz Wi-Fi video, 200 Hz Gyroflow IMU, zero-storage RAM RAW16 `.dng`, and intercepts transient 72–120 MB **5-camera `.lri`** raw containers before stock software deletes them (~0 B left on phone).
   - **Full 9-Sensor 3D-Scanner Hub (`RigSensorHub.kt`):** Wires `icm4x6xx` 9-DOF quaternion/pitch/roll/heading + hardware tripod lock (`stationary_detect`), `bosch_bmm150` calibrated + uncalibrated **3D Hall-effect magnetometer** (magnetic shutter lever & 6-slot clip-on filter ID), `bosch_bmp285` barometer (`ΔALT` ~10 cm), and `cm36686` Lux/EV100 + wave-to-shoot proximity trigger. Automatically stamps `.pose.json` sidecars onto every `.dng` and `.lri`.
   - **Embedded Studio & Remotes (`:8080`, bridged on `:8088`):** Desktop Web Studio (`/`), mobile portrait remote (`/remote`), Apple Watch UI (`/watch`), Apple Watch Shortcuts (`/watch/toggle-rec`, `/watch/shutter`, `/watch/status`, `/watch/blackout`), and full sensor/camera JSON REST API.
   - **Bluetooth HID Remote Shutter & Standalone Wi-Fi DNG Auto-Upload (`pureview-dng-receiver`).**

4. **NixOS RTX 2000 Unified Rust + `wgpu` + `ratatui` Studio Suite (`tools/pureview-lab/`)**
   - **`pureview-tui` (`pureview-lab tui`):** Always-on native Rust Ratatui cyberpunk sci-fi telemetry deck (responsive XMonad tiling, live 5-node optical array, 3-row throughput oscilloscope, live 9-DOF/baro/Lux/Hall telemetry, NVDEC `mpv` monitor, keyframe-aligned `.mkv` + `.gcsv` recording, `.pose.json` sidecars, pure-Rust LAN Watch/iPhone reverse proxy).
   - **`pureview-stream-rx` & `pureview-dng-receiver`:** Headless PV9S studio receiver and multi-threaded Wi-Fi HTTP/WebDAV DNG/JPEG upload daemon (with built-in SHA-256 & NixOS systemd support) compiled into the exact same single Rust binary.
    - **`pureview-lri-inspect`, `pureview-lri-unpack`, `pureview-lri-3d`, `pureview-scan-merge`, `pureview-lri-superres`, `pureview-lri-hdr`, `pureview-lri-bokeh`, `pureview-lri-filters`, `pureview-stabilize`, `pureview-live-stab`:** All 13 host studio & Phase A computational photography tools live inside the same **100% free native Rust + `wgpu` (Vulkan Compute) + `rayon`** binary — 5-cam `.lri` DNG unpacking, RTX Vulkan 3D scanning (`1.64s`), IMU-seeded multi-station ICP + 3DGS `transforms.json`, 27–48 MP 3-mono Drizzle super-res + 16-bit DNG/TIFF/32-bit PFM, single-shot HDR / multi-shot astro stacking, 25 mm virtual-aperture bokeh + 3D normal relighting, Stokes polarization / NDVI filter lab, and 200 Hz gyro stabilization (`21.4 fps` 4K30).

5. **Stage-2 Unlocked Bootloader / AOSP `priv-app` & Parametric 3D Rig (`rom/stage2-aosp-privapp/`, `hardware/rig-openscad/`)**
   - Soong `Android.bp`, `privapp-permissions-pureview.xml`, minimal AOSP 10 (`VNDK 29`) product makefile, Snapdragon 845 tuning, and parametric OpenSCAD cooled NVMe cinema cage.

---

## Quick Start (Locked Bootloader — Stock Android 10)

### 1. Build the APK
```bash
gradle testDebugUnitTest assembleDebug
# Output APK: app/build/outputs/apk/debug/app-debug.apk
```

### 2. Probe Your Phone's Light ASIC & Camera2 Vendor Tags
Enable **Developer Options -> USB Debugging** on the Nokia 9 PureView, plug it in over USB, and run:
```bash
./tools/recon/probe_light_hal.sh --trace-capture
# Push the generated vendor-tag profile onto the phone:
adb push local_dumps/recon_*/light_vendor_profile.json /sdcard/PureViewAppliance/light_vendor_profile.json
```

### 3. Strip Stock Android 10 into the Dedicated Camera Appliance
Preview changes first with `--dry-run`, then apply:
```bash
./tools/appliance/provision_appliance.sh --dry-run
./tools/appliance/provision_appliance.sh --apply
# Optional true LockTask Kiosk (remove signed-in Google accounts in Settings -> Accounts first):
./tools/appliance/provision_appliance.sh --apply --kiosk
```

### 4. Start Wireless DNG Auto-Receive on Your Computer (Optional)
```bash
nix run .#pureview-dng-receiver -- ./PureViewCaptures --port 9090
```
Enter the printed `http://<pc-ip>:9090/upload` URL in the phone's **Wi-Fi / BT** drawer and tap **Save & Enable Sync**.

---

## NixOS Setup (Flake, Overlay & NixOS Module)

This repository includes a Nix flake ([`flake.nix`](flake.nix)), overlay (`overlays.default`), and NixOS module (`nixosModules.default`) so all host tools, Android SDK/Gradle build dependencies, and USB udev rules work declaratively on NixOS.

### 1. Enable Nokia 9 PureView USB / ADB / Fastboot Permissions in NixOS
Add this flake as an input in your system `/etc/nixos/flake.nix` and import `nixosModules.default`:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    pureview9.url = "path:/path/to/pureview9-camera-os";
  };

  outputs = { self, nixpkgs, pureview9, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        ./configuration.nix
        pureview9.nixosModules.default
        ({
          # Adds udev rules for FIH/Nokia (0489), HMD (2e04), Nokia (0421),
          # Google/AOSP (18d1), and Qualcomm EDL (05c6), plus android-udev-rules
          # and installs pureview9-tools (pureview-* + adb/fastboot).
          hardware.pureview9 = {
            enable = true;
            users = [ "youruser" ];
            # Optional: expose /dev/video10 virtual webcam for OBS / OpenCV
            virtualWebcam.enable = true;
          };

          # Optional: run the wireless DNG auto-upload receiver as a systemd service
          services.pureview9-dng-receiver = {
            enable = true;
            outputDir = "/var/lib/pureview9-captures";
            port = 9090;
            openFirewall = true;
            # tokenFile = "/run/secrets/pureview9-token";
          };
        })
      ];
    };
  };
}
```

Or use the overlay directly via `nixpkgs.overlays = [ pureview9.overlays.default ];` to get `pkgs.pureview9-tools`, `pkgs.pureview9-udev-rules`, and individual `pkgs.pureview-*` packages.

### 2. Enter a DevShell or Run Tools Directly
```bash
# Lightweight host shell (100% free software: adb, fastboot, mpv, ffmpeg, python3, jadx, apktool, exiftool, pureview-* CLIs)
nix develop

# Or run any tool directly without entering a shell:
nix run .#pureview-probe -- --trace-capture
nix run .#pureview-provision -- --dry-run
nix run .#pureview-provision -- --apply
nix run .#pureview-dng-receiver -- ./PureViewCaptures --port 9090
nix run .#pureview-restore

# Sci-Fi Always-On Studio Deck — using Unified Recording Profiles (--preset):
# Presets: cinema-4k-gyro | webcam-1080p60-eis | handheld-wifi-eis | scanner-5cam-3d | monochrome-raw-studio | lowlight-longrange | security-night-close | lowlight-close-stealth
nix run .#pureview-tui -- --preset cinema-4k-gyro \
  --remote-port 8088 --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# Post-Shoot Auto-Stabilizer (100% Free Rust + wgpu RTX Vulkan 200 Hz .gcsv Warp + NVENC + Factory Nokia 9 Lens Profile):
nix run .#pureview-stabilize -- ./StudioCaptures/PV9_*.mkv --horizon-lock

# Real-Time RTX 2000 Vulkan Live Gyro Stabilizer (live PV9S -> stabilized /dev/video10 webcam or mpv):
nix run .#pureview-live-stab -- --adb --v4l2 /dev/video10 --horizon-lock --preview

# Inspect & unpack a captured 5-camera Light .lri into 5× 16-bit DNGs, contact sheet & calibration.json (Native Rust+Rayon):
nix run .#pureview-lri-inspect -- ./StudioCaptures/raw/PV9_5CAM_*.lri
nix run .#pureview-lri-unpack -- ./StudioCaptures/raw/PV9_5CAM_*.lri --save-npz

# 5-Camera Metric Depth, Binary .PLY 3D Point Cloud & L-RGB Fusion (100% Free Rust + wgpu RTX Vulkan GPU / Rayon CPU):
nix run .#pureview-lri-3d -- ./StudioCaptures/raw/PV9_5CAM_*.lri --stereo-width 1200 --planes 96

# Headless CLI — Wired USB-C 1080p60 Live Webcam with In-Camera EIS (/dev/video10):
nix run .#pureview-stream-rx -- --preset webcam-1080p60-eis --v4l2 /dev/video10

# Headless CLI — Wireless 5 GHz Handheld with In-Camera EIS & auto-reconnect:
nix run .#pureview-stream-rx -- --preset handheld-wifi-eis --host <phone-ip> --reconnect \
  --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# Full Android APK build shell (JDK 17, Gradle, Android SDK 34, NixOS-patched aapt2 override):
nix develop .#android-build
gradle testDebugUnitTest assembleDebug
```

### 3. Apple Watch & Another Phone Remote Control
Every page and plain-text Shortcut endpoint is served directly from the phone on `:8080` (or bridged over LAN via NixOS with `--remote-port 8088` even when the Nokia 9 PureView is USB-C tethered with Wi-Fi off):

- **Control from another phone (iPhone / Android):** Open `http://<phone-or-laptop-ip>:8080/remote` (portrait mobile UI with **START/STOP REC**, **SHUTTER**, **OLED Blackout**, toggleable live preview, battery %, thermal °C warnings, drops, and ISO/shutter/profile selectors — can be added to Home Screen on iOS Safari).
- **Apple Watch Web Remote:** Open `http://<phone-or-laptop-ip>:8080/watch`.
- **Apple Watch Shortcuts (Action Button / Watch Face Complication / Siri):** Create a 2-action Shortcut (`Get Contents of URL` -> `Show Result` or `Speak Text`) pointing to:
  - `http://<ip>:8080/watch/toggle-rec` (starts/stops stream + OLED blackout)
  - `http://<ip>:8080/watch/shutter` (fires shutter)
  - `http://<ip>:8080/watch/status` (returns e.g. `LIVE [usb-studio 100M D:0] | 38.4C | 86%(USB) | 12 shots`)
  - `http://<ip>:8080/watch/blackout` (toggles OLED blackout)


