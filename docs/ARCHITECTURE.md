# Architecture

## Goals

1. Clean-room Rust implementation of all 31 KDE Connect plugins on Linux and
   Windows desktops.
2. Wire compatibility with KDE Connect protocol version 7/8 and the official
   Android, iOS, and `kdeconnect-kde` desktop clients.
3. One Rust workspace, one async runtime (`tokio`), one plugin model.
4. Rust-first test and release tooling (`handfast-testkit`, `xtask`,
   `packaging/linux/make-{deb,rpm,arch}.sh`, `packaging/windows/handfast.wxs`,
   `flake.nix`).
5. Fast, deterministic, honest CI across both Linux and Windows with explicit
   separation between automated testkit verification and manual live-device
   interoperability testing.

## Non-Goals

- Replacing the official KDE Connect Android or iOS apps (they are interop
  targets, not in-repo mobile clients).
- macOS desktop backends (not targeted yet).
- Cloud relay, accounts, or telemetry.

## Compatibility Contract

The wire contract is verified independently of the production codec:

- Protocol version 8 (with protocol v7 pairing compatibility for older peers).
- LAN link packet: one UTF-8 JSON line terminated by `\n`. Maximum line size
  1 MiB, or 512 KiB for plaintext hello and encrypted identity. `Packet.id`
  stamps strictly monotonic Unix-ms integers on send and accepts both JSON
  integers (`kdeconnect-android`) and base-10 numeric JSON strings
  (`kdeconnect-kde` `QString`) on receive.
- Local control IPC uses a separate 4-byte big-endian length-prefixed JSON
  codec capped at 4 MiB (`MAX_FRAME`, not part of the KDE Connect wire
  protocol) to carry status, enriched `GuiSnapshot` telemetry, live plugin
  toggles, and host configuration updates cleanly.
- UDP discovery on port 1716 (sending to active non-loopback IPv4 subnet
  directed broadcast addresses plus `255.255.255.255:1716`).
- TCP control links in `1716-1764`. Payload transfers use a second TLS
  connection on `payloadTransferInfo.port` (`1739-1764` in production;
  configurable via `PayloadLimits::with_ephemeral_ports()` for parallel tests).
- TLS 1.2 and TLS 1.3 with mutual self-signed certificates, CN == `deviceId`,
  and SHA-256 certificate pinning. TLS 1.2 is required by official Android.
- Protocol-8 identity re-exchange: plaintext hello `deviceId`, certificate CN,
  and post-TLS encrypted identity `deviceId` must all agree (CVE-2025-66270
  defense).

`handfast-testkit` owns 44 golden wire vectors and independent Rust wire, TLS
1.2/1.3 (ECDSA + RSA), and payload peers.

## Workspace

| Crate | Responsibility | Must not depend on |
| --- | --- | --- |
| `handfast-proto` | Packet model, framing, identity, capabilities, pairing & share bodies | networking, desktop |
| `handfast-net` | UDP discovery, TCP/TLS links, link manager, v7/v8 `PairingSession`, `verification_key`, payload TLS | plugins, desktop |
| `handfast-runtime` | `Plugin` trait, `PluginAction`, `PluginConfig` (`plugins.toml` grammar & `render_toml`), `Registry`, per-device `DeviceHost`, supervision | concrete plugins |
| `handfast-plugins` | All 31 plugin implementations and roster | daemon, UI |
| `handfast-desktop` | Desktop adapter traits, shared `backends::process::ProcessRunner`, `Desktop::detect(DesktopOptions)`, `LocalFiles`, `winacl`, mock backend, Linux & native Windows backends | protocol |
| `handfast-store` | `redb` tables, settings, device pins, per-device plugin enablement, migrations | runtime |
| `handfast-testkit` | Independent wire/TLS/payload peers, 44 golden vectors, self-test CLI | production codec (dev-dep only) |
| `handfast-daemon` | `handfast` binary, daemon composition root (`peer_registry`, `gui_cache`, `transfer_runner`), `ControlClient`/`ControlPool` IPC, `StudioClient`, CLI, service, updater, Linux Rune GUI (`cfg(not(windows))`), Windows WinUI 3 launcher | — |
| `handfast-ffi` | Windows C-ABI JSON bridge (`handfast_daemon.dll` `cdylib`) sitting as a thin adapter over `handfast-daemon::studio_client` | protocol internals |
| `ui/winui` | Native Windows 11 **WinUI 3** (Windows App SDK 2.x, `.NET 10`) 8-workspace Fluent desktop studio (`AppController`, `IDaemonBackend`, `IUiDispatcher`, `FluentCardBuilder`) calling `handfast_daemon.dll` | protocol internals |
| `ui/winui-tests` | Headless `.NET 10` interface test runner split by domain (`DaemonAndTrayTests`, `PairingAndPluginsTests`, `ConfigDraftTests`, `WireActionsAndShareTests`, `FormattingAndUiTests`) | live XAML window / native DLL |
| `xtask` | Format, lint, test, build, version bumping (`bump-version`), packaging (`.deb`, `.rpm`, `.pkg.tar.zst`, `.msi`, portable), `SHA256SUMS` | runtime |
| `fuzz` | Separate `cargo-fuzz` workspace (6 targets) | — |

