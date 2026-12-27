# Nokia 9 PureView (`AOP_sprout` / `Beholder`) — Hardware & Firmware Discoveries

This document archives every empirical hardware, optical, kernel, HAL, and Light ASIC firmware fact verified directly on our real **Nokia 9 PureView** (`AOP_sprout`, Android 10 build `Nokia/Beholder_00WW/AOP_sprout:10/QKQ1.190828.002/00WW_5_25Y:user/release-keys`, slot `_a`) and from direct binary analysis of the `AOP_sprout` Linux kernel, `asic_fw_fl5.bin`, `com.qti.chi.override.so`, `lightimx386.bin`, and `/vendor/bin/lcc`.

> **Legal / Hygiene Note:** No proprietary HMD, Qualcomm, or Light binaries or APKs are redistributed in this repository. All reverse-engineering findings below were derived for clean-room interoperability on hardware owned by the user.

---

## 1. Camera Subsystem & Android Package Layout (`00WW_5_25Y`)

### 1.1 Logical Camera Endpoints (`dumpsys media.camera`)
`cameraserver` exposes **only 2 logical Camera2 devices** (the 5 rear sensors are *not* exposed individually through standard Android Camera2):
- **Device `0` (`Back`):** Logical 5-camera rear array behind the Light Lux Capacitor ASIC.
- **Device `1` (`Front`):** Single 20 MP front sensor (`truly_imx476`, 5 MP Tetracell binned).

### 1.2 Stock Light / HMD Camera Packages
| Package | Install Path | Role |
|---|---|---|
| `com.hmdglobal.camera2` | `/system/app/Camera/Camera.apk` *(not `priv-app`!)* | Stock Camera UI; invokes `light.co.lightsdk.camera2` and submits `.lri` fusion jobs |
| `co.light.lightprocessingservice` | `/system/priv-app/light_processing_service_release/` | Privileged Light Polar Fusion Engine (`LibCpWrapper`, `Processor`, `ProcessRequestHandler`) |
| `com.hmdglobal.camera2.lmediaprocessing` | `/system/priv-app/hmd_image_fusion_process/` | Background fusion queue & Google Photos processing content provider |
| `com.qti.service.colorservice`, `com.evenwell.whitebalance*` | `/system/product/app`, `/system/priv-app` | PureDisplay color management (protected during Stage-1 debloat) |

### 1.3 Live 5-Camera Capture & `.lri` Lifecycle (Verified via Logcat Trace)
1. `com.hmdglobal.camera2` sends `CaptureRequest.Key(co.light.stacked_capture_state)` and receives `CaptureResult.Key(co.light.stacked_capture_total_size)`.
2. The Light ASIC captures all 5× 12 MP IMX386 sensors synchronously and streams the `.lri` container over dual CSI-2 RDI channels to `/storage/emulated/0/DCIM/Camera/IMG_YYYYMMDD_HHMMSS.lri` (~72–120 MB).
3. `CAM_LightRawServiceFusi` submits a fusion request to `co.light.lightprocessingservice` (`Mode FAST_STACKED` for color, `Mode MONO` for monochrome, `Width 3016 Height 4032`, **`Delete LRI true`**).
4. `LibCpWrapper` builds the fused 12 MP `.dng` + `.jpg` (~5–9 seconds), updates MediaStore, and **deletes the `.lri` ~9.3 seconds after capture**.
5. Because the `.lri` remains intact on UFS 2.1 storage for ~9 seconds, our non-root `HybridLightPipeline` interceptor stages it in ~0.3s and streams it losslessly over USB-C (`PV9S TYPE_LIGHT_LRI = 6`) before deletion.

