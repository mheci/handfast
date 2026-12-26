# Changelog

All notable changes to Handfast are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0] - 2026-12-26

### Features

- feat: Linux Rune GUI rewrite, WinUI 3 polish, seamless installer, and Handfast branding (#328) (`cbb28d1`)

### Fixes & Performance

- fix(deps): update cargo runtime minor and patch dependencies (#334) (`f1be73d`)
- fix(winui-deps): update dependency microsoft.windowsappsdk to v2 (#327) (`383956d`)
- fix(winui-deps): update dependency microsoft.windowsappsdk to 1.8.260921001 (#325) (`56911de`)
- fix(deps): update rust crate tokio to 1.55.0 (#329) (`a7a609d`)

### Maintenance

- chore(ci): update github actions and ci containers (#338) (`fcdc372`)
- chore(ci): update dependency rust to nightly-2026-12-25 (#337) (`4203b61`)
- chore(ci): update taiki-e/install-action digest to f3a5dec (#336) (`5ded597`)
- chore(ci): update dependency rust to nightly-2026-12-24 (#335) (`1ad6523`)
- chore(ci): update github actions and ci containers (#333) (`b9e0435`)
- chore(deps): lock file maintenance (#330) (`931b0c1`)
- chore(ci): update github actions and ci containers (#332) (`76ecdea`)
- chore(ci): update github actions and ci containers (#326) (`192b1fc`)
- chore(ci): update dependency rust to nightly-2026-12-21 (#331) (`bd1050b`)
- chore(fuzz): update fuzz cargo dependencies (#324) (`157fde0`)
- chore(ci): update dependency dotnet-sdk to v10.0.405 (#323) (`cb30269`)

### Added
- Windows 11 `.msi` installer branding (`ARPPRODUCTICON`, Start Menu shortcut AUMID), immediate post-install daemon startup (`ServiceStart`), per-user WinUI 3 tray logon autostart (`HKCU\...\Run\Handfast`), and silent opt-out via `ENABLE_AUTOSTART=0`.
- Console-free Windows 11 daemon logon execution when launched from Task Scheduler with `--log-file` as the sole console process, plus `HKCU\...\Run` tray autostart registration in `handfast service install` / cleanup in `handfast service uninstall`.
- Multi-distro Linux packaging for **Debian 13 (Trixie)**, **Debian 12 (Bookworm)**, **Ubuntu 26.04 LTS**, **Ubuntu 24.04 LTS**, **Fedora (`.rpm`)**, and **Arch Linux (`.pkg.tar.zst`)**, including FreeDesktop `.desktop` launcher, autostart entry, and scalable SVG icon.
- First-class **NixOS Flake** (`flake.nix`, `nixosModules.handfast`, `homeManagerModules.handfast`, `overlays.default`, `devShells.default`, and `checks`).
- Automated Conventional Commit release cuts (`.github/workflows/auto-release.yml` + `xtask bump-version` + reusable `release.yml`) and Mend Renovate (`renovate.json`) covering Cargo, WinUI NuGet, Nix flake inputs, and digest-pinned GitHub Actions.
- [SECURITY.md](SECURITY.md) documenting threat model, transport/IPC/filesystem defenses, and vulnerability reporting.
- `handfast doctor [--json] [--compact-store]` CLI subcommand and `BridgeOp::RunDoctor` C-ABI op reporting daemon reachability, state-directory/ACL checks, single-transaction `Store::stats()`, firewall rules, autostart status, and host `DesktopCapabilities` with zero secrets or PII.
- End-to-end transfer cancellation (`ControlRequest::CancelTransfer` / `BridgeOp::CancelTransfer`) across active inbound receives (removing incomplete `.part` files), queued slots, and active outbound sends, paired with enriched `TransferSummary` (`filename`, `direction`).
- Extended MPRIS remote controls (`MprisSetPosition`, `MprisSetLoopStatus`, `MprisSetShuffle`) and `RemotePlayerTelemetry.{loop_status, shuffle}`.
- WinUI 3 ergonomics and UX upgrades: URL, plain-text, and folder drag-and-drop, SMS contact name resolution, virtualized `ListView` feeds, per-transfer cancel UI, MPRIS seek/loop/shuffle controls, and one-click redacted diagnostics report export.

### Changed
- **Linux Desktop Studio Rewritten in Rune**: Replaced the Linux `gui` stack end to end with `anomalyco/rune` and `rune-kit` (`#[cfg(all(feature = "gui", not(windows)))]`, with zero Rune crates compiled on Windows), delivering all 8 workspaces with Vulkan GPU rendering and `cpu-boot` software rasterizer fallback across Wayland and X11, D-Bus `StatusNotifierItem` system tray (`AppSpec::tray` + `WindowSpec::hide_on_close`), XDG Desktop Portal file/folder pickers (`native-file-dialog`), AT-SPI2 accessibility (`accessibility`), virtualized SMS/contacts/log lists, progressive-disclosure `advanced_mode`, and deterministic `rune::Runtime` headless + `a11y_audit` test coverage.
- **Performance & Idle Efficiency**: Event-driven Windows clipboard/power watcher (`DesktopChangeWatch` via `WM_CLIPBOARDUPDATE`/`WM_POWERBROADCAST`), lazily-spawned `30 s` idle-exiting Windows Toast PowerShell worker (`0 MB` / `0` threads idle, `scenario="alarm"` for critical alerts), Zero-XAML `--minimized` WinUI 3 tray cold start, runtime `5 MiB` `RotatingLogWriter` log rotation, automatic startup `redb` compaction (`> 2 MiB` threshold), per-plugin `DeviceHost` deadline scheduling (disarming idle session timers when no plugin needs polling), suspended discovery announce timers while links are active, single-threaded daemon Tokio runtime, bounded `512 KiB` `redb` cache with single-transaction GUI/override queries, persistent keep-alive control IPC with reusable framing buffers and `GuiSnapshotIfChanged`, `Condvar`-backed `tray_wait_events`, and WinUI 3 minute-granularity uptime / background polling / tray visual-tree unload.
- **Packaging & Security Hardening**: Enabled WiX `CompressionLevel="high"` LZX CAB compression, `.pdb` pruning, `.pdb`-zero harvested `winui.wxs` verification, and `handfast.wxs` invariant unit tests in `xtask`; added `LockPersonality`, `RestrictRealtime`, `RestrictSUIDSGID`, and `SystemCallArchitectures=native` across Linux systemd units and Nix modules; added `wireplumber`/`xdotool` to Debian `Recommends`; enforced `4 MiB` C-ABI FFI request caps, `:443`-only updater URL validation, `HANDFAST_HEADLESS_DESKTOP=1` integration-test isolation, timeouts/validation across Linux desktop adapters, and Windows reserved-name + NTFS ADS filename sanitization across `share` and `sms`.

## [0.3.0] - 2026-12-20

### Added
- Unified `handfast` binary replacing `handfastd` and `hfctl` (daemon, CLI, local control IPC, autostart service manager, self-updater, and desktop studio).
- Native Windows 11 **WinUI 3** 8-workspace Fluent desktop studio (`ui/winui`, Windows App SDK 1.6, `.NET 10`) backed by `handfast_daemon.dll` C-ABI JSON bridge, with zero `egui`/`eframe` compiled on Windows, plus native Win32 `Shell_NotifyIconW` system tray and single-instance activation.
- Native Linux `egui`/`eframe` 8-workspace desktop studio (`--features gui`) with persistent `gui.toml` preferences, single-instance activation, and off-thread `zenity`/`kdialog` pickers.
- Native Windows Win32/WinRT desktop adapters for Battery, Clipboard, Toast Notifications, Shell URL opening, Screensaver Inhibit, Workstation Lock, and Remote Input (`SendInput`).
- Protocol v7/v8 pairing with 8-character uppercase hex `verificationKey` SAS codes, live hardware interop verified against official KDE Connect Android 1.37.6 on Windows 11 x64, and all 31 KDE Connect plugin wire contracts.
- Deepened core architecture (`PluginConfig`, `ControlClient`/`ControlPool`, `Desktop::detect`, `pairing::pin_peer`/`PeerRegistry`, WinUI `AppController` seams, and headless `ui/winui-tests` interface suite).

## [0.2.0] - 2026-11-15

### Added
- Clean-room Rust rewrite of the KDE Connect protocol stack (`handfast-proto`, `handfast-net`, `handfast-runtime`, `handfast-plugins`, `handfast-desktop`, `handfast-store`, `handfast-testkit`, `handfast-daemon`).
- Independent `handfast-testkit` peer with golden vectors and TLS 1.2/1.3 + payload self-tests.

## [0.1.1] - 2026-09-01

### Fixed
- Early prototype stability and packaging fixes.

## [0.1.0] - 2026-08-15

### Added
- Initial Handfast prototype release.