## Runtime Model

```text
                       +-------------------+
 UDP announce  ------> |  handfast-net     |
 TCP + TLS     ------> |  link + pairing   |
                       +---------+---------+
                                 |
                                 v
                       +-------------------+
                       | handfast-runtime  |
                       | device host       |
                       | plugin supervisor |
                       +----+---------+----+
                            |         |
                +-----------+         +-------------+
                v                                   v
       +-------------------+               +-------------------+
       | handfast-plugins  |               | handfast-desktop  |
       | 31 plugin modules |               | Linux & Win32/RT  |
       +-------------------+               +-------------------+
```

One `handfast daemon` process runs on a lean single-threaded Tokio runtime
(with a bounded blocking pool for `redb` and filesystem work) and owns:

- the UDP discovery task (resilient to transient socket errors with backoff,
  suspending its 5 s announce timer completely while any peer link is active via
  an `active_links` watch channel so paired sessions incur zero discovery timer
  wakeups; outbound broadcasts pause while a link is active because official KDE
  Connect Android's `LanLinkProvider` opens a replacement TCP/TLS connection on
  every received UDP identity broadcast, which would tear down active sessions
  and in-flight transfers—new peers joining the LAN still announce themselves
  and are dialed immediately via `discovery.recv()`, and disconnecting the last
  peer resumes announcing immediately);
- one `LinkManager` actor owning the TCP listener, admission policy, trust
  snapshot, duplicate resolution, and link lifecycle;
- one cohesive `PeerRegistry` (`peer_registry.rs`) and `DaemonGuiCache` (`gui_cache.rs`)
  keeping pending unpaired links, per-peer `PairingSession` state machines, open
  pairing prompts, and active paired `DeviceSession` (`DeviceHost` +
  `TransferRunner` in `transfer_runner.rs`) instances mutually exclusive by
  construction while honoring persisted global and per-device plugin overrides
  loaded in a single `redb` transaction from `Store`;
- `pairing::{pin_peer, unpin_peer}` as the sole writer of peer certificate pins
  across durable `Store` and live `LinkManagerHandle` state (with automatic
  two-phase rollback if the link manager rejects a pin);
- the `redb` state store (bounded `512 KiB` page cache, single-transaction GUI,
  override, and diagnostic `Store::stats()` snapshots, plus automatic startup
  compaction when `state.db` exceeds `2 MiB` and manual compaction via
  `handfast doctor --compact-store`) and host-detected `Desktop` adapters
  (`Desktop::detect(DesktopOptions)`, live `Desktop::reconfigure_opt_in`, and
  Windows `DesktopChangeWatch` pushing `WM_CLIPBOARDUPDATE` /
  `WM_POWERBROADCAST` notifications so sessions wake in `<1 ms` on OS changes
  instead of polling); integration tests pass `HANDFAST_HEADLESS_DESKTOP=1` so
  test daemons never touch the host browser, clipboard, or notifications;