### 1.4 Discovered Camera2 Vendor Tags
Verified across `dumpsys media.camera`, live logcat traces, `com.qti.chi.override.so`, and Light SDK:
- **Light (`co.light.*`):**
  - Request keys: `co.light.stacked_capture_state`, `co.light.burst_fps`, `co.light.burst_count`, `co.light.burst_capture_offset`, `co.light.zoom_factor`, `co.light.iso_range_min`, `co.light.iso_range_max`, `co.light.shutter_range_min`, `co.light.shutter_range_max`, `co.light.focus_type`, `co.light.fd_rois`.
  - Result keys: `co.light.stacked_capture_total_size`, `co.light.stacked_capture_num_transfers`, `co.light.stacked_capture_fw`, `co.light.tripod_fw`, `co.light.ife_lcs_map`, `co.light.bps_lcs_map`, `co.light.ipe_cct`, `co.light.ipe_ccm`.
- **Qualcomm CamX / CHI (`com.qti.chi.*`, `org.codeaurora.qcamera3.*`):**
  - `com.qti.chi.multicamerasensorconfig.sensorsyncmodeconfig` (`0x80480000`, `byte[8]`)
  - `org.codeaurora.qcamera3.sensor_meta_data.EEPROMInformation` (`0x800b0003`, `byte[13012]`)
  - `org.codeaurora.qcamera3.sensor_meta_data.cameraPosition` (`0x800b0006`, `int32`), `mountAngle` (`0x800b0005`, `int32`)
  - `org.codeaurora.qcamera3.iso_exp_priority.*`, `manualWB.color_temperature_range`, `histogram.*`, `instant_aec.*`.

---

## 2. Verified 5-Lens Optical Array & `.lri` Binary Format

Measured directly from unpacking real captured file `PV9_5CAM_20261227_013125_206_7592875600243.lri` (`76,125,240 bytes`, `72.60 MB`, 7 `LELR` blocks):

### 2.1 Exact Factory-Calibrated 3D Sensor Geometry (Unit-Specific in `/vendor/lightcal`)
| Camera ID | Hardware Sensor (`HwInfo`) | Pixel Format | Position `(X, Y, Z)` vs `A1` | Focal Length `f` | Principal Point `(cx, cy)` | Real Shot Telemetry (`21.88 ms`) |
|---|---|---|---|---|---|---|
| **`A1`** | `SENSOR_IMX386` (RGB, Ref) | `4032×3016` `RGGB` | `(  0.00,   0.00,  0.00) mm` | `3277.1 px` | `(2016.5, 1478.5)` | `gain=3.85×`, `T=45°C` |
| **`A2`** | **`SENSOR_IMX386_MONO`** | `4032×3016` `MONO` | `( -6.45, +11.17, -0.24) mm` | `3278.3 px` | `(2020.4, 1491.5)` | **`gain=1.62×`**, `T=41°C` |
| **`A3`** | **`SENSOR_IMX386_MONO`** | `4032×3016` `MONO` | `(+12.90,  -0.10, +0.15) mm` | `3267.5 px` | `(2017.0, 1494.3)` | **`gain=1.62×`**, `T=41°C` |
| **`A4`** | **`SENSOR_IMX386_MONO`** | `4032×3016` `MONO` | `( -6.47, -11.16, -0.11) mm` | `3264.9 px` | `(2018.4, 1494.7)` | **`gain=1.62×`**, `T=42°C` |
| **`A5`** | `SENSOR_IMX386` (RGB) | `4032×3016` `RGGB` | `(-12.90,  -0.12, -0.20) mm` | `3268.2 px` | `(2018.3, 1523.3)` | `gain=3.85×`, `T=42°C` |

