{ self }:
{ config, lib, pkgs, ... }:

let
  cfgHw = config.hardware.pureview9;
  cfgSvc = config.services.pureview9-dng-receiver;
  pvPkgs = import ./packages.nix {
    inherit pkgs;
    src = self;
  };
in
{
  options = {
    hardware.pureview9 = {
      enable = lib.mkEnableOption "Nokia 9 PureView (AOP_sprout) USB/ADB/Fastboot/EDL udev rules and host tools";

      installTools = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Install pureview9-tools (pureview-probe, pureview-parse-dump, pureview-provision,
          pureview-restore, pureview-dng-receiver, and android-tools adb/fastboot) system-wide.
        '';
      };

      users = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        example = [ "alice" ];
        description = ''
          Local users to add to the 'adbusers' group for non-root ADB/Fastboot/EDL access
          (in addition to systemd-logind uaccess for active desktop sessions).
        '';
      };

      virtualWebcam = {
        enable = lib.mkEnableOption "v4l2loopback virtual webcam (/dev/video10) for PureView 9 tethered studio streaming";

        videoNr = lib.mkOption {
          type = lib.types.int;
          default = 10;
          description = "V4L2 device number (e.g. 10 -> /dev/video10).";
        };

        cardLabel = lib.mkOption {
          type = lib.types.str;
          default = "PureView 9 Studio Camera";
          description = "Human-readable V4L2 device label shown in OBS, browsers, and OpenCV.";
        };
      };
    };

    services.pureview9-dng-receiver = {
      enable = lib.mkEnableOption "PureView 9 wireless RAW DNG auto-upload HTTP receiver daemon";

      outputDir = lib.mkOption {
        type = lib.types.path;
        default = "/var/lib/pureview9-captures";
        description = "Directory where incoming .dng and .jpg files are stored in YYYY-MM-DD subfolders.";
      };

      host = lib.mkOption {
        type = lib.types.str;
        default = "0.0.0.0";
        description = "Bind address for the HTTP receiver.";
      };

      port = lib.mkOption {
        type = lib.types.port;
        default = 9090;
        description = "TCP port for the HTTP receiver.";
      };

      tokenFile = lib.mkOption {
        type = lib.types.nullOr lib.types.path;
        default = null;
        example = "/run/secrets/pureview9-upload-token";
        description = ''
          Optional path to a file containing a single-line Bearer/X-Appliance-Token secret.
          Read at service startup so the secret is never written into the Nix store.
        '';
      };

      openFirewall = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = "Open the receiver TCP port in the NixOS firewall.";
      };

      user = lib.mkOption {
        type = lib.types.str;
        default = "pureview9";
        description = "System user under which the DNG receiver runs.";
      };

      group = lib.mkOption {
        type = lib.types.str;
        default = "pureview9";
        description = "System group under which the DNG receiver runs.";
      };
    };
  };

  config = lib.mkMerge [
    (lib.mkIf cfgHw.enable {
      # Provide adbusers group and udev rules for FIH/HMD/Nokia/Google/Qualcomm USB IDs
      users.groups.adbusers = { };

      users.users = lib.genAttrs cfgHw.users (_: {
        extraGroups = [ "adbusers" ];
      });

      services.udev.packages = [
        pkgs.android-udev-rules
        pvPkgs.pureview9-udev-rules
      ];

      environment.systemPackages = lib.mkIf cfgHw.installTools [
        pvPkgs.pureview9-tools
      ];
    })

    (lib.mkIf cfgHw.virtualWebcam.enable {
      boot.extraModulePackages = [ config.boot.kernelPackages.v4l2loopback ];
      boot.kernelModules = [ "v4l2loopback" ];
      boot.extraModprobeConfig = ''
        options v4l2loopback devices=1 video_nr=${toString cfgHw.virtualWebcam.videoNr} card_label="${cfgHw.virtualWebcam.cardLabel}" exclusive_caps=1
      '';
    })

    (lib.mkIf cfgSvc.enable {
      users.users = lib.mkIf (cfgSvc.user == "pureview9") {
        pureview9 = {
          isSystemUser = true;
          group = cfgSvc.group;
          home = cfgSvc.outputDir;
          createHome = true;
        };
      };

      users.groups = lib.mkIf (cfgSvc.group == "pureview9") {
        pureview9 = { };
      };

      networking.firewall.allowedTCPPorts = lib.mkIf cfgSvc.openFirewall [ cfgSvc.port ];

      systemd.tmpfiles.rules = [
        "d ${cfgSvc.outputDir} 0750 ${cfgSvc.user} ${cfgSvc.group} -"
      ];

      systemd.services.pureview9-dng-receiver = {
        description = "PureView 9 Camera OS Wireless DNG Receiver";
        after = [ "network-online.target" ];
        wants = [ "network-online.target" ];
        wantedBy = [ "multi-user.target" ];

        serviceConfig = {
          Type = "simple";
          User = cfgSvc.user;
          Group = cfgSvc.group;
          Restart = "on-failure";
          RestartSec = "5s";
          ReadWritePaths = [ cfgSvc.outputDir ];
          NoNewPrivileges = true;
          PrivateTmp = true;
          ProtectSystem = "strict";
          ProtectHome = !(lib.hasPrefix "/home/" (toString cfgSvc.outputDir));
        };

        script = ''
          TOKEN_ARGS=()
          ${lib.optionalString (cfgSvc.tokenFile != null) ''
            if [ -r ${lib.escapeShellArg (toString cfgSvc.tokenFile)} ]; then
              TOKEN="$(${pkgs.coreutils}/bin/tr -d '\r\n' < ${lib.escapeShellArg (toString cfgSvc.tokenFile)})"
              TOKEN_ARGS+=(--token "$TOKEN")
            fi
          ''}
          exec ${pvPkgs.pureview-dng-receiver}/bin/pureview-dng-receiver \
            ${lib.escapeShellArg (toString cfgSvc.outputDir)} \
            --host ${lib.escapeShellArg cfgSvc.host} \
            --port ${toString cfgSvc.port} \
            "''${TOKEN_ARGS[@]}"
        '';
      };
    })
  ];
}
