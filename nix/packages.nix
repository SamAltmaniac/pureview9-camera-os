{ pkgs, src }:

let
  inherit (pkgs) lib stdenv makeWrapper writeTextDir symlinkJoin;

  shellRuntimePath = lib.makeBinPath [
    pkgs.android-tools
    pkgs.python3
    pkgs.coreutils
    pkgs.gnugrep
    pkgs.gnused
    pkgs.bash
  ];

  # Custom udev rules covering Nokia 9 PureView (AOP_sprout / FIH Mobile / HMD Global),
  # generic AOSP ADB/Fastboot, and Qualcomm diagnostics / EDL (9008) mode.
  pureview9-udev-rules = writeTextDir "lib/udev/rules.d/51-pureview9-android.rules" ''
    # Nokia 9 PureView (AOP_sprout / beholder) — FIH Mobile / Foxconn (ADB, MTP, Fastboot, Download)
    SUBSYSTEM=="usb", ATTR{idVendor}=="0489", MODE="0666", GROUP="adbusers", TAG+="uaccess"
    # HMD Global
    SUBSYSTEM=="usb", ATTR{idVendor}=="2e04", MODE="0666", GROUP="adbusers", TAG+="uaccess"
    # Nokia legacy VID
    SUBSYSTEM=="usb", ATTR{idVendor}=="0421", MODE="0666", GROUP="adbusers", TAG+="uaccess"
    # Google / AOSP generic ADB & Fastboot
    SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", MODE="0666", GROUP="adbusers", TAG+="uaccess"
    # Qualcomm (diagnostics & EDL 9008 mode for Stage-2 backup/recovery)
    SUBSYSTEM=="usb", ATTR{idVendor}=="05c6", MODE="0666", GROUP="adbusers", TAG+="uaccess"
  '';

  pureview-probe = stdenv.mkDerivation {
    pname = "pureview-probe";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-recon" "$out/bin"
      install -m 0755 tools/recon/probe_light_hal.sh "$out/libexec/pureview-recon/probe_light_hal.sh"
      install -m 0755 tools/recon/parse_camera_dump.py "$out/libexec/pureview-recon/parse_camera_dump.py"
      makeWrapper "$out/libexec/pureview-recon/probe_light_hal.sh" "$out/bin/pureview-probe" \
        --prefix PATH : "${shellRuntimePath}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Non-destructive ADB Light ASIC & Camera2 vendor-tag probe for Nokia 9 PureView";
      platforms = platforms.linux;
      mainProgram = "pureview-probe";
    };
  };

  pureview-parse-dump = stdenv.mkDerivation {
    pname = "pureview-parse-dump";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-recon" "$out/bin"
      install -m 0755 tools/recon/parse_camera_dump.py "$out/libexec/pureview-recon/parse_camera_dump.py"
      makeWrapper "${pkgs.python3}/bin/python3" "$out/bin/pureview-parse-dump" \
        --add-flags "$out/libexec/pureview-recon/parse_camera_dump.py"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Parser for Nokia 9 PureView dumpsys media.camera vendor tag dumps";
      platforms = platforms.linux;
      mainProgram = "pureview-parse-dump";
    };
  };

  pureview-provision = stdenv.mkDerivation {
    pname = "pureview-provision";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-appliance" "$out/bin"
      install -m 0755 tools/appliance/provision_appliance.sh "$out/libexec/pureview-appliance/provision_appliance.sh"
      makeWrapper "$out/libexec/pureview-appliance/provision_appliance.sh" "$out/bin/pureview-provision" \
        --prefix PATH : "${shellRuntimePath}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Stage-1 locked-bootloader Wi-Fi/BT camera appliance provisioner for Nokia 9 PureView";
      platforms = platforms.linux;
      mainProgram = "pureview-provision";
    };
  };

  pureview-restore = stdenv.mkDerivation {
    pname = "pureview-restore";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-appliance" "$out/bin"
      install -m 0755 tools/appliance/restore_stock.sh "$out/libexec/pureview-appliance/restore_stock.sh"
      makeWrapper "$out/libexec/pureview-appliance/restore_stock.sh" "$out/bin/pureview-restore" \
        --prefix PATH : "${shellRuntimePath}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Non-destructive rollback script restoring stock Android 10 packages and radios on Nokia 9 PureView";
      platforms = platforms.linux;
      mainProgram = "pureview-restore";
    };
  };

  # 100% Free Native Rust + wgpu (Vulkan Compute) + Ratatui + Rayon Unified Host Suite
  # Targets NVIDIA RTX 2000 Ada natively via NixOS /run/opengl-driver/lib + vulkan-loader
  # with zero unfree dependencies and zero Go/Python runtime bloat for all 8 studio tools.
  pureview-lab = pkgs.rustPlatform.buildRustPackage {
    pname = "pureview-lab";
    version = "1.0.0";
    src = "${src}/tools/pureview-lab";
    cargoLock.lockFile = "${src}/tools/pureview-lab/Cargo.lock";

    nativeBuildInputs = [ makeWrapper ];

    postInstall = ''
      wrapProgram "$out/bin/pureview-lab" \
        --prefix PATH : "${lib.makeBinPath [ pkgs.android-tools pkgs.ffmpeg pkgs.mpv pkgs.xdg-utils ]}" \
        --prefix LD_LIBRARY_PATH : "/run/opengl-driver/lib:${lib.makeLibraryPath [ pkgs.vulkan-loader ]}"
    '';

    meta = with lib; {
      description = "100% Free Native Rust + wgpu (Vulkan Compute) + Ratatui Unified Studio Suite for Nokia 9 PureView";
      platforms = platforms.linux;
      mainProgram = "pureview-lab";
    };
  };

  mkLabWrapper = pname: subcmd: description:
    stdenv.mkDerivation {
      inherit pname;
      version = "1.0.0";
      dontUnpack = true;
      dontBuild = true;
      nativeBuildInputs = [ makeWrapper ];

      installPhase = ''
        runHook preInstall
        mkdir -p "$out/bin"
        makeWrapper "${pureview-lab}/bin/pureview-lab" "$out/bin/${pname}" \
          --add-flags "${subcmd}"
        runHook postInstall
      '';

      meta = with lib; {
        inherit description;
        platforms = platforms.linux;
        mainProgram = pname;
      };
    };

  pureview-dng-receiver = mkLabWrapper
    "pureview-dng-receiver"
    "dng-receiver"
    "Native Rust LAN HTTP/WebDAV receiver for wireless RAW DNG & JPEG auto-upload from PureView 9 Camera OS";

  pureview-stream-rx = mkLabWrapper
    "pureview-stream-rx"
    "stream-rx"
    "Native Rust headless PV9S USB-C/Wi-Fi studio receiver (NVIDIA NVDEC, v4l2loopback, MKV+Gyroflow, RAW DNG & LRI)";

  pureview-tui = mkLabWrapper
    "pureview-tui"
    "tui"
    "AOP-09 Beholder Array — Native Rust Ratatui cyberpunk sci-fi telemetry deck & RTX NVDEC studio controller";

  pureview-lri-inspect = mkLabWrapper
    "pureview-lri-inspect"
    "inspect"
    "Native Rust inspector for Nokia 9 PureView Light .lri (LELR) 5-camera raw containers";

  pureview-lri-unpack = mkLabWrapper
    "pureview-lri-unpack"
    "unpack"
    "Native Rust + Rayon unpacker for 5-sensor Light .lri into 5x 16-bit Adobe DNGs, previews, 3D baseline contact sheet, calibration.json, and raw_stack.npz";

  pureview-lri-3d = mkLabWrapper
    "pureview-lri-3d"
    "3d"
    "Native Rust + wgpu (Vulkan Compute) 5-camera 3D scanner & L-RGB fusion lab for Nokia 9 PureView .lri captures";

  pureview-stabilize = mkLabWrapper
    "pureview-stabilize"
    "stabilize"
    "Native Rust + wgpu (Vulkan Compute) 200Hz .gcsv gyro stabilizer, factory Nokia 9 Gyroflow lens profile generator, and NVENC vidstab fallback";

  pureview-live-stab = mkLabWrapper
    "pureview-live-stab"
    "live-stab"
    "Native Rust + wgpu (Vulkan Compute) real-time low-latency gyro stabilizer for live Nokia 9 PureView PV9S video streams";

  pureview-scan-merge = mkLabWrapper
    "pureview-scan-merge"
    "scan-merge"
    "Native Rust multi-station 3D scanner merger (IMU/barometer/turntable pose seeding, trimmed Point-to-Plane ICP, voxel fusion, binary PLY & 3DGS transforms.json)";

  pureview-lri-superres = mkLabWrapper
    "pureview-lri-superres"
    "superres"
    "Native Rust 3-sensor monochrome Drizzle super-resolution (27-48 MP B&W) + 16-bit DNG/TIFF & 32-bit PFM L-RGB master export";

  pureview-lri-hdr = mkLabWrapper
    "pureview-lri-hdr"
    "hdr"
    "Native Rust zero-ghosting single-shot 5-camera HDR (32-bit .hdr + ACES) & multi-shot sigma-clipped L-RGB astrophotography stacker";

  pureview-lri-bokeh = mkLabWrapper
    "pureview-lri-bokeh"
    "bokeh"
    "Native Rust physically accurate ~25mm virtual-aperture bokeh, post-capture refocus, rack-focus sweep & 3D surface-normal relighting";

  pureview-lri-filters = mkLabWrapper
    "pureview-lri-filters"
    "filters"
    "Native Rust single-shot Stokes polarization (glare removal, DoLP/AoLP) & zero-Bayer multispectral/NDVI filter lab";

  pureview9-tools = symlinkJoin {
    name = "pureview9-tools-1.0.0";
    paths = [
      pureview-probe
      pureview-parse-dump
      pureview-provision
      pureview-restore
      pureview-dng-receiver
      pureview-stream-rx
      pureview-tui
      pureview-lab
      pureview-lri-inspect
      pureview-lri-unpack
      pureview-lri-3d
      pureview-stabilize
      pureview-live-stab
      pureview-scan-merge
      pureview-lri-superres
      pureview-lri-hdr
      pureview-lri-bokeh
      pureview-lri-filters
      pkgs.android-tools
    ];
    meta = with lib; {
      description = "Complete 100% free unified Rust+wgpu+Ratatui host toolkit (13 studio/3D/computational photography tools + ADB/fastboot/recon/provisioning) for Nokia 9 PureView";
      platforms = platforms.linux;
    };
  };
in
{
  inherit
    pureview9-udev-rules
    pureview-probe
    pureview-parse-dump
    pureview-provision
    pureview-restore
    pureview-dng-receiver
    pureview-stream-rx
    pureview-tui
    pureview-lab
    pureview-lri-inspect
    pureview-lri-unpack
    pureview-lri-3d
    pureview-stabilize
    pureview-live-stab
    pureview-scan-merge
    pureview-lri-superres
    pureview-lri-hdr
    pureview-lri-bokeh
    pureview-lri-filters
    pureview9-tools
    ;
}