**Key optical takeaways:**
- **Hexagonal Ring Geometry:** `A2`–`A5` lie on a ring of radius **`12.90 mm`** around center lens `A1`.
- **Max Stereo Baseline:** **`25.80 mm`** horizontally (`A5 ↔ A3`) and **`22.33 mm`** vertically (`A4 ↔ A2`).
- **Equilateral Monochrome 3D Stereo Triangle:** The 3 filterless monochrome sensors (`A2`, `A3`, `A4`) form a **`22.33 mm` equilateral triangle** (120° apart), giving **isotropic 2D stereo depth** with zero blind edge orientation.
- **Verified ~2.4× Monochrome Photon Efficiency:** At identical `21.88 ms` exposure, the 3 monochrome sensors required only **`1.62×` analog gain** vs **`3.85×` analog gain** on the 2 Bayer RGB sensors—confirming ~2.4× higher native luminance SNR right out of silicon.
- **Calibration Completeness:** Every `.lri` embeds per-lens `K` intrinsics (at multiple focus distances, `300 mm` and `750 mm`), 3D `[R | t]` extrinsics, polynomial distortion (`fit_cost ≈ 0.00084`), 15 KB per-lens vignetting maps, and 6-illuminant color matrices (`D65`, `A`, `D50`, `D75`, `F11`, `ILL_8`).

### 2.2 Critical `.lri` Binary & Protobuf Quirks (Verified)
1. **`LELR` 32-byte little-endian block header:** `<4sQQIB7s` (`magic="LELR"`, `combined_length`, `header_offset`, `header_length`, `message_type` where `0=LightHeader`, `1=ViewPreferences`, `2=GPSData`). A single photo spans ~7 `LELR` blocks with `LightHeader` split across multiple blocks (Block `#00` holds the 72.50 MB raw frames + `CameraModule[5]`; `#02` holds `HwInfo` + geometry; `#03` holds 75 KB vignetting maps; `#04` holds 15 color calibration entries; `#05` holds `FactoryDeviceCalibration`; `#06` holds runtime metadata).
2. **`RAW_PACKED_10BPP` (format code `7`) bit layout:** **Little-endian 4-pixel / 5-byte bit-packed** (NOT standard MIPI CSI-2 4-MSB + 5th-LSB byte order!):
   ```text
   p0 =  b0        | ((b1 & 0x03) << 8)
   p1 = (b1 >> 2)  | ((b2 & 0x0F) << 6)
   p2 = (b2 >> 4)  | ((b3 & 0x3F) << 4)
   p3 = (b3 >> 6)  | ( b4         << 2)
   ```
   10-bit IMX386 black pedestal = `64`, white saturation = `1023`.
3. **Extrinsics Bundle Index:** Intrinsics `K` appear in `geometry.focus_bundles[0..1]`, while canonical 3D `[R | t]` extrinsics appear in **`geometry.focus_bundles[2]`** (always scan all bundles for `R` and `t`).
4. **Verified 3D Projection Sign Convention:** Empirically confirmed against pixel parallax across real `A1`–`A5` captures: `X_src = R_rel · X_ref + t_rel` (with `X` = +right / `+u`, `Y` = +down / `+v`, `Z` = +forward in mm), yielding exact fronto-parallel plane-sweep homography `H(z) = K_src (R_rel + t_rel [0, 0, 1] / z) K_ref⁻¹` (verified in `tools/lri/test_lri_3d_lab.py` to `0.003 mm` median accuracy on a synthetic `320 mm` plane).
5. **D65 Color Science & White-Balance Ratios:** Per-sensor D65 calibration stores `rg_ratio ≈ 0.429` (`R/G`) and `bg_ratio ≈ 0.635` (`B/G`) for a neutral target (so linear white balance divides `R / rg_ratio` and `B / bg_ratio`), and `forward_matrix` rows sum exactly to the Adobe DNG D50 PCS white point `[0.9642, 1.0000, 0.8252]` (mapping camera WB RGB → CIE XYZ D50 → linear sRGB).
6. **Real-World 3D Optical Verification (`PV9_5CAM_20261227_013125`):** On a close-range laptop + keyboard scene (`disparity_focus_mm = 270 mm`), `pureview-lri-3d` recovered **`244.0 mm`** median depth, cleanly separating the nearer keyboard (`~220 mm`), the screen plane (`~260–300 mm`), and even the **camera flash's specular virtual reflection behind the glossy glass (`~2× d_screen ≈ 500 mm`)**. Raw winner-take-all ZNCC produced confetti on solid-black textureless monitor areas and median-ratio L-RGB lifted near-black chroma noise — both solved via `O(N)` confidence-weighted inverse-depth diffusion + He et al. Guided Filter + affine `[p15..p90]` luminance matching & shadow chroma roll-off in `tools/lri/lri_3d_lab.py`.