- runtime-bounded log rotation (`RotatingLogWriter` rotating `handfast.log` to
  `handfast.log.1` in place at `5 MiB`, releasing the file handle before rename
  on Windows) and zero-secret diagnostics (`handfast doctor [--json]
  [--compact-store]` / `BridgeOp::RunDoctor`);
- the same-user local control server (persistent keep-alive connections with
  reusable framing buffers, revision-gated `GuiSnapshotIfChanged`, and
  end-to-end `CancelTransfer` over active/queued inbound and outbound transfers)
  for CLI commands and `handfast gui`.

### Link & Pairing Layer

- The daemon binds a TCP listener in `1716-1764` before discovery announces.
  The dialer sends the plaintext identity hello and acts as TLS server; the
  listener acts as TLS client, matching official KDE Connect clients.
- Unpaired links are capped at 42 concurrent links, rate-limited per IP,
  idle-closed after 60 s, and restricted to `kdeconnect.pair` packets only.
- `PairingSession` enforces protocol v7 and v8 semantics:
  - 30-second pairing timeout (`PAIRING_TIMEOUT_SECS`) and 30-minute clock skew
    bound (`MAX_CLOCK_SKEW_SECS = 1800`, matching upstream KDE Connect).
  - Authoritative 8-character uppercase hex SAS `verificationKey`:
    `SHA-256(max(spki_a, spki_b) || min(spki_a, spki_b) [|| ascii_unix_secs])`
    using DER `SubjectPublicKeyInfo` sorted unsigned-lexicographically
    descending (matching `kdeconnect-kde` `pairinghandler.cpp` and
    `kdeconnect-android` `PairingHandler.kt`).
  - Incoming `pair: false` never opens a prompt; it cancels any pending prompt
    or unpairs a paired peer.
  - Outbound pairing (`handfast pair --request <id>` or GUI **Pair**) sends a
    v8 request, returns the 8-character `verificationKey`, and pins + promotes
    the link when the peer accepts.
  - Unpair (`handfast pair --unpair <id>` or GUI **Unpair**) sends
    `kdeconnect.pair {"pair": false}` on any active link and clears both durable
    and in-memory pins.

### Share Composition

- `handfast daemon` creates `LocalFiles` (incoming root + `.handfast-tmp`,
  sweeping `.part` files older than 24 h on startup) before building its final
  identity capabilities.
- `TransferRunner` tracks inbound and outbound transfer metadata (`filename`,
  `direction`, `bytes`, `total`) for `TransferSummary` and supports cooperative
  cancellation (`ControlRequest::CancelTransfer` / `BridgeOp::CancelTransfer`),
  aborting active socket I/O and removing incomplete `.part` files cleanly.
- `handfast identity` and `handfast daemon --print-identity` stay on the default
  desktop and create no incoming directory or control endpoint.
- One `TlsIdentity` serves both control links and payload transfers.

## Plugin Model

```rust
#[async_trait]
pub trait Plugin: Send + Sync {
    fn meta(&self) -> &'static PluginMeta;
    async fn on_connect(&mut self, ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError>;
    async fn on_packet(&mut self, ctx: &mut PluginContext<'_>, packet: &Packet) -> Result<PluginOutput, PluginError>;
    async fn on_tick(&mut self, ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError>;
    async fn on_action(&mut self, ctx: &mut PluginContext<'_>, action: &PluginAction) -> Result<PluginOutput, PluginError>;
    async fn on_disconnect(&mut self, ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError>;
}
```

- Every plugin invocation (`on_connect`, `on_packet`, `on_tick`, `on_action`,
  `on_disconnect`) runs under a 5-second timeout and `catch_unwind` panic
  isolation inside `DeviceHost`.
- Plugins declare `has_tick_work()`, `has_telemetry()`, and
  `next_tick_interval()`; `DeviceHost` tracks per-plugin deadlines
  (`next_tick_delay_at` / `on_tick_scheduled`) and disarms the session timer
  completely when no active plugin needs periodic polling, while waking
  immediately on `DesktopChangeWatch`, inbound packets, or sub-second plugin
  deadlines.
