# PureView 9 Camera OS (`AOP_sprout` / `beholder`)

Turn an end-of-life **Nokia 9 PureView** (Android 10, Snapdragon 845, 5× 12MP ZEISS sensors + Light Lux Capacitor ASIC) into a stripped-down, dedicated **Wi-Fi + Bluetooth Camera Appliance**.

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
