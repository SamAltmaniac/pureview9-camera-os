{
  description = "PureView 9 Camera OS — Nokia 9 PureView (AOP_sprout) recon, appliance provisioning, Android app, and NixOS module";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      supportedSystems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    in
    {
      # Overlay adding pureview9-tools, pureview9-udev-rules, and individual pureview-* CLIs
      overlays.default = final: _prev:
        import ./nix/packages.nix {
          pkgs = final;
          src = self;
        };

      # NixOS module:
      #   hardware.pureview9.enable = true;
      #   hardware.pureview9.users = [ "youruser" ];
      #   services.pureview9-dng-receiver.enable = true; # optional
      nixosModules.default = import ./nix/nixos-module.nix { inherit self; };
      nixosModules.pureview9 = self.nixosModules.default;

      packages = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          pvPkgs = import ./nix/packages.nix {
            inherit pkgs;
            src = self;
          };
        in
        pvPkgs // {
          default = pvPkgs.pureview9-tools;
        });

      apps = forAllSystems (system:
        let
          pkgs = self.packages.${system};
        in
        {
          default = {
            type = "app";
            program = "${pkgs.pureview-probe}/bin/pureview-probe";
          };
          pureview-probe = {
            type = "app";
            program = "${pkgs.pureview-probe}/bin/pureview-probe";
          };
          pureview-parse-dump = {
            type = "app";
            program = "${pkgs.pureview-parse-dump}/bin/pureview-parse-dump";
          };
          pureview-provision = {
            type = "app";
            program = "${pkgs.pureview-provision}/bin/pureview-provision";
          };
          pureview-restore = {
            type = "app";
            program = "${pkgs.pureview-restore}/bin/pureview-restore";
          };
          pureview-dng-receiver = {
            type = "app";
            program = "${pkgs.pureview-dng-receiver}/bin/pureview-dng-receiver";
          };
          pureview-stream-rx = {
            type = "app";
            program = "${pkgs.pureview-stream-rx}/bin/pureview-stream-rx";
          };
          pureview-tui = {
            type = "app";
            program = "${pkgs.pureview-tui}/bin/pureview-tui";
          };
          pureview-lab = {
            type = "app";
            program = "${pkgs.pureview-lab}/bin/pureview-lab";
          };
          pureview-lri-inspect = {
            type = "app";
            program = "${pkgs.pureview-lri-inspect}/bin/pureview-lri-inspect";
          };
          pureview-lri-unpack = {
            type = "app";
            program = "${pkgs.pureview-lri-unpack}/bin/pureview-lri-unpack";
          };
          pureview-lri-3d = {
            type = "app";
            program = "${pkgs.pureview-lri-3d}/bin/pureview-lri-3d";
          };
          pureview-stabilize = {
            type = "app";
            program = "${pkgs.pureview-stabilize}/bin/pureview-stabilize";
          };
          pureview-stabilize-gyroflow =
            let
              pkgsUnfree = import nixpkgs {
                inherit system;
                config.allowUnfree = true;
              };
              gfWrapper = pkgsUnfree.stdenv.mkDerivation {
                pname = "pureview-stabilize-gyroflow";
                version = "1.0.0";
                src = self;
                nativeBuildInputs = [ pkgsUnfree.makeWrapper ];
                dontBuild = true;
                installPhase = ''
                  runHook preInstall
                  mkdir -p "$out/libexec/pureview-video" "$out/bin"
                  install -m 0755 tools/video/stabilize_video.py "$out/libexec/pureview-video/stabilize_video.py"
                  install -m 0755 tools/video/live_gyro_stab.py "$out/libexec/pureview-video/live_gyro_stab.py"
                  makeWrapper "${pkgsUnfree.python3}/bin/python3" "$out/bin/pureview-stabilize-gyroflow" \
                    --add-flags "$out/libexec/pureview-video/stabilize_video.py" \
                    --prefix PATH : "${pkgsUnfree.lib.makeBinPath [ pkgsUnfree.gyroflow pkgsUnfree.ffmpeg ]}" \
                    --prefix LD_LIBRARY_PATH : "/run/opengl-driver/lib"
                  runHook postInstall
                '';
              };
            in
            {
              type = "app";
              program = "${gfWrapper}/bin/pureview-stabilize-gyroflow";
            };
          pureview-live-stab = {
            type = "app";
            program = "${pkgs.pureview-live-stab}/bin/pureview-live-stab";
          };
        });

      devShells = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          pvPkgs = self.packages.${system};

          # Separate unfree nixpkgs instance used ONLY for the android-build devShell
          # (Android SDK requires accepting Google's SDK license).
          pkgsAndroid = import nixpkgs {
            inherit system;
            config = {
              allowUnfree = true;
              android_sdk.accept_license = true;
            };
          };

          # Separate unfree nixpkgs instance for the NVIDIA CUDA GPU 3D/L-RGB Lab shell.
          # Uses pre-built `torch-bin` wheel (bundles CUDA/cuDNN runtime libs, zero local
          # PyTorch compilation) while keeping numpy/scipy/pillow on cache.nixos.org.
          pkgsGpu = import nixpkgs {
            inherit system;
            config = {
              allowUnfree = true;
            };
          };

          gpuPython = pkgsGpu.python3.withPackages (ps: [
            ps.torch-bin
            ps.numpy
            ps.scipy
            ps.pillow
          ]);

          pureview-lri-3d-gpu = pkgsGpu.stdenv.mkDerivation {
            pname = "pureview-lri-3d-gpu";
            version = "1.0.0";
            src = self;
            nativeBuildInputs = [ pkgsGpu.makeWrapper ];
            dontBuild = true;
            installPhase = ''
              runHook preInstall
              mkdir -p "$out/libexec/pureview-lri" "$out/bin"
              install -m 0755 tools/lri/unpack_lri.py "$out/libexec/pureview-lri/unpack_lri.py"
              install -m 0755 tools/lri/lri_3d_lab.py "$out/libexec/pureview-lri/lri_3d_lab.py"
              makeWrapper "${gpuPython}/bin/python3" "$out/bin/pureview-lri-3d-gpu" \
                --add-flags "$out/libexec/pureview-lri/lri_3d_lab.py" \
                --prefix LD_LIBRARY_PATH : "/run/opengl-driver/lib"
              runHook postInstall
            '';
          };

          pureview-live-stab-gpu = pkgsGpu.stdenv.mkDerivation {
            pname = "pureview-live-stab-gpu";
            version = "1.0.0";
            src = self;
            nativeBuildInputs = [ pkgsGpu.makeWrapper ];
            dontBuild = true;
            installPhase = ''
              runHook preInstall
              mkdir -p "$out/libexec/pureview-video" "$out/bin"
              install -m 0755 tools/video/stabilize_video.py "$out/libexec/pureview-video/stabilize_video.py"
              install -m 0755 tools/video/live_gyro_stab.py "$out/libexec/pureview-video/live_gyro_stab.py"
              makeWrapper "${gpuPython}/bin/python3" "$out/bin/pureview-live-stab-gpu" \
                --add-flags "$out/libexec/pureview-video/live_gyro_stab.py" \
                --prefix PATH : "${pkgsGpu.lib.makeBinPath [ pkgsGpu.android-tools pkgsGpu.ffmpeg pkgsGpu.mpv ]}" \
                --prefix LD_LIBRARY_PATH : "/run/opengl-driver/lib"
              runHook postInstall
            '';
          };

          androidComposition = pkgsAndroid.androidenv.composeAndroidPackages {
            platformVersions = [ "34" ];
            buildToolsVersions = [ "34.0.0" ];
            includeEmulator = false;
            includeSystemImages = false;
            includeNDK = false;
          };
          androidSdk = androidComposition.androidsdk;
          aapt2Path = "${androidSdk}/libexec/android-sdk/build-tools/34.0.0/aapt2";
        in
        {
          # Default shell: fast, 100% free software — everything needed to connect the phone,
          # probe Light ASIC tags, inspect APKs/DNGs, provision the appliance, unpack/process
          # .lri captures (CPU fallback), stabilize clips, and receive NVDEC video + RAW16 DNGs.
          default = pkgs.mkShell {
            name = "pureview9-host-shell";
            packages = [
              pvPkgs.pureview9-tools
              pkgs.python3
              pkgs.ffmpeg
              pkgs.mpv
              pkgs.jadx
              pkgs.apktool
              pkgs.exiftool
              pkgs.jq
              pkgs.ripgrep
              pkgs.usbutils
            ];

            shellHook = ''
              echo "PureView 9 Camera OS — NixOS Host & RTX Vulkan Studio Shell (100% Free Rust+wgpu)"
              echo "  Tools: pureview-tui | pureview-lab (Vulkan GPU/Rayon) | pureview-lri-3d | pureview-lri-unpack | pureview-stabilize | pureview-live-stab"
              echo "  Utils: adb | fastboot | mpv (NVDEC) | ffmpeg | jadx | apktool | exiftool | lsusb"
              echo "  Build Android APK: nix develop .#android-build"
            '';
          };

          # NVIDIA RTX CUDA 3D Scanner, L-RGB Fusion & Real-Time Gyro Stab Lab shell (x86_64-linux):
          # Provides PyTorch CUDA (torch-bin) + pureview-lri-3d-gpu + pureview-live-stab-gpu + gyroflow.
          gpu-lab = pkgsGpu.mkShell {
            name = "pureview9-rtx-gpu-lab";
            packages = [
              pureview-lri-3d-gpu
              pureview-live-stab-gpu
              pvPkgs.pureview9-tools
              gpuPython
              pkgsGpu.gyroflow
              pkgsGpu.ffmpeg
              pkgsGpu.mpv
              pkgsGpu.exiftool
              pkgsGpu.jq
            ];

            shellHook = ''
              export LD_LIBRARY_PATH="/run/opengl-driver/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              echo "PureView 9 Camera OS — NVIDIA RTX CUDA 3D & Live Gyro Stab Lab"
              python3 -c 'import torch; dev = torch.cuda.get_device_name(0) if torch.cuda.is_available() else "CPU"; print(f"  PyTorch {torch.__version__} | CUDA: {torch.cuda.is_available()} ({dev})")' 2>/dev/null || true
              echo "  3D Scanner:      pureview-lri-3d-gpu ./StudioCaptures/raw/PV9_5CAM_*.lri --stereo-width 1200 --planes 96"
              echo "  Live RTX Stab:   pureview-live-stab-gpu --adb --v4l2 /dev/video10 --horizon-lock"
              echo "  Gyroflow CLI:    pureview-stabilize ./StudioCaptures/PV9_*.mkv --horizon-lock"
            '';
          };

          # Full Android build shell (x86_64-linux recommended for Android SDK build-tools):
          # Configures ANDROID_HOME, JDK 17, Gradle, and NixOS-patched aapt2 override.
          android-build = pkgsAndroid.mkShell {
            name = "pureview9-android-build-shell";
            packages = [
              pvPkgs.pureview9-tools
              pkgsAndroid.jdk17
              pkgsAndroid.gradle
              androidSdk
              pkgsAndroid.python3
              pkgsAndroid.jadx
              pkgsAndroid.exiftool
            ];

            ANDROID_HOME = "${androidSdk}/libexec/android-sdk";
            ANDROID_SDK_ROOT = "${androidSdk}/libexec/android-sdk";
            JAVA_HOME = "${pkgsAndroid.jdk17}";
            GRADLE_OPTS = "-Dorg.gradle.project.android.aapt2FromMavenOverride=${aapt2Path}";

            shellHook = ''
              echo "PureView 9 Camera OS — Android Build Shell (JDK 17 + SDK 34 + NixOS aapt2)"
              echo "  ANDROID_HOME=$ANDROID_HOME"
              echo "  Build & test APK: gradle testDebugUnitTest assembleDebug"
            '';
          };
        });
    };
}
