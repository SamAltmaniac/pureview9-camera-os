# Stage 2 (Phase B): Bootloader Unlock (`OSTRemote 3`), `/persist` & `/dev/mtd0` Backups, and Rooted Light ASIC Control

Only move to Stage 2 if you want root-gated capabilities that SELinux blocks in Stage 1:
- **Direct `/vendor/bin/lcc` & Light ASIC I2C (`i2c-5 @ 0x10`)** — native 4K/1080p filterless monochrome live video via the ASIC's IDI MUX (~2.5–3× brighter low-light video) and direct synchronized multi-sensor RAW bursts (`co.light.burst_count`/`burst_fps`).
- **`/system/priv-app` platform privileges** or custom `/system` builds.

---

## 1. Critical Rule #1: Back Up `/persist`, `boot`, & `/dev/mtd0` Immediately After Root
Every **Nokia 9 PureView (`AOP_sprout` / `beholder`)** had its five 12MP ZEISS lenses individually calibrated on an optical rig at the FIH factory. Those geometric stereo-alignment and per-sensor color matrices live in **`persist`** (and `elabel`/`systeminfo`/`lightcal`) — **not** in generic firmware zips. Likewise, the Light Lux Capacitor ASIC firmware lives in external SPI NOR flash (**`/dev/mtd0`**).

As soon as you obtain root, back up all critical partitions offline to your laptop before changing anything else:

```bash
mkdir -p ./local_dumps/stage2_backups

# 1. Irreplaceable factory 5-lens optical calibration & active boot images:
adb shell "su -c 'dd if=/dev/block/bootdevice/by-name/persist of=/sdcard/persist_backup.img'"
adb shell "su -c 'dd if=/dev/block/bootdevice/by-name/boot_a  of=/sdcard/boot_a_backup.img'"
adb shell "su -c 'dd if=/dev/block/bootdevice/by-name/boot_b  of=/sdcard/boot_b_backup.img'"
adb pull /sdcard/persist_backup.img ./local_dumps/stage2_backups/persist_DO_NOT_LOSE.img
adb pull /sdcard/boot_a_backup.img  ./local_dumps/stage2_backups/boot_a_stock.img
adb pull /sdcard/boot_b_backup.img  ./local_dumps/stage2_backups/boot_b_stock.img

# 2. Full Light ASIC SPI NOR flash (/dev/mtd0) — switch SPI mux to Snapdragon briefly to dump:
adb shell "su -c 'echo qcom > /sys/devices/platform/soc/soc:spi_switch/control/mode && dd if=/dev/mtd0 of=/sdcard/light_asic_mtd0_backup.bin && echo asic > /sys/devices/platform/soc/soc:spi_switch/control/mode'"
adb pull /sdcard/light_asic_mtd0_backup.bin ./local_dumps/stage2_backups/light_asic_mtd0_DO_NOT_LOSE.bin
```

**Never** erase or overwrite `persist` or `vendor_a`/`vendor_b`. Leaving stock Android 10 `/vendor` untouched preserves the Light Lux Capacitor ASIC firmware, Qualcomm CamX/CHI nodes, and Hexagon DSP/GPU fusion libraries.

---

## 2. Bootloader Unlock on `AOP_sprout` (`00WW_5_25Y`, Android 10)
- **FIH Codename:** `AOP` (`AOP_sprout`) | **Internal Codename:** `beholder` | **Security Version:** `0x0008`
- **Supported Models:** `TA-1082`, `TA-1087`, `TA-1094`
- **What Does NOT Work:** Official HMD unlock (never released for Nokia 9) and old `MD5` / `fastboot oem key` / `CERT_TIMECOUNT` tricks (blocked by FIH `0x0008` security).
- **Current Working Community Tool:** **Hikari Calyx Tech `OSTRemote 3`** (replaced the deprecated Windows-only `HCTSW Care UU4` batch scripts).
  - Portal: `https://www.hikaricalyx.com/request-bootloader-unlock/` (and Step 3/4 instructions at `https://www.hikaricalyx.com/request-bootloader-unlock-d/`).
  - Ships a **native Linux x86_64 binary** (`ostremote3-linux-x86_64`) on GitHub.
  - **NixOS Note:** Run the prebuilt binary via `steam-run ./ostremote3-linux-x86_64` (or enable `programs.nix-ld.enable = true`). Our NixOS `hardware.pureview9` module already installs the required FIH (`0489`), HMD (`2e04`), Google (`18d1`), and Qualcomm (`05c6`) udev rules.
  - **Flow:**
    1. Submit your phone's Product Serial Number (`adb get-serialno`) + email on the portal to authorize your PSN.
    2. Download `ostremote3-linux-x86_64`, switch login mode to **Offline Mode**, change `Single Flash Mode` to **`Bootloader Unlock`**, and follow prompts with the phone in Fastboot / Download mode (`adb reboot bootloader`).
    3. Unlocking wipes `/data` (factory reset); re-enable USB Debugging afterward.
