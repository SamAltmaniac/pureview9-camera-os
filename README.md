# PureView 9 Camera OS (`AOP_sprout` / `beholder`)

Turn an end-of-life **Nokia 9 PureView** (Android 10, Snapdragon 845, 5× 12MP ZEISS sensors + Light Lux Capacitor ASIC) into a stripped-down, dedicated **Wi-Fi + Bluetooth + USB-C Tethered & Untethered Computational Camera Rig**.

> **Master Plan & Hardware Rig:** See [`docs/ROADMAP_AND_ARCHITECTURE.md`](docs/ROADMAP_AND_ARCHITECTURE.md) for the full software/multi-camera roadmap and [`hardware/rig-openscad/BUILD_PLAN.md`](hardware/rig-openscad/BUILD_PLAN.md) for the 3D-printed cooled NVMe cinema cage BOM, concept render, and parametric OpenSCAD CAD.

---

## Architecture Overview

1. **Light ASIC & Camera2 Recon Toolkit (`tools/recon/`)**
   - `probe_light_hal.sh`: Non-destructive ADB probe for locked Android 10. Extracts `dumpsys media.camera -v 2` (all logical/physical Camera IDs, RAW stream sizes, and registered Camera2 Vendor Tags), system camera package metadata, and optional live 5-camera logcat capture traces.
   - `parse_camera_dump.py`: Parses the raw dump into `vendor_tags_report.md` and a runtime `light_vendor_profile.json` that the camera app loads dynamically from `/sdcard/PureViewAppliance/light_vendor_profile.json`.

2. **Stage-1 Locked-Bootloader Appliance Provisioner (`tools/appliance/`)**
   - `provision_appliance.sh`: Powers down the LTE cellular baseband and NFC while keeping **Wi-Fi + Bluetooth** active; strips ~45 background Google Mobile Services, telephony, browser, and telemetry packages for `user 0` (~2+ GB RAM freed for 240MP Light ASIC DNG fusion) while strictly protecting `com.hmdglobal.camera2`, Light services, and PureDisplay; installs **PureView 9 Camera OS** and sets it as the default `HOME` launcher (plus optional Device Owner Kiosk mode via `--kiosk`).
   - `restore_stock.sh`: One-command non-destructive rollback restoring stock packages and radio settings without wiping photos.

3. **Purpose-Built Camera Appliance App (`app/` — `au.pureview.appliance`)**
   - **Zero-Bloat Standalone APK (~1.5 MB):** Pure Android Camera2 / DngCreator / NIO stack—zero Google Play Services dependencies, boots straight into a pure-black 18:9 P-OLED landscape viewfinder as the OS `HOME` launcher.
   - **Three Shooting Pipelines:**
     - **5-CAM ASIC (Direct):** Injects discovered/profiled Light Lux Capacitor & Qualcomm Vendor Tags (`co.light.*`, `com.hmdglobal.*`, `org.codeaurora.qcamera3.*`) into `Camera2` RAW16 DNG + JPEG capture requests and logs HAL vendor result metadata.
     - **FAST PRO (Zero-Lag):** Instant single-sensor `Camera2` RAW16 DNG + JPEG capture with manual ISO, shutter speed, manual focus (diopters), EV compensation, burst (`3x`/`5x`), and built-in intervalometer timelapse.
     - **HYBRID 5-CAM (Hot-Folder):** Invokes the stock `com.hmdglobal.camera2` 5-camera engine while running a stabilized background `FileObserver` + poller on `/sdcard/DCIM/Camera` & `/sdcard/DCIM/PureView` to ingest finished 5-camera RAW DNGs, compute histograms, and wirelessly offload them automatically.
   - **Wi-Fi Photo Studio & Remote Viewfinder (`:8080`):** Browse to `http://<phone-ip>:8080` from any laptop/tablet/phone for a live remote viewfinder, remote shutter, remote ISO/shutter/ASIC controls, one-click RAW `.dng` downloads over 5 GHz 802.11ac Wi-Fi, and live HAL vendor-tag inspection.
   - **Wireless PC/NAS Auto-Upload (`tools/companion/pc_dng_receiver.py`):** Background WebDAV/HTTP `PUT` queue pushing every new `.dng` and `.jpg` straight to your computer or NAS.
   - **Bluetooth HID Remote Shutter:** Cross-keycode debounced support for Bluetooth tripod buttons and selfie remotes.

4. **Stage-2 Unlocked Bootloader / AOSP `priv-app` & GSI Build (`rom/stage2-aosp-privapp/`)**
   - Soong `Android.bp`, `privapp-permissions-pureview.xml`, minimal AOSP 10 (`VNDK 29`) `pureview_appliance.mk` product makefile, `init.aop.camera_perf.rc` Snapdragon 845 tuning, and `STAGE2_UNLOCK_AND_ROM_GUIDE.md` (including mandatory `/persist` 5-lens factory optical calibration backup instructions).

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
python3 ./tools/companion/pc_dng_receiver.py ./PureViewCaptures --port 9090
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

# Sci-Fi Always-On Studio Deck (Charmbracelet Bubble Tea TUI + RTX NVDEC monitor + MKV/Gyroflow + RAM RAW16 + Watch/iPhone bridge):
nix run .#pureview-tui -- --profile usb-studio --blackout --raw-offload \
  --remote-port 8088 --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# Headless CLI — Wired USB-C 3.1 Studio Mode (4K30 HEVC 100 Mbps):
nix run .#pureview-stream-rx -- --profile usb-studio --blackout --raw-offload \
  --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# Wired USB-C 1080p60 (80 Mbps HEVC) + virtual webcam /dev/video10 (requires hardware.pureview9.virtualWebcam.enable = true):
nix run .#pureview-stream-rx -- --profile usb-1080p60 --blackout --v4l2 /dev/video10

# Wireless 5 GHz Wi-Fi Mode (1080p30 HEVC 28 Mbps with adaptive bitrate + lossless RAW/Gyro + auto-reconnect):
nix run .#pureview-stream-rx -- --profile wifi-5g --host <phone-ip> --reconnect \
  --blackout --raw-offload --record ./StudioCaptures --raw-out ./StudioCaptures/raw

# Wireless Long-Range / Crowded RF Safe Mode (720p30 HEVC 10 Mbps adaptive down to 4 Mbps):
nix run .#pureview-stream-rx -- --profile wifi-safe --host <phone-ip> --reconnect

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