- Only unrecoverable faults (`PluginPanicked`, `PluginTimedOut`,
  `UnsupportedDesktop`) permanently disable a plugin for the session; transient
  backend errors, malformed packets, and rejected user actions do not disable
  the plugin.
- `PluginMeta` is the single source of truth for `incomingCapabilities` and
  `outgoingCapabilities`, filtered by the host's installed `Desktop` adapters.
- `handfast_runtime::PluginConfig` is the single module owning `plugins.toml`
  grammar: escape-aware `toml_lite` parsing, quote-aware comma splitting and
  wrapping, Windows drive-colon (`C:\...`) and URI-colon (`https://...`)
  command tokenization (`run_commands`, `tokenized_run_commands`), notification
  source lists (`send_notifications_apps`), opt-in adapter settings
  (`contacts_directory`, `mmtelephony_enabled`), and round-trip validated
  `PluginConfig::render_toml(&PluginConfigSpec)`.

## Desktop Adapters

`handfast_desktop::Desktop::detect(DesktopOptions)` and
`Desktop::reconfigure_opt_in` encapsulate all host adapter probing
(`WAYLAND_DISPLAY`, Linux `PATH` tool checks, Win32/WinRT native adapters, and
opt-in `[contacts]` / `[mmtelephony]` wiring) behind `Desktop`'s interface,
keeping `detect_with_probe` internal to `handfast-desktop` for deterministic
tests.

| Trait | Used by | Linux backend | Windows backend |
| --- | --- | --- | --- |
| `Battery` | `battery` | `/sys/class/power_supply` | Native Win32 `GetSystemPowerStatus` |
| `Clipboard` | `clipboard`, `share` (text) | `wl-clipboard` (Wayland) / `xclip` (X11) | Native Win32 `CF_UNICODETEXT` |
| `Notifier` | `notifications`, `sendnotifications`, `findthisdevice`, `telephony` | `notify-send` + `gdbus` | Native WinRT `ToastNotificationManager` (lazily-spawned `30 s` idle-exiting worker + `scenario="alarm"` for critical alerts) |
| `Shell` | `share` (URL) | `xdg-open` | Native Win32 `ShellExecuteW` (`http`/`https` only) |
| `Screensaver` | `screensaver-inhibit` | `systemd-inhibit` | Native Win32 `SetThreadExecutionState` (dedicated OS thread) |
| `Lock` | `lockdevice` | `loginctl` | Native Win32 `LockWorkStation` |
| `Input` | `mousepad`, `digitizer`, `shareinputdevices` | `xdotool` (X11) | Native Win32 `SendInput` |
| `Files` | `share`, `sms` attachments | `LocalFiles` (0700/0600) | `LocalFiles` (protected DACL + reparse-point rejection) |
| `Media` | `mpriscontrol`, `pausemusic` | `playerctl` | Not wired yet |
| `Volume` | `systemvolume` | `wpctl` | Not wired yet |
| `Contacts` | `contacts` (server) | Opt-in `[contacts] directory` (rejects symlinks) | Opt-in `[contacts] directory` (rejects symlinks/reparse points) |
| `Telephony` | `mmtelephony` | Opt-in `[mmtelephony] enabled = true` (`mmcli`) | Not wired (Linux ModemManager only) |
| `Presenter` | `presenter` | Not wired yet (no GUI overlay) | Not wired yet (no GUI overlay) |
| `Display` | `virtualmonitor` | Not wired yet | Not wired yet |

## State Store

`redb` (pure-Rust ACID embedded key-value store) in `state.db`:

- `devices_v1`: device records keyed by ID, carrying optional SHA-256
  `certificate_fingerprint` (the sole trust anchor).
- `plugin_state_v1`: per-device plugin enable/disable overrides (enforced by
  `DeviceSession` on session start).
- `settings_v1`: key/value store including stable `device_id`.
- `identity_v1`: singleton local device ID, DER certificate, and PKCS#8 DER
  private key (zeroized in memory on drop).

## Local Control IPC

- **Unix**: Domain socket at `$XDG_RUNTIME_DIR/handfast/handfast.sock` (falling
  back to `<data_dir>/handfast.sock`), mode `0600`, peer-credential verified
  (UID match).
