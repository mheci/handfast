# Changelog

All notable changes to Handfast are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.2] - 2027-01-02

### Fixes & Performance

- fix(deps): update rust crate thiserror to 2.0.32 (#351) (`eb771be`)
- fix(deps): update cargo runtime minor and patch dependencies (#349) (`7da87a5`)
- fix(deps): update cargo runtime minor and patch dependencies (#346) (`f03dbb8`)

### Maintenance

- chore(ci): update dependency rust to nightly-2027-01-02 (#352) (`21a7005`)
- chore(ci): update taiki-e/install-action digest to 81b89d4 (#350) (`78872b4`)
- chore(ci): update github actions and ci containers (#348) (`a0dd0e8`)
- chore(ci): update github actions and ci containers (#347) (`3a5ee61`)
- chore(nix): configure handfast.cachix.org binary cache (`ea8f6a9`)
- chore(fuzz): update rust crate serde_json to 1.0.158 (#345) (`5533ba2`)
- chore(ci): update github actions and ci containers (#344) (`9209d23`)

## [0.5.1] - 2026-12-30

### Fixed
- **Windows in-app update checker and MSI updater**: Desktop Windows installations (both unified `Handfast.exe` and legacy split layouts) now select `handfast-<version>-x64.msi` instead of the unpublished bare CLI `.exe`, verify both asset and `SHA256SUMS` availability before enabling install, and launch `<System32>\msiexec.exe /i <path> /passive` detached after verifying SHA-256 and Authenticode (allowing unsigned releases only when the installed executable is also unsigned, while blocking signed-to-unsigned downgrades and invalid signatures via `GetLastError()` verification).
- **Clean Windows MSI upgrade handoff and Settings UI**: Added `asset_available` and `installer_launched` across CLI JSON, `handfast-ffi`, and WinUI 3 models. During MSI handoff, WinUI latches `InstallerHandoffPending`, stops polling, suppresses daemon auto-restart supervision, allows `WM_CLOSE` to exit cleanly instead of hiding to tray, disables duplicate update actions, and quits gracefully so Windows Installer upgrades without file locks and restarts Handfast automatically. Replaced the hardcoded `"0.4.1"` fallback version in Settings with live/assembly version resolution.

## [0.5.0] - 2026-12-30

### Added
- **Single-process embedded daemon for Windows and Linux desktop studios**: Added `handfast_daemon::embedded` so launching the Windows WinUI 3 app (`Handfast.exe`) or Linux Rune app (`handfast gui`) hosts the daemon in-process on a dedicated Tokio thread with rotating `handfast.log` output and clean shutdown on exit, attaching cleanly if an external daemon is already running. Desktop sessions now run as one process with one Windows Defender Firewall identity.
- **Unified install layout and MSI legacy cleanup**: Added `InstallLayout` as the single executable/layout resolver across `winui.rs`, `service.rs`, and `handfast-ffi`, and added `LegacyWinUiCleanup` to `packaging/windows/handfast.wxs` to remove leftover `0.3.0` `%LOCALAPPDATA%\Handfast\winui\` files on upgrade.

### Changed
- **Deepened `StudioClient` behind `ControlPort`**: Consolidated pooled Control Channel RPCs, in-process daemon lifecycle, autostart and firewall queries, updater orchestration, doctor, prefs, log tailing, `TraySnapshot` derivation, 31-plugin override resolution, and symlink-safe folder share expansion in `studio_client.rs` behind an injectable `ControlPort` trait. Wired both Linux `gui/worker.rs` + `gui/views/plugins.rs` and `handfast-ffi` to delegate to `StudioClient`, and aligned Windows Explorer "Send to" folder expansion in `AppController.cs` to top-level, reparse-point-skipping, 100-file-capped rules.
- **Removed 3,682-line hand-rolled WinUI snapshot parser and simplified IPC/FFI**: Deleted `ui/winui/Interop/GuiSnapshotFastParser.cs` and merged `HandfastBridgeBackend` into `HandfastBridge` using source-generated `BridgeJsonContext` while keeping 0 B steady-state allocations on unchanged snapshot polls and empty tray waits. Switched `handfast-ffi` to single-pass `BridgeRequest` JSON parsing, collapsed 18 single-field response structs, and added `roster_revision` caching on `ControlClient` so incremental `GuiSnapshotIfChanged` replies omit unchanged 31-plugin metadata over IPC.
- **Unified Win32 desktop host thread and explicit urgent-tick signaling**: Merged Win32 clipboard I/O and `WM_CLIPBOARDUPDATE`/`WM_POWERBROADCAST`/`WM_DISPLAYCHANGE` monitoring onto one hidden top-level `Win32DesktopHost` thread (`desktop_host.rs`), deepened `Desktop` clipboard reconciliation, and replaced the hardcoded 1 s urgent-tick threshold with `Plugin::is_tick_urgent()` on `DeviceHost`.
- **Auto-revision `DaemonState`, unified `SessionOptions`, and `PeerScheduler`**: Merged `DaemonGuiCache`, `PeerRegistry`, connected device summaries, and active transfers into `DaemonState` so every state mutation bumps `state_revision` automatically. Collapsed `DeviceSession`'s 5 constructors into `SessionOptions`, deduplicated `SessionHandle`'s 6 timeout-oneshot RPC methods, injected clocks into `handfast-net::policy::reserve_incoming_at`, and extracted deterministic `PeerScheduler`.

## [0.4.1] - 2026-12-30

### Fixed
- **Bi-directional clipboard reliability on Windows 11 and Linux**: Replaced `OpenClipboard(NULL)` with a dedicated Win32 `HWND_MESSAGE` clipboard worker (`HandfastClipboardOwnerClass`), progressive 11-attempt lock-contention backoff (605 ms lock window), atomic in-lock sequence capture, delayed-render error checks, and a custom-class `HandfastDesktopEventsClass` listener that retries `AddClipboardFormatListener`, timestamps `WM_CLIPBOARDUPDATE` sequences, re-registers on sleep/resume/display changes and missed-event recovery, and falls back to polling if the hook drops.
- **Clipboard state machine, retries, and echo suppression**: Replaced premature `last_seq` mutation with confirmed `ClipboardSnapshot` reads/writes, added bounded sub-second retries for both local reads and latest-wins inbound writes (cancelling stale inbound retries if a newer local copy advances the sequence), preserved `kdeconnect.clipboard.connect` semantics across connect read retries, added host-wide `ClipboardCoordinator` provenance and timestamp tracking (with a 2 s post-write synthesis grace window eliminating Windows 11 `CloseClipboard`/`ClipboardSvc` echoes), suppressed `SharePlugin` text and CRLF/LF echoes, accepted `timestamp: 0` on live `kdeconnect.clipboard` packets, and enforced a 900 KiB JSON-escaped wire ceiling.
- **Mobile force-stop and relaunch recovery**: Lowered paired-peer dial backoff to 1..5 s, allowed a bounded burst of 2 inbound attempts per rate window for pinned peers, aborted racing outbound probes when an inbound pinned link installs, and enabled non-destructive replacement probing on endpoint change or 25 s idle links while preserving `announced_tcp_port` when Android omits `tcpPort` in its encrypted `Identity` packet.
- **Session and scheduler starvation fixes**: Fixed `DeviceHost` deadline reconciliation and interval-shrinking ticks, prevented high-rate inbound traffic from starving clipboard retries in `DeviceSession`, and added an order-preserving latest-wins clipboard overflow slot so 64-slot queue bursts cannot drop or reorder clipboard packets.
- **Linux clipboard backend and CI**: Added explicit UTF-8 MIME negotiation with fallback for `wl-paste`/`wl-copy` and `xclip`, added `xsel` X11 fallback detection, capped clipboard CLI timeouts at 1.8 s, and fixed a Linux `--features gui` test compilation error in `crates/handfast-daemon/src/gui.rs`.

### Changed
- **Packaging and installer**: Added `xsel` fallback recommendations across Arch (`PKGBUILD`), Debian/Ubuntu (`make-deb.sh`), Fedora (`handfast.spec`), and NixOS/Home Manager (`nix/nixos-module.nix`, `nix/hm-module.nix`, `flake.nix`), updated `xtask bump-version` to keep `ui/winui/app.manifest` in sync, and updated WinUI version metadata for `0.4.1`.
- **Documentation cleanup**: Removed stale prototype interop scripts (`scripts/`) and condensed `docs/ARCHITECTURE.md`, `docs/INTEROP.md`, `docs/RELEASING.md`, and `README.md` to match the single-binary Windows and Rune Linux architecture.

## [0.4.0] - 2026-12-26

### Added
- **Windows Explorer "Send to -> Handfast"**: The Windows `.msi` installer now registers a per-user `SendToFolder` shortcut (`Handfast.exe --send-to`) so right-clicking files or folders on the desktop/Explorer sends them immediately to your connected phone (or opens a one-click device picker on the Share page when multiple or zero phones are connected), with atomic single-instance handoff into an already-running tray instance.
- **Unified Single-Binary Windows Architecture**: Merged the Windows WinUI 3 desktop studio, system tray, headless background daemon, and CLI into ONE single `Handfast.exe` in `%LOCALAPPDATA%\Handfast\` (eliminating the `winui\` subfolder, duplicate `.exe` binaries, and multi-binary Windows Defender Firewall popups), with `handfast_cli_main` dispatching CLI/daemon subcommands before WinRT/XAML loads (`xaml_loaded=False` in daemon mode).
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
- **75.4% Smaller Windows Install & `.NET 10` NativeAOT**: Switched `ui/winui` to `.NET 10` NativeAOT (`PublishAot=true`) on `Microsoft.WindowsAppSDK.WinUI 2.7.2`, split non-`en-US` WinUI control languages out of `Handfast.pri`, pruned unused WinAppSDK/CLR/agent payloads (`WebView2*`, `DeploymentAgent.exe`, `RestartAgent.exe`, `createdump.exe`, diagnostics), and slimmed Rust dependencies (`ureq` on `ring` eliminating duplicate `aws-lc-sys`, zero-unsafe DER X.509 parser replacing `x509-parser` + 7 transitive crates, `Targets` filter replacing `regex-syntax`, native disk-space checks replacing `fs4`, and `CatchUnwindFuture` replacing `futures-util`), cutting the staged Windows install from 257.06 MiB (353 files) to 63.30 MiB (31 files) and standalone `handfast` binary size by 39.1%.
- **Hot-Path Performance & Allocation Overhaul**: Zero-copy `Arc<[PluginSlotStatus]>` telemetry (110x faster), generation-guarded `Store` read cache (6.9x faster), zero-copy rustls payload receive + 256 KiB write slab (3.0x faster at 851 MiB/s), canonical single-pass packet JSON codec (1.68x faster), native overlapped blocking `SyncPipeClient` + pinned-`Sleep` control server (100k+ req/s remote pointer IPC), SIMD UTF-8 `GuiSnapshotFastParser` in WinUI 3 (9.3x faster AOT/Tier-1, -76.4% allocations; 100x faster unchanged idle polls at 0 B/op), and loopback-only (`127.0.0.1`) test/benchmark socket bindings to eliminate Windows Firewall spam during testing.
- **Linux Desktop Studio Rewritten in Rune**: Replaced the Linux `gui` stack end to end with `anomalyco/rune` and `rune-kit` (`#[cfg(all(feature = "gui", not(windows)))]`, with zero Rune crates compiled on Windows), delivering all 8 workspaces with Vulkan GPU rendering and `cpu-boot` software rasterizer fallback across Wayland and X11, D-Bus `StatusNotifierItem` system tray (`AppSpec::tray` + `WindowSpec::hide_on_close`), XDG Desktop Portal file/folder pickers (`native-file-dialog`), AT-SPI2 accessibility (`accessibility`), virtualized SMS/contacts/log lists, progressive-disclosure `advanced_mode`, and deterministic `rune::Runtime` headless + `a11y_audit` test coverage.
- **Idle Efficiency & Architecture**: Event-driven Windows clipboard/power watcher (`DesktopChangeWatch` via `WM_CLIPBOARDUPDATE`/`WM_POWERBROADCAST`), lazily-spawned `30 s` idle-exiting Windows Toast PowerShell worker (`0 MB` / `0` threads idle, `scenario="alarm"` for critical alerts), Zero-XAML `--minimized` WinUI 3 tray cold start, runtime `5 MiB` `RotatingLogWriter` log rotation, automatic startup `redb` compaction (`> 2 MiB` threshold), per-plugin `DeviceHost` deadline scheduling, suspended discovery announce timers while links are active, single-threaded daemon Tokio runtime, and split `handfast-ffi` crate.
- **Packaging & Security Hardening**: Enabled WiX `CompressionLevel="high"` LZX CAB compression, `.pdb` pruning, stronger Linux archive compression (`xz -9` deb/rpm, `zstd -19` Arch), `makeBinaryWrapper` in Nix, `LockPersonality`/`RestrictRealtime`/`RestrictSUIDSGID`/`SystemCallArchitectures=native` across Linux systemd units and Nix modules, `4 MiB` C-ABI FFI request caps, `:443`-only updater URL validation, `HANDFAST_HEADLESS_DESKTOP=1` integration-test isolation, timeouts/validation across Linux desktop adapters, and Windows reserved-name + NTFS ADS filename sanitization across `share` and `sms`.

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