---

## 3. Light Lux Capacitor ASIC Hardware & Firmware (`asic_fw_fl5.bin`)

Verified directly from `arch/arm64/boot/dts/fih/AOP/sdm845-light-camera.dtsi`, `asic-flash_aop-evb.dtsi`, `fl5_i2c.json`, `update_asic_fw.sh`, `vendor/etc/asic_fw_fl5.bin` (`489,316 bytes`), `com.qti.chi.override.so`, `com.qti.sensormodule.lightimx386.bin`, and `/vendor/bin/lcc`.

### 3.1 ASIC Architecture & Bus Wiring
- **Processor & OS:** **ARM Cortex-R4** running FreeRTOS (`AsicFwS2`, product codename `libra`).
- **On-ASIC Hardware Blocks:** Onboard **LPDDR** frame buffer, **5× MIPI RX → MIPI2AXI**, **AXI2MIPI** TX with MIPI Virtual Channels, **IDI MUX** (direct preview passthrough), and **SyncIO** hardware frame synchronization.
- **Peripherals Behind the ASIC (`fl5_i2c.json`):**
  - I2C ch `0..4`: 5× IMX386 modules (`A1`–`A5`) + 5× `LC898214` VCM actuators (`0x72`) + VCM EEPROM (`0x73`) + Module EEPROM (`0x50`).
  - I2C ch `10`: `INA231` (`0x40`) power/current monitor.
  - I2C ch `18`: `ST VL53L0` ToF laser rangefinder (`0x29`), `LM3644` dual-LED flash (`0x63`), and dedicated **ASIC Gyroscope (`0x68`)** (`task_gyro_master.cpp`).
- **Host Interconnect (`sdm845-light-camera.dtsi`):**
  - **Control:** I2C (`i2c-5`, address `0x10`, 1 MHz) + IRQ (`tlmm 128`) + UART (`qupv3_se12_2uart`).
  - **Data:** **Two separate 4-lane MIPI CSI-2 PHYs** wired to Snapdragon 845 (`csiphy-sd-index = <1>`, `csiphy1-sd-index = <0>`), feeding Qualcomm CamX `UsecaseLightRaw` dual RDI streams (`LightRawLri0` + `LightRawLri1`).
  - **Firmware Storage:** External JEDEC SPI NOR flash (`m25p80` / `/dev/mtd0`, firmware at offset `0x70000`, factory ASIC calibration at `0x110000`–`0x150000`), switchable between ASIC and Snapdragon via `/sys/devices/platform/soc/soc:spi_switch/control/mode` (`asic` ↔ `qcom`).
  - **Firmware Image Format:** `asic_fw_fl5.bin` begins with `0x00001234` magic + section table + 32-byte SHA-256 hash — **unencrypted plaintext ARM Cortex-R4 code** with no RSA/ECDSA signature block in the header.

### 3.2 Definitive Answer: Does Stock ASIC Firmware Support Live Multi-Sensor Video?
1. **Live Continuous Preview / Video (`AsicFwS2/src/usecase_preview.cpp`) — NO (hardcoded firmware guard):**
   - Stock `asic_fw_fl5.bin` implements **only two** capture usecases: `usecase_preview.cpp` and `usecase_hires.cpp`.
   - `usecase_preview.cpp` explicitly rejects >1 camera with: **`"Number of preview cameras > 1 not supported"`**.
   - During preview/video it routes a **single** sensor via the internal **IDI MUX** straight to Snapdragon 845 and disables stereo disparity AF (`"Not using disparity target_hc of %d for video"`).