- **Windows**: Per-`data_dir` named pipe
  `\\.\pipe\handfast-<SID>-<sha256_hex16(normalized_data_dir)>` with a protected
  current-user SDDL DACL (`PIPE_REJECT_REMOTE_CLIENTS` /
  `first_pipe_instance(true)`).
- **Protocol**: 4-byte big-endian length + JSON (max 4 MiB) over persistent
  keep-alive streams with reusable framing buffers, carrying `Share`,
  `CancelTransfer`, `Status`, `GuiSnapshot`, `GuiSnapshotIfChanged {
  since_revision }` (returning a compact `GuiSnapshotUnchanged` reply with zero
  store reads or session telemetry RPCs when nothing changed),
  `SetGlobalPluginEnabled`, `SetDevicePluginEnabled`, `SaveConfig`,
  `GetSftpCredentials` (on-demand only, excluded from periodic polls),
  `Shutdown`, `PairingDecision`, `PairRequest`, `Unpair`, and `PluginAction`
  (including `MprisSetPosition`, `MprisSetLoopStatus`, and `MprisSetShuffle`).
- **C-ABI Bridge (`handfast_daemon.dll`)**: `handfast_ffi_call` enforces a
  `4 MiB` request cap (`MAX_FFI_REQUEST_BYTES`), exposes `gui_snapshot_if_changed`,
  `cancel_transfer`, `run_doctor`, and `Condvar`-backed `tray_wait_events`
  (0% idle CPU), and `handfast_ffi_free` performs word-wide volatile zeroization
  before releasing every response buffer.
- **Client & Seams**: `control::ControlClient` and `control::ControlPool`
  consolidate synchronous Tokio runtime ownership, per-`data_dir` warm client
  pooling, `10s` RPC vs `300s` file-transfer deadlines, and
  `gui_snapshot_with_fallback()` (`GuiSnapshot` -> legacy `Status` synthesis)
  across the CLI, C-ABI FFI bridge, Linux GUI worker, and autostart manager.
  `service::DaemonControl` exposes only the 2-method seam (`status`, `shutdown`)
  shared by `ControlClient` in production and `FakeControl` in tests.

## Desktop GUI, System Tray & Native Dialogs

- **Platform Split**:
  - **Windows**: Native **WinUI 3** (`ui/winui/Handfast.WinUI.csproj`, Windows
    App SDK 1.6 unpackaged self-contained runtime, Mica/Acrylic backdrop, Fluent
    `NavigationView` across all 8 workspaces). `rune` and `rune-kit` are gated
    strictly to `[target.'cfg(not(windows))'.dependencies]` so Windows compiles
    **zero** Rune or Linux GUI crates. `handfast.exe gui [--minimized|--tray]`
    launches `Handfast.WinUI.exe` beside `handfast.exe` (`winui\Handfast.WinUI.exe`),
    which calls into `handfast_daemon.dll` via two C-ABI functions
    (`handfast_ffi_call` / `handfast_ffi_free`, zeroizing response buffers on
    free) reusing 100% of our audited Rust `ControlClient`/`ControlPool` IPC,
    `GuiPrefs`, `read_log_tail`, `service`, `update` (Authenticode), `icon`, and
    Win32 tray code. Inside `ui/winui`, `AppController` sits behind narrow
    `IDaemonBackend` (`HandfastBridgeBackend` / `InMemoryDaemonBackend`) and
    `IUiDispatcher` (`WinUiDispatcher` / `ImmediateUiDispatcher`) seams—owning
    31-plugin override resolution, share-URL validation, SMS compose parsing and
    contact name resolution, MPRIS seek/loop/shuffle controls, per-transfer
    cancellation, ephemeral SFTP secret wiping, redacted diagnostics reports,
    and dirty `ConfigDraft` latching—while `FluentCardBuilder`, virtualized
    `ListView` feeds, and `RevisionGate` centralize dynamic Fluent card
    construction and theme-aware poll diffing across workspace views. Under
    `--minimized` / `--tray`, `Handfast.WinUI.exe` defers XAML window creation
    until the first user open so background tray cold start avoids XAML visual
    tree allocation.
  - **Linux**: Native Rust **Rune** (`anomalyco/rune` + `rune-kit`) 8-workspace
    studio under `#[cfg(all(feature = "gui", not(windows)))]`, rendering via
    Vulkan with `cpu-boot` software rasterizer fallback across Wayland and X11
    (`dlopen` with zero C build-time headers), AT-SPI2 accessibility,
    virtualized SMS/contacts/log lists, progressive-disclosure `advanced_mode`,
    and deterministic `rune::Runtime` headless + `a11y_audit` tests, while
    sharing `prefs.rs` (`gui.toml`) and `log_tail.rs` with Windows.
