#!/usr/bin/env bash
# ==============================================================================
# Nokia 9 PureView (AOP_sprout) — Stage-1 Camera Appliance Provisioner (Android 10)
# Works on LOCKED bootloader via USB Debugging (ADB). Completely reversible.
#
# What this does:
#   1. Locks radios to Wi-Fi + Bluetooth ONLY (powers down LTE baseband & NFC).
#   2. Strips GMS, Play Store, browsers, social/media bloat, telephony UI, and
#      HMD/Evenwell telemetry for user 0 (~2+ GB RAM freed for Light 5-cam DNG fusion),
#      while strictly preserving com.hmdglobal.camera2, Light ASIC services,
#      PureDisplay color management, Wi-Fi, Bluetooth, and MediaProvider.
#   3. Installs & grants privileged ADB permissions to PureView9 Camera Appliance
#      (au.pureview.appliance), sets it as the default HOME launcher, and optionally
#      enables Device Owner LockTask kiosk mode (--kiosk).
#
# Usage:
#   ./provision_appliance.sh --dry-run
#   ./provision_appliance.sh --apply [--apk path/to/app-debug.apk] [--kiosk]
# ==============================================================================
set -euo pipefail

MODE="dry-run"
APK_PATH=""
ENABLE_KIOSK=0
APP_PKG="au.pureview.appliance"
MAIN_ACTIVITY="${APP_PKG}/.ui.MainActivity"
ADMIN_RECEIVER="${APP_PKG}/.admin.ApplianceDeviceAdminReceiver"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      MODE="dry-run"
      shift
      ;;
    --apply)
      MODE="apply"
      shift
      ;;
    --apk)
      APK_PATH="$2"
      shift 2
      ;;
    --kiosk)
      ENABLE_KIOSK=1
      shift
      ;;
    -h|--help)
      sed -n '2,20p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown flag: $1" >&2
      exit 1
      ;;
  esac
done

run_adb() {
  if [[ "$MODE" == "dry-run" ]]; then
    echo "[DRY-RUN] adb $*"
  else
    adb "$@"
  fi
}

run_adb_opt() {
  if [[ "$MODE" == "dry-run" ]]; then
    echo "[DRY-RUN] adb $*"
  else
    if ! adb "$@"; then
      echo "    [WARN] Non-fatal Android 10 restriction on: adb $*" >&2
    fi
  fi
}

echo "[*] Mode: ${MODE^^}"
if [[ "$MODE" == "apply" ]]; then
  adb wait-for-device
  MODEL="$(adb shell getprop ro.product.model | tr -d '\r')"
  REL="$(adb shell getprop ro.build.version.release | tr -d '\r')"
  echo "[+] Target device: ${MODEL} (Android ${REL})"
fi

# ------------------------------------------------------------------------------
# 1. Install PureView9 Camera Appliance APK (if built or supplied)
# ------------------------------------------------------------------------------
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
DEFAULT_APK="${REPO_ROOT}/app/build/outputs/apk/debug/app-debug.apk"
CWD_APK="${PWD}/app/build/outputs/apk/debug/app-debug.apk"

if [[ -z "$APK_PATH" && -f "$DEFAULT_APK" ]]; then
  APK_PATH="$DEFAULT_APK"
elif [[ -z "$APK_PATH" && -f "$CWD_APK" ]]; then
  APK_PATH="$CWD_APK"
fi

if [[ -n "$APK_PATH" ]]; then
  echo "[*] 1/5 Installing PureView9 Camera Appliance APK: ${APK_PATH}"
  run_adb install -r -g "$APK_PATH"
else
  echo "[i] 1/5 No APK specified/found yet; skipping APK install step."
fi

# ------------------------------------------------------------------------------
# 2. Radio Lockdown: Power down Cellular / NFC, keep Wi-Fi & Bluetooth active
# ------------------------------------------------------------------------------
echo "[*] 2/5 Configuring radios for Wi-Fi + Bluetooth only (disabling cellular modem & NFC)..."
run_adb_opt shell settings put global airplane_mode_radios "cell,nfc,wimax"
run_adb_opt shell settings put global airplane_mode_toggleable_radios "wifi,bluetooth"
run_adb_opt shell settings put global airplane_mode_on 1
run_adb_opt shell cmd connectivity airplane-mode enable >/dev/null 2>&1 || true
run_adb_opt shell am broadcast -a android.intent.action.AIRPLANE_MODE --ez state true >/dev/null 2>&1 || true
run_adb_opt shell svc wifi enable
run_adb_opt shell svc bluetooth enable
# Keep Wi-Fi awake continuously when tethered / serving RAW DNGs
run_adb_opt shell settings put global wifi_sleep_policy 2
run_adb_opt shell settings put global ble_scan_always_enabled 0
run_adb_opt shell settings put global wifi_scan_always_enabled 0

# ------------------------------------------------------------------------------
# 3. Safe Debloat List for Nokia 9 PureView (Android One / Android 10)
#    CRITICAL: DO NOT REMOVE com.hmdglobal.camera2, Light services, PureDisplay,
#    MediaProvider, DocumentsUI, Settings, SystemUI, Bluetooth, or Wi-Fi stacks!
# ------------------------------------------------------------------------------
echo "[*] 3/5 Stripping background bloatware, GMS, and telephony apps for user 0..."