2. **Synchronized Multi-Sensor RAW Bursts ("Burst-Video" `.lri`) (`AsicFwS2/src/usecase_hires.cpp`) — YES (built in):**
   - `usecase_hires.cpp` triggers 2–5 sensors in lockstep via `SyncIO` into onboard LPDDR, constructs `ltpb.LightHeader` on-ASIC, and drains RAW10 + header over **both CSI-2 PHYs** using MIPI Virtual Channels (`Tx virtual channel %u`).
   - Built-in burst support: `co.light.burst_count`, `co.light.burst_fps`, `Setting burst frame time to %f`, bounded per burst by the ASIC's LPDDR heap (`Invalid burst request, not enough capture memory`).
   - `com.qti.sensormodule.lightimx386.bin` already defines sensor resolution modes for `4032×3016`, `4032×2268`, **`1920×1080`**, and **`1280×720`**.
   - `disparityfocus.cpp` already captures an **aux sensor synchronized to live preview** via `SyncIO` + `MIPI2AXI` without stopping the live preview stream.
   - Factory CLI **`/vendor/bin/lcc`** (supports Camera3 HAL workflows `-f/-S/-R/-F/-e/-g`, raw I2C passthrough `-p`, and direct `/sdcard/DCIM/Camera/RDI_*.lri` output via `persist.vendor.camera.enableLightRawCaptureWithLcc=TRUE`) is present on-device, but **SELinux-blocked (`Permission denied`)** without Stage-2 root (alongside `/sys/class/i2c-adapter/i2c-5/5-0010/` and `/sys/asic/link/`).
3. **True Continuous Multi-Sensor Video (Stage-2 Custom ASIC Firmware) — Physically Possible on Silicon:**
   - The `> 1 preview camera` limit is purely a firmware check: `hal_axi2mipi.cpp` already implements continuous-frame TX (`hal_axi2mipi_set_frame_mode(..., axi2mipi_cont_frame_t)`) across **two independent 4-lane CSI-2 PHYs** with Virtual Channels, and SPI NOR flashing via `m25p80` provides Snapdragon-side recovery if a patched firmware experiment fails.

---

## 4. Verified Non-Camera Hardware Sensor Inventory (`dumpsys sensorservice`)

All of the following sensors are verified live on `AOP_sprout` with **`perm: n/a`** (usable with zero special permissions and zero root) and are wired into [`RigSensorHub.kt`](../app/src/main/java/au/pureview/appliance/sensor/RigSensorHub.kt):

| Hardware IC | Vendor | Android Sensor Type(s) | Notes |
|---|---|---|---|
| **`icm4x6xx`** (ICM-40605) | TDK-InvenSense | Accelerometer (`1`), Gyroscope (`4`), Uncalibrated Accel (`35`) & Gyro (`16`), plus Qualcomm DSP `Gravity` (`9`), `Linear Acceleration` (`10`), `Rotation Vector` (`11`), `Game Rotation Vector` (`15`), `Stationary Detect` (`29`), `Motion Detect` (`30`) | Low-noise MEMS IMU; 200 Hz raw stream feeds Gyroflow `.gcsv`; fused 9-DOF + tripod lock feeds `.pose.json` |
| **`bosch_bmm150`** | Bosch | Magnetometer (`2`), **Uncalibrated Magnetometer (`14`)**, `GeoMag Rotation Vector` (`20`) | Dual-purpose: true compass heading **and** raw 3D Hall-effect magnetic trigger / 6-slot clip-on accessory detector |
| **`bosch_bmp285`** | Bosch | Pressure (`6`) | High-precision barometer (±0.12 hPa, ~10 cm relative altitude resolution for multi-height 3D scanning) |
| **`cm36686`** | Vishay Capella | Ambient Light (`5`), Proximity (`8`) | Incident Lux + EV100 meter and zero-shake wave-to-shoot trigger |
| **`AH1902`** *(DTS only)* | Diodes Inc. | *(Not exposed in `SensorManager`)* | Binary flip-cover Hall switch; superseded cleanly by `bosch_bmm150` uncalibrated 3D magnetic field sensing |
| **`ST VL53L0`** *(ASIC I2C `0x29`)* | STMicroelectronics | *(Not exposed in `SensorManager`)* | Active IR ToF rangefinder; logged directly inside `.lri` (`LightHeader.tof_range`) |
| **Secondary Gyro (`0x68`)** *(ASIC I2C)* | Light ASIC bus | *(Not exposed in `SensorManager`)* | Dedicated ASIC-synced gyro logged inside `.lri` (`LightHeader.imu_data`) |

