{
  description = "Handfast — clean-room, Rust-native KDE Connect implementation for Linux and Windows";

  nixConfig = {
    extra-substituters = [
      "https://handfast.cachix.org"
    ];
    extra-trusted-public-keys = [
      "handfast.cachix.org-1:+WSm4WYHGJQgIobEehl75cQU1Sm5JMd9I8NKqCJu1fg="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = lib.genAttrs supportedSystems;
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      overlays.default = final: _prev: {
        handfast = final.callPackage ./nix/package.nix { };
      };

      nixosModules = {
        handfast = import ./nix/nixos-module.nix { inherit self; };
        default = self.nixosModules.handfast;
      };

      homeManagerModules = {
        handfast = import ./nix/hm-module.nix { inherit self; };
        default = self.homeManagerModules.handfast;
      };

      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          handfast = pkgs.callPackage ./nix/package.nix { };
        in
        {
          inherit handfast;
          default = handfast;
        }
      );

      apps = forAllSystems (system: {
        handfast = {
          type = "app";
          program = lib.getExe self.packages.${system}.handfast;
          meta.description = "Handfast KDE Connect daemon, CLI, and desktop studio";
        };
        default = self.apps.${system}.handfast;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          handfast = self.packages.${system}.handfast;
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ handfast ];
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              wl-clipboard
              xclip
              xsel
              libnotify
              playerctl
              wireplumber
              xdotool
              xdg-utils
            ];
            LD_LIBRARY_PATH = lib.makeLibraryPath handfast.runtimeLibs;
          };
        }
      );

      checks = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          handfastPkg = self.packages.${system}.handfast;

          nixosEval = lib.nixosSystem {
            inherit system;
            modules = [
              self.nixosModules.default
              {
                boot.loader.grub.enable = false;
                fileSystems."/" = {
                  device = "/dev/sda1";
                  fsType = "ext4";
                };
                system.stateVersion = "24.11";
                services.handfast = {
                  enable = true;
                  openFirewall = true;
                  autostart = true;
                  withDesktopTools = true;
                };
              }
            ];
          };

          hmTomlPreview = (import ./nix/hm-module.nix { inherit self; });
          hmSampleEval = lib.evalModules {
            modules = [
              hmTomlPreview
              (
                { lib, ... }:
                {
                  options = {
                    home.packages = lib.mkOption {
                      type = lib.types.listOf lib.types.package;
                      default = [ ];
                    };
                    xdg = {
                      dataHome = lib.mkOption {
                        type = lib.types.str;
                        default = "/home/alice/.local/share";
                      };
                      dataFile = lib.mkOption {
                        type = lib.types.attrsOf lib.types.anything;
                        default = { };
                      };
                      configFile = lib.mkOption {
                        type = lib.types.attrsOf lib.types.anything;
                        default = { };
                      };
                    };
                    systemd.user.services = lib.mkOption {
                      type = lib.types.attrsOf lib.types.anything;
                      default = { };
                    };
                  };
                  config = {
                    _module.args.pkgs = pkgs;
                    services.handfast = {
                      enable = true;
                      autostartGui = true;
                      settings = {
                        runcommand.commands = "lock:Lock Session:loginctl lock-session";
                        sendnotifications.apps = [
                          "firefox"
                          "thunderbird"
                        ];
                        contacts.directory = "/home/alice/Contacts";
                        mmtelephony.enabled = true;
                      };
                    };
                  };
                }
              )
            ];
          };
        in
        {
          handfast = handfastPkg;

          nixos-module-eval =
            assert builtins.elem 1716 nixosEval.config.networking.firewall.allowedUDPPorts;
            assert builtins.elem {
              from = 1716;
              to = 1764;
            } nixosEval.config.networking.firewall.allowedTCPPortRanges;
            assert nixosEval.config.systemd.user.services ? handfast;
            assert builtins.elem "https://handfast.cachix.org" nixosEval.config.nix.settings.substituters;
            assert builtins.elem
              "handfast.cachix.org-1:+WSm4WYHGJQgIobEehl75cQU1Sm5JMd9I8NKqCJu1fg="
              nixosEval.config.nix.settings.trusted-public-keys;
            pkgs.runCommand "handfast-nixos-module-eval" { } ''
              echo "verified nixosModules.handfast firewall, Cachix settings, and systemd.user.services.handfast" > "$out"
            '';

          hm-module-eval =
            let
              renderedToml = hmSampleEval.config.xdg.dataFile."handfast/plugins.toml".text;
            in
            assert hmSampleEval.config.systemd.user.services ? handfast;
            assert hmSampleEval.config.xdg.configFile ? "autostart/handfast-autostart.desktop";
            assert lib.hasInfix "[runcommand]" renderedToml;
            assert lib.hasInfix "apps = \"firefox,thunderbird\"" renderedToml;
            assert lib.hasInfix "enabled = true" renderedToml;
            pkgs.runCommand "handfast-hm-module-eval" { } ''
              echo "verified homeManagerModules.handfast plugins.toml and systemd user service" > "$out"
            '';
        }
      );
    };
}
