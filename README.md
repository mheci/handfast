# Handfast

Clean-room, Rust-native KDE Connect implementation targeting Linux and Windows
desktops, designed for wire interoperability with the official **KDE Connect
Android**, **iOS**, and **`kdeconnect-kde`** desktop clients.

> **0.3.0 ships one Rust binary.** `handfast` runs the daemon, controls it over
> a same-user IPC channel, installs per-user autostart, updates itself, and
> launches the native desktop studio (WinUI 3 on Windows 11, `egui` on Linux
> with `--features gui`). `handfastd` and `hfctl` are retired. See
> [docs/releases/0.3.0.md](docs/releases/0.3.0.md) for upgrade notes.

## Scope & Platform Support

- **Linux desktop**: Full daemon, CLI, optional 8-workspace `egui` desktop
  studio (with Enterprise Dark/Light/System themes, `gui.toml` preferences,
  single-instance window activation, off-thread `zenity`/`kdialog` file/folder
  dialogs, and graceful non-crashing tray fallback without C tray deps), systemd
  user service, and desktop adapters via standard desktop tools (`wl-clipboard`/
  `xclip`, `notify-send`/`gdbus`, `playerctl`, `wpctl`, `xdotool`, `loginctl`,
  `systemd-inhibit`, `xdg-open`, `/sys/class/power_supply`, opt-in `mmcli`,
  opt-in vCard directory).
- **Windows desktop**: Full daemon, CLI, native **WinUI 3** 8-workspace desktop
  studio (`ui/winui`, Windows App SDK 1.6, Mica/Acrylic backdrop, Fluent
  `NavigationView`, zero `egui`/`eframe` compiled on Windows, wired to our
  audited Rust stack via `handfast_daemon.dll`), embedded multi-size `.ico` and
  `VERSIONINFO` resources, native Win32 `Shell_NotifyIconW` system tray with
  dynamic state badges & right-click quick actions, close-to-tray,
  single-instance window activation, `--minimized`/`--tray` startup, WinRT
  `FileOpenPicker`/`FolderPicker`, Task Scheduler logon service, per-user MSI,
  protected file/pipe DACLs, and native Win32/WinRT desktop adapters for
  **Battery** (`GetSystemPowerStatus`), **Clipboard** (`CF_UNICODETEXT`),
  **Notifications** (WinRT Toast), **Shell** (`http`/`https` via
  `ShellExecuteW`), **Screensaver Inhibit** (`SetThreadExecutionState`),
  **Workstation Lock** (`LockWorkStation`), and **Remote Input** (`SendInput`).
  - *Remaining Windows gaps*: Media control (`mpriscontrol`/`pausemusic`),
    System Volume (`systemvolume`), ModemManager telephony (`mmtelephony`),
    Virtual Monitor (`virtualmonitor`), and Presenter overlay (`presenter`) are
    not yet implemented natively on Windows and are not advertised there.
- **Android / iOS**: Handfast does **not** include an in-repo mobile app; it
  targets wire protocol v7/v8 interoperability with the official KDE Connect
  Android and iOS apps.
- **macOS**: Not targeted yet.
- **Verification boundary**: All 31 plugin wire contracts, TLS 1.2/1.3 ECDSA &
  RSA handshakes, pairing v7/v8 state machine, and payload transfers are
  verified automatically in CI against the independent `handfast-testkit` peer.
  End-to-end verification against live official Android and `kdeconnect-kde`
  hardware is manual and tracked in [docs/INTEROP.md](docs/INTEROP.md).

## Install

Packages are attached to GitHub releases:

- **Windows 11 (x64)**: `handfast-0.3.0-x64.msi` (per-user install to
  `%LOCALAPPDATA%\Handfast`, state in `%LOCALAPPDATA%\handfast`, self-contained
  WinUI 3 desktop studio, Start Menu shortcut with AUMID, Add/Remove Programs
  branding, automatic logon daemon Task Scheduler task + WinUI 3 system tray
  autostart in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, and
  immediate post-install daemon start).
  - Silent install without logon autostart:
    ```powershell
    msiexec /i handfast-0.3.0-x64.msi /qn ENABLE_AUTOSTART=0
    ```
  - After install, run `handfast service install` once to print the elevated
    private-network firewall commands (UDP 1716 and TCP 1716-1764).
- **Debian 13 (Trixie, latest Debian Stable, amd64)**:
  ```sh
  sudo apt install ./handfast_0.3.0_debian13_amd64.deb
  systemctl --user enable --now handfast
  ```