- **Single-Instance Activation**: `GuiSingleInstance` (Win32 named mutex +
  auto-reset wake event on Windows, called before WinUI XAML startup in
  `Program.cs`; POSIX `flock` + `0600` Unix socket on Linux, plus Rune's
  `desktop-shell` single-instance activation) ensures re-launching `handfast gui`
  raises the running window instead of spawning duplicate tray icons.
- **Icons & Win32 Resources**: `src/icon_render.rs` procedurally renders the
  Handfast emblem (shared between runtime Win32 `OwnedHicon` / Linux PNG & RGBA
  window and tray icons via `src/icon.rs`, `ui/winui/Assets/handfast.ico`, and
  `build.rs`, which embeds a multi-size `16/32/48/256` `.ico` and `VERSIONINFO`
  resource into `handfast.exe` via `rc.exe`).
- **System Tray**: On Windows, `src/tray/windows.rs` runs a dedicated Win32
  `Shell_NotifyIconW` message-loop thread with 4 badge states (`Connected`,
  `Idle`, `Attention`, `Stopped`), `TaskbarCreated` recovery, native right-click
  context menus (`SetForegroundWindow` + `WM_NULL`), and guaranteed `NIM_DELETE`
  on drop (driven by WinUI 3 via `handfast_daemon.dll`). On Linux, the Rune
  desktop studio uses `AppSpec::tray` + `WindowSpec::hide_on_close` over pure-Rust
  D-Bus `StatusNotifierItem` (`rune-dbus`), while `src/tray/unix.rs` retains a
  zero-C-dependency non-GUI stub (`TrayHandle::is_supported() == false`).
- **Native File & Folder Dialogs**: WinUI 3 uses native WinRT `FileOpenPicker`
  and `FolderPicker` (`WinRT.Interop.InitializeWithWindow`) plus `StorageFile`,
  folder, URL, and plain-text window drag-and-drop; Linux uses Rune's XDG
  Desktop Portal `native-file-dialog` (`Tx::open_file_dialog` /
  `Tx::open_folder_dialog`) alongside window file-drop events (with off-thread
  `zenity` / `kdialog` helpers available in `src/dialogs.rs`).

## Security & Windows ACLs

- Workspace denies `unsafe_code` by default; narrow `#[allow(unsafe_code)]`
  blocks with explicit `// SAFETY:` invariants are confined to `windows-sys`
  `0.101.0` FFI in `handfast-desktop` (`winacl` and `backends::windows`),
  `handfast-net` (`discovery` socket options / interface list), and
  `handfast-daemon` (`control::windows`, `update::windows`, `gui` console hide).
- Windows state directory, `state.db`, incoming root, and `.handfast-tmp`
  receive a protected single-ACE DACL granting `FILE_ALL_ACCESS` solely to the
  current user SID (`SetNamedSecurityInfoW` with
  `PROTECTED_DACL_SECURITY_INFORMATION`), verified by read-back tests in CI.
  Reparse points/junctions (`FILE_ATTRIBUTE_REPARSE_POINT`) are rejected.
- Windows firewall setup uses two private-profile port-scoped `netsh` rules
  (`UDP 1716` and `TCP 1716-1764`).
- `handfast update` enforces an exact GitHub HTTPS host allowlist on every
  manual redirect hop (`max_redirects(0)`), rejects control characters,
  whitespace, authority backslashes, and non-`443` ports, verifies `SHA256SUMS`,
  and runs Authenticode verification with `WTD_REVOKE_WHOLECHAIN` on Windows.
