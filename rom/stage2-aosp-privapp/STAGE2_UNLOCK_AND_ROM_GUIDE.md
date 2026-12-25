# Stage 2: Bootloader Unlock (`UU4`), `/persist` Calibration Backup & Custom System Build

Only move to Stage 2 if **Stage 1** (`tools/recon/probe_light_hal.sh` + `tools/appliance/provision_appliance.sh`) reveals that a specific Light Lux Capacitor vendor tag or Binder interface you want to control directly requires `/system/priv-app` platform privileges, or if you want a custom-flashed `/system` image.

---

## 1. Critical Rule #1: Back Up `/persist` Immediately After Unlocking / Root
Every **Nokia 9 PureView (`AOP_sprout` / `beholder`)** had its five 12MP ZEISS lenses individually calibrated on an optical rig at the FIH factory. Those geometric stereo-alignment and per-sensor color matrices live in the device's **`persist`** (and `elabel`/`systeminfo`) partitions—**not** in generic firmware zips.

As soon as you obtain root (e.g., temporary `fastboot boot` of a Magisk-patched `boot.img`), back up those partitions offline before touching `system_a` / `system_b`:

```bash
adb shell "su -c 'dd if=/dev/block/bootdevice/by-name/persist of=/sdcard/persist_backup.img'"
adb pull /sdcard/persist_backup.img ./local_dumps/persist_backup_DO_NOT_LOSE.img
```

**Never** erase or overwrite `persist` or `vendor_a`/`vendor_b`. Leaving the stock Android 10 `vendor` partition untouched preserves the Light Lux Capacitor ASIC firmware, Qualcomm CamX/CHI nodes, and Hexagon DSP/GPU fusion libraries.

---

## 2. Bootloader Unlock Status on `AOP_sprout` (Android 10)
- **FIH Codename:** `AOP` (`AOP_sprout`) | **Internal Codename:** `beholder` | **Security Version:** `8`
- **Supported Models:** `TA-1082`, `TA-1087`, `TA-1094`
- **Community Unlock Tool:** Hikari Calyx's **`HCTSW Care UU4`** (Unlock Utility 4 for 2017–2019 FIH Nokia devices).
- **FIH A/B Bootloader Quirk:** FIH's `abl` bootloader immediately falls back to Download/Fastboot mode if `boot`, `system`, or `vendor` on the active slot (`a` or `b`) is empty/unformatted. Always flash to a known slot and keep a stock Android 10 `AOP-5xxx` OTA/firmware backup handy.
- **Magisk Note (if rooting stock Android 10):** FIH Nokia devices on Android 10 require **Magisk v24.3 -> manual upgrade to v25.2** (newer Magisk 26+ boot patchers have known mount-path incompatibilities with FIH's slot layout unless patched manually).

---

## 3. Two Stage-2 Deployment Options

### Option 2A (Recommended if Unlocking): Rooted Stock Android 10 + Systemless `priv-app` Module
Keeps 100% compatibility with `com.hmdglobal.camera2` and every Light framework library while promoting **PureView 9 Camera OS** (`au.pureview.appliance`) to `/system/priv-app` and applying `init.aop.camera_perf.rc`:
1. Package `app/build/outputs/apk/debug/app-debug.apk` and `privapp-permissions-pureview.xml` into a simple Magisk module mounted at `/system/priv-app/PureViewAppliance/` and `/system/etc/permissions/privapp-permissions-pureview.xml`.
2. Drop `init.aop.camera_perf.rc` commands into the module's `service.sh` to power down `ril-daemon` and tune `sdm845` CPU/VM parameters on boot.

### Option 2B: Minimal AOSP 10 (`android-10.0.0_r47` / VNDK 29) Treble GSI `system.img`
If you want a freshly compiled AOSP `system.img` with zero Google or telephony code compiled in:
1. Match **Android 10 (VNDK 29)** so the system image matches `AOP_sprout`'s stock Android 10 `/vendor` HIDL interfaces cleanly.
2. Copy `app/build/outputs/apk/debug/app-debug.apk` to `packages/apps/PureViewAppliance/PureView9CameraAppliance.apk` alongside `Android.bp`, `privapp-permissions-pureview.xml`, `pureview_appliance.mk`, and `init.aop.camera_perf.rc`.
3. Build `system.img` (`lunch pureview_aop_camera-userdebug && m systemimage`) and flash onto the inactive slot via `fastboot flash system_b system.img` to test safely while keeping stock `system_a` intact as an instant fallback (`fastboot --set-active=a`).
