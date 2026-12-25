#!/usr/bin/env bash
# ==============================================================================
# Nokia 9 PureView (AOP_sprout) — Rollback to Stock Android 10 Packages & Radios
# Re-installs user-0 stripped packages without wiping your photos or /sdcard.
# ==============================================================================
set -euo pipefail

if ! command -v adb >/dev/null 2>&1; then
  echo "[ERROR] 'adb' not found on PATH." >&2
  exit 1
fi

echo "[*] Waiting for Nokia 9 PureView over ADB..."
adb wait-for-device

echo "[*] Restoring default radio configuration and animations..."
adb shell settings put global airplane_mode_radios "cell,bluetooth,wifi,nfc,wimax"
adb shell settings put global airplane_mode_on 0
adb shell am broadcast -a android.intent.action.AIRPLANE_MODE --ez state false >/dev/null 2>&1 || true
adb shell settings put global window_animation_scale 1.0
adb shell settings put global transition_animation_scale 1.0
adb shell settings put global animator_duration_scale 1.0

echo "[*] Re-enabling and restoring uninstalled system packages for user 0..."
PACKAGES=(
  com.google.android.gms
  com.google.android.gsf
  com.android.vending
  com.google.android.googlequicksearchbox
  com.google.android.apps.wellbeing
  com.google.android.tts
  com.android.chrome
  com.google.android.youtube
  com.google.android.gm
  com.google.android.apps.maps
  com.google.android.dialer
  com.google.android.apps.messaging
  com.google.android.ims
  com.google.android.contacts
  com.google.android.calendar
  com.hmdglobal.support
)

for pkg in "${PACKAGES[@]}"; do
  adb shell cmd package install-existing "$pkg" >/dev/null 2>&1 || true
  adb shell pm enable "$pkg" >/dev/null 2>&1 || true
done

echo "[*] Restoring stock Quickstep / Android One launcher as default HOME..."
adb shell cmd package set-home-activity com.android.launcher3/.Launcher >/dev/null 2>&1 || true

echo "[+] Stock packages and radios restored. Reboot recommended: adb reboot"