- **Debian 12 (Bookworm, amd64)**:
  ```sh
  sudo apt install ./handfast_0.3.0_debian12_amd64.deb
  systemctl --user enable --now handfast
  ```
- **Ubuntu 26.04 LTS / Ubuntu 24.04 LTS (amd64)**:
  ```sh
  sudo apt install ./handfast_0.3.0_ubuntu26.04_amd64.deb
  # or ./handfast_0.3.0_ubuntu24.04_amd64.deb on Ubuntu 24.04 LTS
  systemctl --user enable --now handfast
  ```
- **Fedora (x86_64)**:
  ```sh
  sudo dnf install ./handfast-0.3.0-1.fedora.x86_64.rpm
  systemctl --user enable --now handfast
  ```
- **Arch Linux (x86_64)**:
  ```sh
  sudo pacman -U handfast-bin-0.3.0-1-x86_64.pkg.tar.zst
  systemctl --user enable --now handfast
  ```
- **NixOS / Nix Flakes (`x86_64-linux` & `aarch64-linux`)**:
  ```sh
  nix run github:mheci/handfast
  ```
  Or enable declaratively in your NixOS flake (`nixosModules.handfast`, opening
  UDP 1716 / TCP 1716-1764 and configuring desktop tools + user systemd unit) or
  Home Manager (`homeManagerModules.handfast`):
  ```nix
  {
    inputs.handfast.url = "github:mheci/handfast";
    # In your NixOS configuration:
    imports = [ inputs.handfast.nixosModules.handfast ];
    services.handfast = {
      enable = true;
      openFirewall = true;
      autostart = true;
      withDesktopTools = true;
    };
  }
  ```

Linux state lives in `$XDG_DATA_HOME/handfast` (default
`~/.local/share/handfast`); Windows state lives in `%LOCALAPPDATA%\handfast`.
Pass `--data-dir <path>` on any subcommand to override it.

## CLI Reference

```sh
handfast daemon                                     # run the daemon
handfast gui [--minimized|--tray]                   # open the desktop studio (or start in tray; requires --features gui)
handfast status [--json]                            # inspect daemon, devices, pending pairings & transfers
handfast doctor [--json] [--compact-store]          # run local health checks (daemon, store, ACLs, firewall, autostart)
handfast identity                                   # print this device's identity packet
handfast pair --accept <id> | --reject <id>         # answer an incoming pairing request
handfast pair --request <id> | --unpair <id>        # initiate pairing (prints 8-char SAS key) or unpair
handfast share --device <id> <path>                 # send a local file over payload TLS
handfast share --device <id> --text <text>          # send text to the peer clipboard
handfast share --device <id> --url <url>            # send an http/https/mailto URL
handfast ping --device <id> [--message <msg>]       # send a ping
handfast ring --device <id>                         # ring the remote device (alias: findmyphone)
handfast remote --device <id> <action>              # mpris-*, command, volume, mute, sftp, contacts-sync
handfast service install|uninstall|start|stop|status
handfast update check|apply
handfast version
```

## Build from Source

Requires **Rust 1.95 or newer** (`eframe 0.38.1` requires Rust 1.95 for
`--features gui`; headless crates require 1.90+).

```sh
cargo build --workspace
cargo build -p handfast-daemon --features gui       # with the egui window
cargo test --workspace --all-targets
cargo test -p handfast-daemon --features gui --lib
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p handfast-daemon --features gui --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run -p handfast-testkit -- self-test
cargo run -p handfast-testkit -- tls-self-test
cargo run -p handfast-testkit -- payload-self-test
cargo run -p xtask -- build                         # release build with GUI
```

On Linux, building `--features gui` requires X11/Wayland/OpenGL development
headers: `libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev`.

On Windows, the desktop GUI is a native **WinUI 3** app (`ui/winui/Handfast.WinUI.csproj`,
built with `.NET 10 SDK` + `Microsoft.WindowsAppSDK 1.6` and `Windows SDK 10.0.26100.0`).
Rust `--features gui` compiles **zero** `eframe`/`egui` dependencies on Windows
and exports `handfast_daemon.dll` (C-ABI JSON bridge) alongside `handfast.exe`;
`cargo run -p xtask -- build` compiles both Rust artifacts and publishes the
WinUI 3 desktop bundle into `target/release/winui/`.

Daemon integration tests automatically set `HANDFAST_HEADLESS_DESKTOP=1` so
running `cargo test` never opens host browser tabs, modifies your clipboard, or
displays OS notifications.

## Desktop Studio (`handfast gui`)

