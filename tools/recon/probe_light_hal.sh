#!/usr/bin/env bash
# ==============================================================================
# Nokia 9 PureView (AOP_sprout / beholder) — Non-Destructive Light ASIC & HAL Probe
# Works on locked bootloader / unrooted stock Android 10 via standard USB Debugging.
#
# Usage:
#   ./probe_light_hal.sh [--out DIR] [--pull-stock-camera] [--trace-capture]
# ==============================================================================
set -euo pipefail

OUT_DIR="local_dumps/recon_$(date +%Y%m%d_%H%M%S)"
PULL_STOCK_CAMERA=0
TRACE_CAPTURE=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      OUT_DIR="$2"
      shift 2
      ;;
    --pull-stock-camera)
      PULL_STOCK_CAMERA=1
      shift
      ;;
    --trace-capture)
      TRACE_CAPTURE=1
      shift
      ;;
    -h|--help)
      sed -n '2,10p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if ! command -v adb >/dev/null 2>&1; then
  echo "[ERROR] 'adb' not found on PATH. Install Android platform-tools first." >&2
  exit 1
fi

echo "[*] Waiting for Nokia 9 PureView over ADB..."
adb wait-for-device

DEVICE_MODEL="$(adb shell getprop ro.product.model | tr -d '\r')"
DEVICE_CODE="$(adb shell getprop ro.product.device | tr -d '\r')"
BUILD_FP="$(adb shell getprop ro.build.fingerprint | tr -d '\r')"
ANDROID_REL="$(adb shell getprop ro.build.version.release | tr -d '\r')"
BOOT_SLOT="$(adb shell getprop ro.boot.slot_suffix | tr -d '\r')"

mkdir -p "$OUT_DIR"

echo "[+] Connected: ${DEVICE_MODEL} (${DEVICE_CODE}) | Android ${ANDROID_REL} | Slot: ${BOOT_SLOT:-none}"
echo "[+] Build:     ${BUILD_FP}"
echo "[+] Saving dumps to: ${OUT_DIR} (git-ignored)"

# 1. System & Hardware Properties
echo "[*] 1/6 Dumping device & camera system properties..."
adb shell getprop > "${OUT_DIR}/getprop_all.txt"
grep -iE "camera|light|fih|hmd|aop|persist|hal3|aux| treble|vndk" "${OUT_DIR}/getprop_all.txt" > "${OUT_DIR}/camera_props.txt" || true

# 2. Full CameraServer & Vendor Tag Descriptor Dump
echo "[*] 2/6 Dumping 'dumpsys media.camera -v 2' (logical/physical IDs + Vendor Tags)..."
adb shell dumpsys media.camera -v 2 > "${OUT_DIR}/dumpsys_media_camera.txt"

# 3. Packages, Shared Framework Libraries & Binder Services
echo "[*] 3/6 Enumerating camera/Light packages, shared libraries, and Binder services..."
adb shell pm list packages -f > "${OUT_DIR}/packages_all.txt"
adb shell pm list libraries > "${OUT_DIR}/shared_libraries.txt"
adb shell service list > "${OUT_DIR}/binder_services.txt" || true

grep -iE "camera|light|depth|bokeh|fih|hmd|evenwell|qualcomm|qti" "${OUT_DIR}/packages_all.txt" > "${OUT_DIR}/packages_camera_related.txt" || true

# 4. Inspect Stock HMD/Light Camera Package Metadata & Permissions
echo "[*] 4/6 Dumping com.hmdglobal.camera2 manifest metadata & required permissions..."
for pkg in com.hmdglobal.camera2 com.hmdglobal.app.camera com.evenwell.camera2 co.light.service; do
  if adb shell pm path "$pkg" >/dev/null 2>&1; then
    echo "    -> Found package: $pkg"
    adb shell dumpsys package "$pkg" > "${OUT_DIR}/dumpsys_pkg_${pkg}.txt"
  fi
done

