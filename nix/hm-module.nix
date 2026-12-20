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

  scalarType = lib.types.oneOf [
    lib.types.str
    lib.types.bool
    lib.types.int
    (lib.types.listOf lib.types.str)
  ];

  escapeTomlBasic =
    s:
    builtins.replaceStrings
      [
        "\\"
        "\""
        "\t"
        "\n"
        "\r"
      ]
      [
        "\\\\"
        "\\\""
        "\\t"
        "\\n"
        "\\r"
      ]
      s;

  renderScalar =
    v:
    if builtins.isBool v then
      (if v then "true" else "false")
    else if builtins.isInt v then
      toString v
    else if builtins.isList v then
      "\"${escapeTomlBasic (lib.concatStringsSep "," v)}\""
    else
      "\"${escapeTomlBasic v}\"";

  renderSection =
    name: entries:
    let
      keys = builtins.attrNames entries;
      lines = map (k: "${k} = ${renderScalar entries.${k}}") keys;
    in
    lib.concatStringsSep "\n" ([ "[${name}]" ] ++ lines);

  renderPluginsToml =
    sections:
    let
      names = builtins.filter (n: sections.${n} != { }) (builtins.attrNames sections);
    in
    (lib.concatStringsSep "\n\n" (map (n: renderSection n sections.${n}) names)) + "\n";

  hasSettings = cfg.settings != { };
  configPath = "${config.xdg.dataHome}/handfast/plugins.toml";

  desktopTools = with pkgs; [
    wl-clipboard
    xclip
    libnotify
    playerctl
    wireplumber
    xdotool
    xdg-utils
    systemd
  ];

  daemonArgs =
    [
      (lib.getExe cfg.package)
      "daemon"
    ]
    ++ lib.optionals hasSettings [
      "--config-file"
      configPath
    ]
    ++ cfg.extraArgs;
in
{
  options.services.handfast = {
    enable = lib.mkEnableOption "Handfast KDE Connect user daemon and optional desktop autostart";

    package = lib.mkOption {
      type = lib.types.package;
      default = defaultPkg;
      defaultText = lib.literalExpression "inputs.handfast.packages.\${pkgs.stdenv.hostPlatform.system}.handfast";
      description = "The Handfast package to install into the Home Manager profile.";
    };

    autostartDaemon = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Run `handfast daemon` automatically as a systemd user service.";
    };

    autostartGui = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Install an XDG autostart desktop entry launching `handfast gui --minimized` at graphical login.";
    };

    withDesktopTools = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Expose Wayland/X11 helper tools (wl-clipboard, xclip, libnotify, playerctl, wireplumber, xdotool, xdg-utils) on the user service PATH.";
    };

    settings = lib.mkOption {
      type = lib.types.attrsOf (lib.types.attrsOf scalarType);
      default = { };
      example = {
        runcommand.commands = "lock:Lock Session:loginctl lock-session";
        sendnotifications.apps = [
          "firefox"
          "thunderbird"
        ];
        contacts.directory = "/home/alice/Contacts";
        mmtelephony.enabled = true;
      };
      description = "Declarative `plugins.toml` sections rendered to `$XDG_DATA_HOME/handfast/plugins.toml`.";
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Additional command-line arguments passed to `handfast daemon`.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    xdg.dataFile = lib.mkIf hasSettings {
      "handfast/plugins.toml".text = renderPluginsToml cfg.settings;
    };

    xdg.configFile = lib.mkIf cfg.autostartGui {
      "autostart/handfast-autostart.desktop".text = ''
        [Desktop Entry]
        Type=Application
        Version=1.5
        Name=Handfast
        Comment=Start Handfast minimized in the background at desktop login
        Exec=${lib.getExe cfg.package} gui --minimized
        TryExec=${lib.getExe cfg.package}
        Icon=handfast
        Terminal=false
        Categories=Network;FileTransfer;Utility;
        StartupNotify=false
        X-GNOME-Autostart-enabled=true
        X-KDE-autostart-after=panel
      '';
    };

    systemd.user.services.handfast = lib.mkIf cfg.autostartDaemon {
      Unit = {
        Description = "Handfast KDE Connect daemon";
        Documentation = "https://github.com/mheci/handfast";
        After = [ "graphical-session.target" ];
        PartOf = [ "graphical-session.target" ];
      };

      Service = {
        Type = "simple";
        ExecStart = lib.escapeShellArgs daemonArgs;
        Restart = "on-failure";
        RestartSec = 5;
        NoNewPrivileges = true;
        LockPersonality = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        RestrictAddressFamilies = "AF_UNIX AF_INET AF_INET6";
      }
      // lib.optionalAttrs cfg.withDesktopTools {
        Environment = [
          "PATH=${lib.makeBinPath desktopTools}:/run/current-system/sw/bin:/usr/bin:/bin"
        ];
      };

      Install = {
        WantedBy = [ "default.target" ];
      };
    };
  };
}