- **Windows**: Native **WinUI 3** Fluent desktop studio (`Handfast.WinUI.exe`,
  Mica backdrop, `NavigationView`, `InfoBadge`, `InfoBar`, WinRT `FileOpenPicker`
  / `FolderPicker` & `StorageFile` drag-and-drop), launched automatically by
  `handfast` or `handfast gui [--minimized|--tray]`.
- **Linux**: Native Rust `egui`/`eframe` desktop studio behind `--features gui`.

Both desktop studios provide the same 8-workspace control center with keyboard
shortcuts (`Ctrl+1..8`, `Ctrl+R`) and persistent `gui.toml` preferences
(Dark / Light / Follow System theme, close-to-tray, start minimized, polling
cadence, and touchpad sensitivity):

1. **Overview**: Daemon KPIs, local TLS identity & SHA-256 fingerprint copy,
   connected device telemetry cards (battery gauge, dual-SIM signal bars, quick
   actions), and host adapter coverage across all 31 plugins.
2. **Devices & Pairing**: Incoming pairing approval with 8-character SAS
   verification key, paired device directory (ping/ring/two-step unpair), and
   nearby unpaired discovery.
3. **Share & Transfers**: Window-wide drag-and-drop multi-file, folder, URL, and
   text dropzone, native off-thread OS file picker, clipboard/text push, URL
   launcher, and live transfer progress with per-transfer cancellation.
4. **Notifications & SMS**: Mirrored phone notifications (dismiss, actions,
   inline reply) and virtualized SMS thread browsing with contact name
   resolution, attachment download, and composer.
5. **Media, Volume, Commands, SFTP & Contacts**: MPRIS playback deck (with seek,
   loop status, and shuffle controls), remote volume sinks, remote command
   triggers, on-demand SFTP browser/credentials (ephemeral passwords fetched
   only when requested), and searchable vCard contacts.
6. **Remote Input & Presentation**: Sub-pixel virtual touchpad (move/click/
   scroll), laser presenter mode, remote keyboard with modifiers & special keys,
   and remote device lock.
7. **Features & Plugins (All 31 Plugins)**: Global defaults and per-device
   hot-toggles (online or offline), host adapter diagnostics, and expandable
   wire packet capability inspector.
8. **Settings, Service, Firewall, Updates & Logs**: Visual `plugins.toml` and
   device/incoming-folder editor, `gui.toml` preferences, autostart & firewall
   diagnostics, one-click redacted diagnostics report (`handfast doctor`),
   verified GitHub updater, and bounded live `handfast.log` tailer.

On Windows, `handfast gui` runs with a native `Shell_NotifyIconW` system tray
icon (dynamic Connected / Idle / Attention / Stopped badges, right-click menu,
Explorer restart recovery), close-to-tray, single-instance window activation,
and zero-XAML cold start under `handfast gui --minimized` (`--tray`) until the
first window open. On Linux, single-instance activation and off-thread
`zenity`/`kdialog` pickers are supported while native system tray integration
degrades gracefully without extra C tray dependencies.

## Setup & Troubleshooting

- **Peers not discovered on Windows**: A per-user MSI cannot add Windows
  Firewall rules. Run `handfast service install` to print the two elevated
  `netsh` commands for private networks (`UDP 1716` and `TCP 1716-1764`).
- **Peers not discovered on Linux**: Allow `1716/udp` and `1716:1764/tcp` on
  your LAN interface (for example, `sudo ufw allow 1716/udp && sudo ufw allow 1716:1764/tcp`).