---

## 5. Failed Experiments & Dead Ends (Do Not Retread)

This section logs approaches we tested or proved impossible so future work never wastes time revisiting them:

| Area | Attempted / Tested Path | Why It Failed / Proven Boundary | Working Alternative |
|---|---|---|---|
| **Light ASIC Live Video** | Continuous live multi-sensor streaming (>1 camera) on stock `asic_fw_fl5.bin` | Explicitly blocked in Cortex-R4 firmware (`usecase_preview.cpp`: `"Number of preview cameras > 1 not supported"`). | Use `usecase_hires.cpp` synchronized bursts (`co.light.burst_count`/`burst_fps`) or Stage-2 patched SPI NOR firmware (`hal_axi2mipi` continuous TX). |
| **Direct `lcc` / I2C (Locked)** | Invoking `/vendor/bin/lcc` or reading `/sys/class/i2c-adapter/i2c-5/5-0010/` & `/sys/asic/link/` via `adb shell` on locked Android 10 | SELinux enforcing returns `Permission denied` / `inaccessible` for unprivileged `shell` and user apps. | Locked Stage 1: Camera2 + background `.lri` interceptor. Direct `lcc`/I2C requires Stage-2 root. |
| **Hidden Hardware Sensors** | Reading `ST VL53L0` ToF, ASIC gyro (`0x68`), or `AH1902` Hall switch via Android `SensorManager` | Not registered in Android `sensorservice` (`dumpsys sensorservice` confirmed absent). | Read ToF + ASIC gyro from `.lri` `LightHeader`; use `bosch_bmm150` `TYPE_MAGNETIC_FIELD_UNCALIBRATED` as a 3D Hall-effect sensor. |
| **Camera2 4-Surface Session** | Opening `preview + 4K MediaCodec + 12MP JPEG + 12MP RAW16` simultaneously on Camera `0` | Qualcomm/Light HAL rejects 4 simultaneous full-res surfaces, leaving viewfinder black with 0 frames. | Progressive `createCaptureSession` fallback (`3 → 2 → headless encoder`) in `FastCamera2Engine.kt`. |
| **`.lri` RAW10 Bit Packing** | Assuming standard MIPI CSI-2 RAW10 (4 MSB bytes + 5th LSB byte) | Light's `RAW_PACKED_10BPP` (code `7`) uses little-endian packed 4 pixels / 5 bytes (`b0 \| (b1&3)<<8`, etc.). | Vectorized little-endian 4 px / 5 byte unpacker in `tools/lri/unpack_lri.py`. |
| **`.lri` 3D Extrinsics Lookup** | Reading `[R \| t]` from `geometry.focus_bundles[0]` | Nokia 9 stores `K` intrinsics in `focus_bundles[0..1]` and canonical `[R \| t]` extrinsics in `focus_bundles[2]`. | Scan all `focus_bundles` for the entry containing `R` and `t`. |
| **PV9S Single Read Deadline** | Setting one fixed `15s` socket deadline across both idle wait and full packet read + swallowing timeout | Large 72+ MB `.lri` transfers straddling the 15s mark timed out mid-payload and desynced framing (`invalid PV9S magic`). | Separate 0-byte `errIdleTimeout` / `Pv9sIdleTimeout` from per-256KB-chunk `30s` deadline refresh. |
| **Unconditional LRI Cleanup** | Deleting staged `.lri` in `TetherStreamServer.kt` `finally` block | Client disconnect mid-transfer deleted the staged `.lri` before host saved it. | Delete staged `.lri` only when `writeFilePacket` + `out.flush()` completes cleanly. |
| **Hardcoded `localhost:8080`** | `adb forward tcp:8080 tcp:8080` | Collides with local LLM server running on `localhost:8080` (`Address already in use`). | Auto-pick free ephemeral local port on `Address already in use` in both Go TUI and Python receiver. |
| **Root ADB Daemon (`sudo adb`)** | Running `sudo adb start-server` on NixOS | Generates root's RSA keys, causing `adb devices` to stay `unauthorized` in normal user shell. | Always run `adb` as normal user (with `hardware.pureview9` udev rules) and accept prompt on unlocked phone. |
| **Strict `set -e` BT Shell Toggle** | `adb shell svc bluetooth enable` under `set -e` in `provision_appliance.sh` | Android 10 shell restrictions return non-zero, aborting provisioning mid-run. | Wrapped non-critical shell toggles in non-fatal `run_adb_opt` helper. |
| **Python `curses` TUI** | Initial terminal dashboard in `tools/companion/pureview_tui.py` | Clunky rendering and poor XMonad resize behavior compared to modern box-layout TUIs. | First replaced with Go Bubble Tea (`tools/tui/`), then consolidated into the single-binary **Rust `ratatui` + `crossterm`** deck (`tools/pureview-lab/src/tui.rs`). |
| **Pillow Opening CFA/LinearRaw DNG** | Calling `PIL.Image.open()` on unpacked 16-bit DNG (`32803` CFA / `34892` LinearRaw) | Pillow rejects RAW DNG `PhotometricInterpretation` codes by design. | Use Darktable / RawTherapee / `rawpy` / direct TIFF IFD parsing (previews saved as `.png` alongside `.dng`). |
| **Global `cudaSupport = true` in Flake** | Enabling `cudaSupport = true` globally on nixpkgs without a CUDA binary cache | Triggers multi-hour local C++/nvcc builds of PyTorch & dependencies on laptops without `cache.nixos-cuda.org`. | Isolate `devShells.gpu-lab` using pre-built `torch-bin` wheel + `LD_LIBRARY_PATH=/run/opengl-driver/lib` while keeping `numpy`/`scipy`/`pillow` on `cache.nixos.org`. |
| **Per-Sample SLERP & Inverted Warp Sign** | Using fixed `alpha = 1 - smoothness` on 200 Hz gyro and `conj(q_raw) * q_smooth` in live homography warp | Fixed per-sample `alpha` gave a ~3.8 Hz cutoff (too fast at 200 Hz) and inverted quaternion composition doubled shake instead of cancelling it. | Use sample-rate-invariant `alpha = 1 - exp(-dt / tau)` and `q_out_to_in = q_raw * conj(q_smooth)` (verified in `tools/video/test_video_stab.py`). |
| **4K CPU `vidstabdetect` Without Gyroflow** | Running `pureview-stabilize` on 4K30 clips without `gyroflow` on `PATH` (`accuracy=15:stepsize=6`) | Full-res CPU optical flow ran at ~2.1 fps (~4.5 min for 19s of 4K30) and re-matched `*_stab.mkv` on repeated globs. | Use `nix run .#pureview-stabilize-gyroflow` (GPU Gyroflow) or NVDEC + `accuracy=9:stepsize=12` fallback, and auto-skip `*_stab.*`. |
| **`pkgs.gyroflow` & `torch-bin` Unfree Nix Bloat** | Using unfree `pkgs.gyroflow` (`mdk-sdk`) and `python3.torch-bin` (`~2.5 GiB`) for GPU stereo and gyro stabilization | Hydra cannot cache unfree packages: `pkgs.gyroflow` downloaded 3.2 GiB and tried compiling Qt+QML+`burn-cubecl` locally, while `torch-bin` unpacked a 2.5 GiB wheel. | Ported all 8 host studio tools (`tui`, `stream-rx`, `dng-receiver`, `inspect`, `unpack`, `3d`, `stabilize`, `live-stab`) into a single **100% free native Rust + `wgpu` (Vulkan Compute) + `ratatui` + `rayon`** binary (`tools/pureview-lab/`), eliminating Go + PyTorch + Gyroflow + Python runtime bloat. |
| **Multi-Language `PV9S` Header Drift** | Maintaining separate Python (`live_gyro_stab.py`), Go (`tools/tui/pv9s.go`), and Kotlin (`Pv9sProtocol.kt`) `PV9S` readers | The Python `live_gyro_stab.py` parser read a 22-byte header instead of the real 24-byte `Pv9sProtocol.kt` header (`4B magic + 1B ver + 1B type + 1B sid + 1B flags + 8B ts + 4B len + 4B seq`). | Consolidated all host `PV9S` framing into one shared Rust module (`tools/pureview-lab/src/pv9s.rs`) used by both `pureview-tui` and `pureview-live-stab`. |
| **PLA for Cinema Cage Rig** | Printing phone cage / heatsink mount in standard PLA | PLA softens around ~55 °C, right where the SD845 + Light ASIC + battery dump heat. | Print structural cage & thermal mounts in **PETG / PETG-CF / ASA** (`80–105 °C` heat deflection). |

