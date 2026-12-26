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

  pureview-dng-receiver = stdenv.mkDerivation {
    pname = "pureview-dng-receiver";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-companion" "$out/bin"
      install -m 0755 tools/companion/pc_dng_receiver.py "$out/libexec/pureview-companion/pc_dng_receiver.py"
      makeWrapper "${pkgs.python3}/bin/python3" "$out/bin/pureview-dng-receiver" \
        --add-flags "$out/libexec/pureview-companion/pc_dng_receiver.py"
      runHook postInstall
    '';

    meta = with lib; {
      description = "LAN HTTP/WebDAV receiver for wireless RAW DNG auto-upload from PureView 9 Camera OS";
      platforms = platforms.linux;
      mainProgram = "pureview-dng-receiver";
    };
  };

  pureview-stream-rx = stdenv.mkDerivation {
    pname = "pureview-stream-rx";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-companion" "$out/bin"
      install -m 0755 tools/companion/pureview_stream_rx.py "$out/libexec/pureview-companion/pureview_stream_rx.py"
      makeWrapper "${pkgs.python3}/bin/python3" "$out/bin/pureview-stream-rx" \
        --add-flags "$out/libexec/pureview-companion/pureview_stream_rx.py" \
        --prefix PATH : "${lib.makeBinPath [ pkgs.android-tools pkgs.ffmpeg pkgs.mpv ]}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Ultra-low-latency PV9S USB-C/Wi-Fi studio receiver (NVIDIA NVDEC, v4l2loopback, MKV+Gyroflow, RAW DNG)";
      platforms = platforms.linux;
      mainProgram = "pureview-stream-rx";
    };
  };

  pureview-tui = pkgs.buildGoModule {
    pname = "pureview-tui";
    version = "1.0.0";
    src = "${src}/tools/tui";
    vendorHash = null;

    nativeBuildInputs = [ makeWrapper ];

    postInstall = ''
      wrapProgram "$out/bin/pureview-tui" \
        --prefix PATH : "${lib.makeBinPath [ pkgs.android-tools pkgs.ffmpeg pkgs.mpv pkgs.xdg-utils ]}"
    '';

    meta = with lib; {
      description = "AOP-09 Beholder Array — Charmbracelet Bubble Tea sci-fi telemetry deck & RTX NVDEC studio controller";
      platforms = platforms.linux;
      mainProgram = "pureview-tui";
    };
  };

  pureview-lri-inspect = stdenv.mkDerivation {
    pname = "pureview-lri-inspect";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-lri" "$out/bin"
      install -m 0755 tools/lri/inspect_lri.py "$out/libexec/pureview-lri/inspect_lri.py"
      makeWrapper "${pkgs.python3}/bin/python3" "$out/bin/pureview-lri-inspect" \
        --add-flags "$out/libexec/pureview-lri/inspect_lri.py"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Inspector for Nokia 9 PureView Light .lri (LELR) 5-camera raw containers";
      platforms = platforms.linux;
      mainProgram = "pureview-lri-inspect";
    };
  };

  lriPython = pkgs.python3.withPackages (ps: [ ps.numpy ps.scipy ps.pillow ]);

  pureview-lri-unpack = stdenv.mkDerivation {
    pname = "pureview-lri-unpack";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-lri" "$out/bin"
      install -m 0755 tools/lri/unpack_lri.py "$out/libexec/pureview-lri/unpack_lri.py"
      makeWrapper "${lriPython}/bin/python3" "$out/bin/pureview-lri-unpack" \
        --add-flags "$out/libexec/pureview-lri/unpack_lri.py"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Unpack Nokia 9 PureView 5-sensor Light .lri containers into 5x 16-bit Adobe DNGs, previews, 3D baseline contact sheet, and calibration.json";
      platforms = platforms.linux;
      mainProgram = "pureview-lri-unpack";
    };
  };

  pureview-lri-3d = stdenv.mkDerivation {
    pname = "pureview-lri-3d";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-lri" "$out/bin"
      install -m 0755 tools/lri/unpack_lri.py "$out/libexec/pureview-lri/unpack_lri.py"
      install -m 0755 tools/lri/lri_3d_lab.py "$out/libexec/pureview-lri/lri_3d_lab.py"
      makeWrapper "${lriPython}/bin/python3" "$out/bin/pureview-lri-3d" \
        --add-flags "$out/libexec/pureview-lri/lri_3d_lab.py"
      runHook postInstall
    '';

    meta = with lib; {
      description = "5-camera computational 3D scanner & L-RGB fusion lab for Nokia 9 PureView .lri captures (metric depth, binary .ply point cloud, normals, 5-sensor L-RGB fusion)";
      platforms = platforms.linux;
      mainProgram = "pureview-lri-3d";
    };
  };

  pureview-stabilize = stdenv.mkDerivation {
    pname = "pureview-stabilize";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-video" "$out/bin"
      install -m 0755 tools/video/stabilize_video.py "$out/libexec/pureview-video/stabilize_video.py"
      install -m 0755 tools/video/live_gyro_stab.py "$out/libexec/pureview-video/live_gyro_stab.py"
      makeWrapper "${lriPython}/bin/python3" "$out/bin/pureview-stabilize" \
        --add-flags "$out/libexec/pureview-video/stabilize_video.py" \
        --prefix PATH : "${lib.makeBinPath [ pkgs.ffmpeg ]}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Auto-stabilizer & factory Nokia 9 Gyroflow lens profile generator (built-in 200Hz .gcsv gyro warp, Gyroflow CLI if present, and FFmpeg vidstab NVENC)";
      platforms = platforms.linux;
      mainProgram = "pureview-stabilize";
    };
  };

  pureview-live-stab = stdenv.mkDerivation {
    pname = "pureview-live-stab";
    version = "1.0.0";
    inherit src;

    nativeBuildInputs = [ makeWrapper ];
    dontBuild = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/libexec/pureview-video" "$out/bin"
      install -m 0755 tools/video/stabilize_video.py "$out/libexec/pureview-video/stabilize_video.py"
      install -m 0755 tools/video/live_gyro_stab.py "$out/libexec/pureview-video/live_gyro_stab.py"
      makeWrapper "${lriPython}/bin/python3" "$out/bin/pureview-live-stab" \
        --add-flags "$out/libexec/pureview-video/live_gyro_stab.py" \
        --prefix PATH : "${lib.makeBinPath [ pkgs.android-tools pkgs.ffmpeg pkgs.mpv ]}"
      runHook postInstall
    '';

    meta = with lib; {
      description = "Real-time low-latency gyro stabilizer for live Nokia 9 PureView PV9S video streams (v4l2loopback / mpv / MKV)";
      platforms = platforms.linux;
      mainProgram = "pureview-live-stab";
    };
  };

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
      pureview-lri-inspect
      pureview-lri-unpack
      pureview-lri-3d
      pureview-stabilize
      pureview-live-stab
      pkgs.android-tools
    ];
    meta = with lib; {
      description = "Complete host toolkit (ADB/fastboot + recon, provisioning, rollback, Bubble Tea sci-fi TUI, LRI 3D scanner & fusion lab, video stabilizers, PV9S studio receiver, and DNG receiver) for Nokia 9 PureView";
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
    pureview-lri-inspect
    pureview-lri-unpack
    pureview-lri-3d
    pureview-stabilize
    pureview-live-stab
    pureview9-tools
    ;
}