- **Optional plugins (`runcommand`, `sendnotifications`, `contacts`,
  `mmtelephony`)**: Disabled/inert by default until configured in
  `plugins.toml` next to `state.db` (or `--config-file`). See
  [docs/PARITY.md](docs/PARITY.md#configuration).
- **Verifying pairing codes**: Compare the 8-character uppercase hex
  `verificationKey` shown by Handfast (terminal prompt, `handfast status`,
  `handfast pair --request`, or `handfast gui`) against the key shown on
  Android or `kdeconnect-kde` before accepting.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `handfast-proto` | Packet model (`Packet.id` int/string + monotonic ms IDs), framing, identity, capabilities, pairing bodies |
| `handfast-net` | UDP discovery (with subnet directed broadcasts & Windows `SIO_UDP_CONNRESET` handling), TLS 1.2/1.3 links, link manager, v7/v8 `PairingSession` & 8-char `verificationKey`, payload TLS |
| `handfast-runtime` | Plugin trait (`on_connect`/`on_packet`/`on_tick`/`on_action`/`on_disconnect`), registry, per-device `DeviceHost`, supervision |
| `handfast-plugins` | All 31 KDE Connect plugin wire contracts and roster |
| `handfast-desktop` | Desktop adapter traits, `LocalFiles`, `winacl`, mock backend, Linux backends, native Windows Win32/WinRT backends |
| `handfast-store` | `redb` ACID store for identity, device pins, per-device plugin enablement, and migrations |
| `handfast-testkit` | Independent wire/TLS/payload peer, 44 golden vectors, and self-test CLI |
| `handfast-daemon` | `handfast` binary + `handfast_daemon.dll` C-ABI FFI bridge, daemon composition root, control IPC, CLI, service manager, updater, Linux `egui` GUI (`cfg(not(windows))`), Windows WinUI 3 launcher |
| `ui/winui` | Native Windows 11 **WinUI 3** (Windows App SDK 1.6, `.NET 10`, C#/XAML) 8-workspace Fluent desktop studio calling `handfast_daemon.dll` |
| `xtask` | Format, lint, test, build, version bumping (`bump-version`), packaging (`.deb`, `.rpm`, `.pkg.tar.zst`, `.msi`, portable), and `SHA256SUMS` tasks |
| `fuzz` | Separate `cargo-fuzz` workspace with 6 fuzz targets (`frame_decode`, `control_frame`, `identity_json`, `identity_hello_json`, `discovery_announcement_json`, `share_request`) |

## Security

See [SECURITY.md](SECURITY.md) for the full threat model and vulnerability
reporting process. Key guarantees:

- Workspace enforces `unsafe_code = "deny"` and Clippy `unwrap_used`/`expect_used`/`panic` warnings denied in CI; OS FFI is isolated to narrow, documented `#[allow(unsafe_code)]` blocks in `handfast-desktop`, `handfast-net`, and `handfast-daemon`.
- TLS 1.2 and TLS 1.3 with mutual self-signed certificates, CN == `deviceId`, and plaintext/cert/encrypted identity correlation (CVE-2025-66270 defense).
- Trust is a persisted SHA-256 certificate pin; pin mismatches are refused without clearing the pin. Unpaired peers can send only `kdeconnect.pair` packets.
- Private keys are held in `Zeroizing<Vec<u8>>`.
- Incoming file and attachment transfers sanitize path traversal, Windows reserved device names (`CON`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, etc.), NTFS Alternate Data Streams (`:stream`), symlinks, and Windows reparse points/junctions; state directories and incoming folders get `0700`/`0600` on Unix and protected single-user DACLs on Windows.
- Control IPC uses Unix domain sockets with peer-credential checks on Unix and per-`data_dir` named pipes with current-user DACLs on Windows; `handfast_daemon.dll` enforces a `4 MiB` request cap and volatile-zeroizes every response buffer on free.
- `handfast update` enforces an exact GitHub HTTPS host allowlist on every redirect hop (rejecting control chars, authority backslashes, and non-`443` ports), verifies `SHA256SUMS`, and verifies Authenticode with full-chain revocation checks (`WTD_REVOKE_WHOLECHAIN`) on Windows.
- Packaged and installed Linux systemd user units enforce `NoNewPrivileges=yes`, `LockPersonality=yes`, `RestrictRealtime=yes`, `RestrictSUIDSGID=yes`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, and `SystemCallArchitectures=native`.
- Release binaries ship [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) covering bundled BSL-1.0, CDLA-Permissive-2.0 (`webpki-roots`), OFL-1.1, Ubuntu-font-1.0, and MIT/Bitstream font licenses.

## Documentation

- [Security Policy](SECURITY.md): threat model, hardening controls, and private vulnerability reporting.

- [Architecture](docs/ARCHITECTURE.md): crate boundaries, runtime, link/pairing layer, desktop adapters, Windows ACLs, and CI.
- [Interop](docs/INTEROP.md): official KDE Connect Android & `kdeconnect-kde` real-hardware test plan and CI verification boundary.
- [Parity matrix](docs/PARITY.md): all 31 plugins across Linux, Windows, and Android interop, plus `plugins.toml` configuration.
- [Releasing](docs/RELEASING.md): automated release cuts, Mend Renovate, signing secrets, multi-distro packaging assets, and install runbook.
- [Changelog](CHANGELOG.md): version history and notable changes.

## License

MIT. Handfast speaks the KDE Connect wire protocol but shares no code with the
KDE projects and is not affiliated with KDE e.V.