BLOAT_PACKAGES=(
  # Google Mobile Services & Background Cloud Sync (major RAM/CPU hogs)
  com.google.android.gms
  com.google.android.gsf
  com.android.vending
  com.google.android.googlequicksearchbox
  com.google.android.apps.wellbeing
  com.google.android.marvin.talkback
  com.google.android.tts
  com.google.android.feedback
  com.google.android.partnersetup
  com.google.android.printservice.recommendation
  com.google.android.syncadapters.calendar
  com.google.android.syncadapters.contacts
  com.google.android.backuptransport
  com.google.android.onetimeinitializer
  com.google.android.configupdater
  com.google.ar.core

  # Preloaded Google Consumer Apps
  com.android.chrome
  com.google.android.youtube
  com.google.android.gm
  com.google.android.apps.maps
  com.google.android.apps.tachyon
  com.google.android.apps.docs
  com.google.android.videos
  com.google.android.music
  com.google.android.apps.youtube.music
  com.google.android.calendar
  com.google.android.contacts
  com.google.android.keep
  com.google.android.apps.nbu.files
  com.google.android.apps.restore
  com.google.android.apps.turbo

  # Telephony / Carrier / SMS / Dialer UI (not needed on Wi-Fi/BT camera)
  com.google.android.dialer
  com.google.android.apps.messaging
  com.google.android.ims
  com.android.carrierdefaultapp
  com.android.stk
  com.android.cellbroadcastreceiver
  com.google.android.cellbroadcastreceiver
  com.qualcomm.qti.uceShimService

  # HMD / FIH / Evenwell Telemetry & Retail Demo Bloat (safe-to-remove subset)
  com.hmdglobal.support
  com.evenwell.nps
  com.evenwell.AprUploadService
  com.evenwell.DbgCfgTool
  com.evenwell.custmanager
  com.evenwell.CPClient
  com.evenwell.DeviceMonitorControl
  com.evenwell.PowerMonitor
  com.evenwell.retaildemoapp
  com.evenwell.stbmonitor
  com.evenwell.autoregistration
)

PROTECTED_REGEX="^(com\.hmdglobal\.camera2(\..*)?|com\.hmdglobal\.app\.camera|co\.light\..*|com\.evenwell\.whitebalance(\..*)?|com\.qti\.service\.colorservice|com\.android\.providers\.media|com\.android\.bluetooth|com\.android\.settings|com\.android\.systemui)$"

for pkg in "${BLOAT_PACKAGES[@]}"; do
  if [[ "$pkg" =~ $PROTECTED_REGEX ]]; then
    echo "    [PROTECTED] Skipping critical package: $pkg"
    continue
  fi
  if [[ "$MODE" == "dry-run" ]]; then
    echo "    [DRY-RUN] Would disable & uninstall --user 0: $pkg"
  else
    if adb shell pm path "$pkg" >/dev/null 2>&1; then
      echo "    -> Stripping $pkg"
      adb shell pm disable-user --user 0 "$pkg" >/dev/null 2>&1 || true
      adb shell pm uninstall -k --user 0 "$pkg" >/dev/null 2>&1 || true
    fi
  fi
done

# ------------------------------------------------------------------------------
# 4. OS & Thermal/Memory Tuning for 5-Camera Light ASIC DNG Fusion
# ------------------------------------------------------------------------------
echo "[*] 4/5 Applying UI latency, thermal headroom, and camera memory optimizations..."
run_adb_opt shell settings put global window_animation_scale 0.0
run_adb_opt shell settings put global transition_animation_scale 0.0
run_adb_opt shell settings put global animator_duration_scale 0.0
run_adb_opt shell settings put secure camera_double_tap_power_gesture_disabled 0
run_adb_opt shell settings put system screen_off_timeout 300000

# Whitelist both our custom Camera Appliance and the stock Light 5-cam engine from Doze battery throttling
run_adb_opt shell dumpsys deviceidle whitelist "+${APP_PKG}"
run_adb_opt shell dumpsys deviceidle whitelist "+com.hmdglobal.camera2"

# ------------------------------------------------------------------------------
# 5. Permissions, Default HOME Launcher & Optional LockTask Kiosk Mode
# ------------------------------------------------------------------------------
echo "[*] 5/5 Granting appliance permissions & setting ${MAIN_ACTIVITY} as HOME launcher..."
for perm in \
  android.permission.CAMERA \
  android.permission.RECORD_AUDIO \
  android.permission.READ_EXTERNAL_STORAGE \
  android.permission.WRITE_EXTERNAL_STORAGE \
  android.permission.ACCESS_FINE_LOCATION \
  android.permission.ACCESS_COARSE_LOCATION \
  android.permission.WRITE_SECURE_SETTINGS; do
  run_adb_opt shell pm grant "$APP_PKG" "$perm" >/dev/null 2>&1 || true
done

# Ensure external PureView config/ingest directories exist on Android 10
run_adb_opt shell mkdir -p /sdcard/PureViewAppliance /sdcard/DCIM/PureView /sdcard/DCIM/Camera

# Set PureView9 Camera Appliance as the default HOME launcher
run_adb_opt shell cmd package set-home-activity "$MAIN_ACTIVITY"

if [[ "$ENABLE_KIOSK" -eq 1 ]]; then
  echo "[*] Enabling Device Owner Kiosk mode (${ADMIN_RECEIVER})..."
  echo "    (Note: Android requires zero Google/work accounts signed in under Settings -> Accounts first.)"
  run_adb shell dpm set-device-owner "$ADMIN_RECEIVER" || \
    echo "[WARN] Could not set Device Owner (remove any signed-in accounts in Settings -> Accounts first)."
fi

echo ""
echo "[+] Provisioning complete (${MODE})."
if [[ "$MODE" == "dry-run" ]]; then
  echo "    Re-run with '--apply' once your Nokia 9 PureView is connected with USB Debugging enabled."
else
  echo "    Launching PureView9 Camera Appliance..."
  adb shell am start -n "$MAIN_ACTIVITY" || true
fi
