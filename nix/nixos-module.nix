{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.handfast;
  defaultPkg = self.packages.${pkgs.stdenv.hostPlatform.system}.handfast;
  desktopTools = with pkgs; [
    wl-clipboard
    xclip
    xsel
    libnotify
    playerctl
    wireplumber
    xdotool
    xdg-utils
    systemd
  ];
in
{
  options.services.handfast = {
    enable = lib.mkEnableOption "Handfast";

    package = lib.mkOption {
      type = lib.types.package;
      default = defaultPkg;
      defaultText = lib.literalExpression "inputs.handfast.packages.\${pkgs.stdenv.hostPlatform.system}.handfast";
      description = "The Handfast package to install and run.";
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Open UDP port 1716 and TCP ports 1716-1764 in the NixOS firewall for KDE Connect discovery, TLS control links, and payload transfers.";
    };

    autostart = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Register and enable the per-user Handfast systemd service for graphical sessions.";
    };

    withDesktopTools = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Provide standard Wayland/X11 desktop integration binaries (wl-clipboard, xclip, xsel, libnotify, playerctl, wireplumber, xdotool, xdg-utils) on the user service PATH.";
    };

    useCachix = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Configure Nix to pull pre-built Handfast binaries from https://handfast.cachix.org.";
    };
  };

  config = lib.mkIf cfg.enable {
    nix.settings = lib.mkIf cfg.useCachix {
      substituters = lib.mkAfter [ "https://handfast.cachix.org" ];
      trusted-public-keys = lib.mkAfter [
        "handfast.cachix.org-1:+WSm4WYHGJQgIobEehl75cQU1Sm5JMd9I8NKqCJu1fg="
      ];
    };

    environment.systemPackages = [ cfg.package ];

    networking.firewall = lib.mkIf cfg.openFirewall {
      allowedUDPPorts = [ 1716 ];
      allowedTCPPortRanges = [
        {
          from = 1716;
          to = 1764;
        }
      ];
    };

    systemd.user.services.handfast = lib.mkIf cfg.autostart {
      description = "Handfast";
      documentation = [ "https://github.com/mheci/handfast" ];
      after = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      wantedBy = [ "default.target" ];
      path = lib.optionals cfg.withDesktopTools desktopTools;
      serviceConfig = {
        Type = "simple";
        ExecStart = "${lib.getExe cfg.package} daemon";
        Restart = "on-failure";
        RestartSec = 5;
        NoNewPrivileges = true;
        LockPersonality = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        RestrictAddressFamilies = [
          "AF_UNIX"
          "AF_INET"
          "AF_INET6"
        ];
      };
    };
  };
}