---

## 6. Verified Host RTX 2000 Ada Vulkan Compute Benchmarks (`pureview-lab`)

Measured live on **NixOS + NVIDIA RTX 2000 Ada Generation Laptop GPU (8 GB, Vulkan via `/run/opengl-driver/lib` + `hevc_nvenc`)** using the 100% free native Rust + `wgpu` binary (`feat/rust-wgpu-lab`):

| Workload | Previous Python / CPU Pipeline | Native Rust + `wgpu` (RTX 2000 Vulkan) | Speedup / Improvement |
|---|---|---|---|
| **5-Cam Plane-Sweep Stereo + Guided Refinement** | `5.90s` (`800×598 × 64` planes, CPU NumPy) | **`0.47s`** (`1200×898 × 96` planes, `3.37×` more voxels) | **~42× faster per voxel** |
| **5-Sensor L-RGB + 3-Mono Fusion (`2016×1508`)** | `1.31s` (CPU NumPy) | **`0.18s`** (RTX Vulkan Compute) | **7.3× faster** |
| **End-to-End `.lri` 3D Scan (`.ply` + PNGs + L-RGB)** | `11.61s` (`18,615` pts @ 800px×64) | **`1.64s`** (**`37,515`** colored metric pts @ 1200px×96, median `236.1 mm` vs AF `270.0 mm`) | **7.1× faster wall-clock, 2× denser 3D cloud, zero PyTorch/CUDA** |
| **4K30 (`3840×2160`) 200 Hz `.gcsv` Gyro Stab + Horizon Lock** | `~2.1 fps` pass-1 + `4.5 fps` pass-2 FFmpeg `vidstab` (~8+ min, no gyro/horizon lock) or 3.2 GiB unfree `gyroflow` build | **`38.56s` (`21.4 fps`)** for 824 frames (27.7s, 5,540 IMU samples) via Vulkan warp + `hevc_nvenc` | **~12× faster, true 200 Hz gyro + horizon lock, zero unfree `mdk-sdk`** |
| **Wi-Fi Auto-Upload Receiver (`pureview-dng-receiver`)** | Python `http.server` | Native multi-threaded Rust (`0.0.0.0:9090`, auto-LAN IP detection, FIPS SHA-256) | Verified live on `192.168.1.109:9090` |