- **Verified `00WW_5_25Y` (Android 10) Notes & Critical Warnings:**
  - **Good news on `5xxx` (Android 10):** Unlike early Android 9 (`4xxx`) builds, Android 10 `5xxx` bootloaders do **not** suffer from `"Flashing is not rooted for fused device"` once unlocked.
  - **⚠️ Use USB 2.0 (NOT USB 3.1!) for Fastboot / Unlocking:** Hikari Calyx explicitly warns against flashing the Nokia 9 over a USB 3.1 port due to controller drops. Connect through a **USB 2.0 port or a cheap USB 2.0 hub** during unlock & fastboot operations.
  - **⚠️ Magisk Version on FIH Android 10 (`msm-4.9`):** Start with **Magisk v24.3 → manual upgrade to v25.2** (newer Magisk `26.x+` boot patchers have known mount-path incompatibilities on FIH Android 10 slot layouts).
  - **⚠️ FIH A/B Bootloader Quirk:** FIH's `abl` bootloader immediately falls back to Download/Fastboot mode if `boot`, `system`, or `vendor` on the active slot (`a` or `b`) is empty/unformatted. Keep a stock `AOP-5xxx` firmware backup handy.
  - **Fallback (Emergency Unbrick Only):** Qualcomm EDL 9008 (`bkerler/edl` + motherboard test-point shorting) requires glass-back removal and carries significantly higher hardware/brick risk than `OSTRemote 3`.

---

## 3. Phase B Risk Tiers & Recommended Stop-Point

| Tier | Scope | Risk | Unlocks |
|---|---|---|---|
| **B1** | Bootloader unlock (`OSTRemote 3`, USB 2.0) | Moderate | Factory wipe + unlocked fastboot |
| **B2 *(Sweet Spot)*** | Magisk root + `/persist` & `mtd0` backup + `/vendor/bin/lcc` + systemless `priv-app` | **Low** | Native 4K/1080p filterless mono live video (IDI MUX), direct `lcc` `.lri`, synchronized multi-sensor RAW bursts (`co.light.burst_count`) |
| **B3** | Sustained high-power multi-sensor bursts | Moderate (thermal) | Monitor `INA231` (`0x40`) + die temps; use rear heatsink/fan rig |
| **B4** | Custom patched Light ASIC FW on `/dev/mtd0` | **High** | Continuous multi-sensor video (`hal_axi2mipi`); recoverable via `spi_switch` only if full `mtd0` backed up & offset `0x70000` respected |

---

## 4. Two Stage-2 Deployment Options

### Option 2A (Recommended): Rooted Stock Android 10 + Systemless `priv-app` Module
Keeps 100% compatibility with `com.hmdglobal.camera2` and every Light framework library while promoting **PureView 9 Camera OS** (`au.pureview.appliance`) to `/system/priv-app` and applying `init.aop.camera_perf.rc`:
1. Package `app/build/outputs/apk/debug/app-debug.apk` and `privapp-permissions-pureview.xml` into a Magisk module mounted at `/system/priv-app/PureViewAppliance/` and `/system/etc/permissions/privapp-permissions-pureview.xml`.
2. Drop `init.aop.camera_perf.rc` commands into the module's `service.sh` to power down `ril-daemon` and tune `sdm845` CPU/VM parameters on boot.

### Option 2B: Minimal AOSP 10 (`android-10.0.0_r47` / VNDK 29) Treble GSI `system.img`
If you want a freshly compiled AOSP `system.img` with zero Google or telephony code compiled in:
1. Match **Android 10 (VNDK 29)** so the system image matches `AOP_sprout`'s stock Android 10 `/vendor` HIDL interfaces cleanly.
2. Copy `app/build/outputs/apk/debug/app-debug.apk` to `packages/apps/PureViewAppliance/PureView9CameraAppliance.apk` alongside `Android.bp`, `privapp-permissions-pureview.xml`, `pureview_appliance.mk`, and `init.aop.camera_perf.rc`.
3. Build `system.img` (`lunch pureview_aop_camera-userdebug && m systemimage`) and flash onto the inactive slot via `fastboot flash system_b system.img` to test safely while keeping stock `system_a` intact as an instant fallback (`fastboot --set-active=a`).
