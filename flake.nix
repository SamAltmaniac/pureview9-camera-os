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
          pureview-live-stab = {
            type = "app";
            program = "${pkgs.pureview-live-stab}/bin/pureview-live-stab";
          };
          pureview-scan-merge = {
            type = "app";
            program = "${pkgs.pureview-scan-merge}/bin/pureview-scan-merge";
          };
          pureview-lri-superres = {
            type = "app";
            program = "${pkgs.pureview-lri-superres}/bin/pureview-lri-superres";
          };
          pureview-lri-hdr = {
            type = "app";
            program = "${pkgs.pureview-lri-hdr}/bin/pureview-lri-hdr";
          };
          pureview-lri-bokeh = {
            type = "app";
            program = "${pkgs.pureview-lri-bokeh}/bin/pureview-lri-bokeh";
          };
          pureview-lri-filters = {
            type = "app";
            program = "${pkgs.pureview-lri-filters}/bin/pureview-lri-filters";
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
          # Default shell: fast, 100% free software — unified native Rust + wgpu Vulkan
          # studio suite (all 8 host tools), ADB/fastboot, mpv NVDEC, ffmpeg, exiftool, jadx.
          default = pkgs.mkShell {
            name = "pureview9-host-shell";
            packages = [
              pvPkgs.pureview9-tools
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
              echo "  Tools: pureview-tui | pureview-stream-rx | pureview-dng-receiver | pureview-lri-3d | pureview-lri-unpack | pureview-stabilize | pureview-live-stab"
              echo "  Utils: adb | fastboot | mpv (NVDEC) | ffmpeg | jadx | apktool | exiftool | lsusb"
              echo "  Build Android APK: nix develop .#android-build"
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