# 5. Inspect readable /vendor camera configs & calibration file listings (non-root)
echo "[*] 5/6 Listing readable /vendor camera & Light libraries/configs..."
adb shell "ls -la /vendor/lib64/*light* /vendor/lib64/*cam* /vendor/lib64/camera/* /vendor/etc/camera/* 2>/dev/null || true" \
  > "${OUT_DIR}/vendor_camera_files.txt"

# 6. Optional: Pull Stock Camera APK & Light Client Jars Locally (for JADX interface inspection)
if [[ "$PULL_STOCK_CAMERA" -eq 1 ]]; then
  echo "[*] Pulling stock camera APK(s) locally into ${OUT_DIR}/apks/ for JADX interface analysis..."
  mkdir -p "${OUT_DIR}/apks"
  for pkg in com.hmdglobal.camera2 com.hmdglobal.app.camera co.light.service; do
    APK_PATHS="$(adb shell pm path "$pkg" 2>/dev/null | sed 's/^package://' | tr -d '\r' || true)"
    if [[ -n "$APK_PATHS" ]]; then
      idx=0
      while IFS= read -r remote_path; do
        [[ -z "$remote_path" ]] && continue
        adb pull "$remote_path" "${OUT_DIR}/apks/${pkg}_${idx}.apk"
        idx=$((idx + 1))
      done <<< "$APK_PATHS"
    fi
  done
  echo "[+] Note: Keep pulled APKs strictly local; inspect only CaptureRequest.Key / AIDL interfaces in jadx."
else
  echo "[i] Skipping APK pull (pass --pull-stock-camera to pull stock Camera APK locally for jadx inspection)."
fi

# Optional: Live Capture Logcat Trace
if [[ "$TRACE_CAPTURE" -eq 1 ]]; then
  echo ""
  echo "=============================================================================="
  echo " LIVE 5-CAMERA CAPTURE TRACE"
  echo " 1. Unlock the phone and open the stock Nokia Camera app."
  echo " 2. Enable RAW (DNG) output in settings."
  echo " 3. Press ENTER here, then take ONE normal Color photo and ONE Monochrome photo."
  echo " 4. Wait ~15 seconds for background 'Processing' to finish, then press ENTER again."
  echo "=============================================================================="
  read -r -p "Press ENTER to clear logcat and start tracing..."
  adb logcat -c
  adb logcat -v threadtime > "${OUT_DIR}/capture_trace_full.log" &
  LOGCAT_PID=$!
  trap 'kill "$LOGCAT_PID" 2>/dev/null || true' EXIT
  read -r -p "Recording logcat (PID ${LOGCAT_PID})... Take shots now, wait for DNG save, then press ENTER to stop..."
  kill "$LOGCAT_PID" 2>/dev/null || true
  wait "$LOGCAT_PID" 2>/dev/null || true
  trap - EXIT
  grep -a -iE "light|camx|chi|camera|dng|asic|depth|bokeh|hmd|vendor" "${OUT_DIR}/capture_trace_full.log" \
    > "${OUT_DIR}/capture_trace_filtered.log" || true
  echo "[+] Saved capture trace to ${OUT_DIR}/capture_trace_filtered.log"
fi

# Run the Python analyzer automatically if python3 is available
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if command -v python3 >/dev/null 2>&1 && [[ -f "${SCRIPT_DIR}/parse_camera_dump.py" ]]; then
  echo "[*] Running parse_camera_dump.py on ${OUT_DIR}..."
  python3 "${SCRIPT_DIR}/parse_camera_dump.py" "$OUT_DIR"
fi

echo ""
echo "[+] Reconnaissance complete!"
echo "    Report:  ${OUT_DIR}/vendor_tags_report.md"
echo "    Profile: ${OUT_DIR}/light_vendor_profile.json"
echo "    To load discovered vendor tags directly into the PureView9 Camera Appliance app:"
echo "    adb push \"${OUT_DIR}/light_vendor_profile.json\" /sdcard/PureViewAppliance/light_vendor_profile.json"