- Incoming share and SMS attachment filenames (`sanitize_share_filename`) strip
  path traversal, drive prefixes, NTFS Alternate Data Streams (`:stream`),
  control/bidi characters, and trailing dots/spaces, and neutralize Windows
  reserved device stems (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`,
  `LPT0`–`LPT9`, etc.).
- Packaged and installed Linux systemd user services enforce
  `NoNewPrivileges=yes`, `LockPersonality=yes`, `RestrictRealtime=yes`,
  `RestrictSUIDSGID=yes`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`,
  and `SystemCallArchitectures=native`.

## CI Design

`.github/workflows/ci.yml` runs 15 required gates across Linux, NixOS, and Windows:

1. `fmt` — `cargo fmt --all -- --check`.
2. `clippy` — `cargo clippy --workspace --all-targets -- -D warnings`.
3. `test` — `cargo test --workspace --all-targets` and `--doc`.
4. `msrv (1.99.1)` — Rust `1.99.1` (matching `anomalyco/rune`'s pinned toolchain),
   checking both `cargo check --locked --workspace` and
   `cargo check --locked -p handfast-daemon --features gui`.
5. `deny` — `cargo-deny` for advisories, licenses, bans, and sources.
6. `docs` — `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`.
7. `gui` — Linux `clippy` + `test` for `handfast-daemon --features gui`.
8. `windows` — Full parity on `windows-latest` with `-C target-feature=+crt-static`
   and `.NET 10 SDK`: `fmt`, `clippy` (workspace + `--features gui`, zero
   Rune crates), `build --all-features --locked` (producing `handfast.exe` +
   `handfast_daemon.dll`), full `cargo test --workspace --all-targets`,
   `dotnet build ui/winui/Handfast.WinUI.csproj -c Release -p:Platform=x64 -warnaserror`,
   `dotnet run --project ui/winui-tests/Handfast.WinUI.Tests.csproj -c Release -p:Platform=x64`,
   all 3 `handfast-testkit` self-tests (`self-test`, `tls-self-test`,
   `payload-self-test`), and `xtask build` + `xtask msi`.
9. `pkg-debian-stable` — Debian 13 (Trixie) `.deb` build and `dpkg-deb` check.
10. `pkg-ubuntu-lts` — Ubuntu 26.04 LTS `.deb` build and `dpkg-deb` check.
11. `pkg-fedora` — Fedora `.rpm` build and `rpm -qip`/`-qlp` check.
12. `pkg-archlinux` — Arch Linux `.pkg.tar.zst` build check.
13. `pkg-nix-flake` — `nix flake check` and `nix build .#handfast`.
14. `testkit-self-test` — Linux `handfast-testkit` tests and all 3 self-tests.
15. `fuzz` — Nightly `cargo-fuzz` smoke over all 6 targets (`frame_decode`,
    `control_frame`, `identity_json`, `identity_hello_json`,
    `discovery_announcement_json`, `share_request`).

## Release Packaging

A tag matching `[workspace.package] version` triggers
`.github/workflows/release.yml`, building `handfast` with `--features gui`:

- Debian 13 Trixie (`rust:1.100-trixie`) & Debian 12 Bookworm (`rust:1.100-bookworm`) amd64 `.deb`
- Ubuntu 26.04 LTS & Ubuntu 24.04 LTS amd64 `.deb`
- Fedora x86_64 `.rpm`
- Arch Linux x86_64 `.pkg.tar.zst`
- NixOS Flake verification (`nix flake check` & `nix build .#handfast`)
- Windows 11 x64 per-user `.msi` (WiX with `CompressionLevel="high"` LZX CAB,
  static CRT, `.pdb` symbols pruned and verified zero-`.pdb` in harvested
  `winui.wxs` by `xtask`, plus unit-tested `handfast.wxs` invariants; stops
  running service before file removal, removes task only on full uninstall,
  registers task & tray autostart on install/upgrade)
- Portable Linux (`rust:1.100-bookworm`) and signed Windows binaries +
  `THIRD-PARTY-NOTICES.md` + `SHA256SUMS`.
