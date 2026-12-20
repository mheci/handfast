<p align="center">
  <img src="packaging/linux/handfast.svg" alt="Handfast icon" width="96" height="96" />
</p>

<h1 align="center">Handfast</h1>

<p align="center">
  A fast, native Rust rewrite of KDE Connect for Windows 11 and Linux.
</p>

---

Handfast talks the KDE Connect v7/v8 wire protocol directly, so it pairs out of the box with the official **KDE Connect Android**, **iOS**, and **`kdeconnect-kde`** desktop apps. Everything ships in one Rust binary (`handfast`) paired with a native **WinUI 3** desktop app on Windows 11 and a native **Rune** desktop app on Linux.

It is built to stay out of your way: the background daemon settles at **2 OS threads** and **~2.2 MB private RAM** on Windows, wakes from real OS events instead of busy polling, and the Windows app starts in the system tray without even loading XAML until you open the window.

## Features

All 31 KDE Connect plugin wire contracts are implemented:

- **Discovery & Pairing** — LAN UDP discovery, mutual TLS 1.2/1.3, persisted SHA-256 certificate pinning, and 8-character SAS verification keys.
- **Bi-directional Clipboard** — Instant sync both ways with echo-loop suppression, timestamp ordering, and native Windows `WM_CLIPBOARDUPDATE` event wakeups.
- **Files, Folders, Text & URLs** — Window-wide drag-and-drop, clipboard quick-share (`Ctrl+V`), multi-file batches, live progress, and per-transfer cancellation with clean `.part` cleanup.
- **Notifications & SMS** — Phone notifications mirrored to native toasts (with dismiss, actions, and inline reply) plus virtualized SMS thread browsing, contact name lookup, attachments, and quick-send (`Ctrl+Enter`).
- **Media, Volume & Commands** — MPRIS playback deck with seek slider, loop mode, and shuffle, remote audio sink volume/mute, custom remote commands, on-demand SFTP credentials, and searchable vCard contacts.
- **Remote Input & Device Actions** — Virtual touchpad with sub-pixel movement, keyboard input, presenter mode, ping, ring / Find My Phone, battery & dual-SIM signal telemetry, workstation lock, and screensaver inhibit.
- **Tray, Autostart & Diagnostics** — Native system tray integration (Win32 `Shell_NotifyIconW` status badges on Windows and D-Bus `StatusNotifierItem` via Rune on Linux), close-to-tray, logon autostart, `handfast doctor` health checks, one-click PII-redacted diagnostics export, and verified GitHub self-updates.

## Install

Grab the latest packages from [GitHub Releases](https://github.com/mheci/handfast/releases/latest):

### Windows 11 (x64)

Run `handfast-0.3.0-x64.msi`. It installs per-user under `%LOCALAPPDATA%\Handfast` (self-contained WinUI 3 app, Start Menu shortcut, logon autostart in tray, and daemon startup).

To install silently without logon autostart:

```powershell
msiexec /i handfast-0.3.0-x64.msi /qn ENABLE_AUTOSTART=0
```

Because a per-user installer cannot elevate, run `handfast service install` once after setup if Windows Firewall blocks LAN discovery — it prints the two `netsh` commands for private networks (`UDP 1716` and `TCP 1716-1764`).

### Debian & Ubuntu (amd64)

```sh
# Debian 13 (Trixie) / Debian 12 (Bookworm) / Ubuntu 26.04 LTS / Ubuntu 24.04 LTS
sudo apt install ./handfast_0.3.0_<distro>_amd64.deb
systemctl --user enable --now handfast
```

### Fedora (x86_64)

```sh
sudo dnf install ./handfast-0.3.0-1.fedora.x86_64.rpm
systemctl --user enable --now handfast
```

### Arch Linux (x86_64)

```sh
sudo pacman -U handfast-bin-0.3.0-1-x86_64.pkg.tar.zst
systemctl --user enable --now handfast
```

### NixOS & Nix Flakes (`x86_64-linux`, `aarch64-linux`)

Try it directly:

```sh
nix run github:mheci/handfast
```

Or enable the NixOS module (`nixosModules.handfast`, with firewall rules, desktop tools, and systemd unit) or Home Manager module (`homeManagerModules.handfast`):

```nix
{
  inputs.handfast.url = "github:mheci/handfast";
  imports = [ inputs.handfast.nixosModules.handfast ];

  services.handfast = {
    enable = true;
    openFirewall = true;
    autostart = true;
    withDesktopTools = true;
  };
}
```

## Platform Support

| Platform | Status | Notes |
| --- | --- | --- |
| **Windows 11 (x64)** | Native WinUI 3 + Rust daemon | Native Win32/WinRT adapters for clipboard, notifications, battery, remote input, lock, screensaver inhibit, shell URLs, and tray. Local host adapters for `mpriscontrol`, `systemvolume`, `mmtelephony`, `virtualmonitor`, and `presenter` overlay are not implemented yet and are not advertised. |
| **Linux (x86_64 / aarch64)** | Native Rune desktop app + Rust daemon | Vulkan GPU rendering with `cpu-boot` software fallback across Wayland and X11, D-Bus `StatusNotifierItem` tray, XDG portal file dialogs, AT-SPI2 accessibility, and standard desktop tools (`wl-clipboard`/`xclip`, `notify-send`/`gdbus`, `playerctl`, `wpctl`, `xdotool`, `loginctl`, `systemd-inhibit`, `xdg-open`, `/sys/class/power_supply`, optional `mmcli`). |
| **Android / iOS** | Interop via official KDE Connect | Handfast does not ship its own mobile app — pair directly with official KDE Connect on Android or iOS. |
| **macOS** | Not supported yet | — |

State lives in `%LOCALAPPDATA%\handfast` on Windows and `~/.local/share/handfast` (`$XDG_DATA_HOME/handfast`) on Linux. Pass `--data-dir <path>` on any command to override it.

## CLI

```sh
handfast daemon                                     # run the background daemon
handfast gui [--minimized|--tray]                   # launch the desktop app (or start in tray)
handfast status [--json]                            # show daemon status, devices, pairings & transfers
handfast doctor [--json] [--compact-store]          # run local health checks (ACLs, store, firewall, autostart)
handfast identity                                   # print this host's identity packet
handfast pair --request <id> | --unpair <id>        # start pairing (prints 8-char SAS key) or unpair
handfast pair --accept <id> | --reject <id>         # approve or reject an incoming pairing request
handfast share --device <id> <path>                 # send a file over payload TLS
handfast share --device <id> --text <text>          # push text to the peer's clipboard
handfast share --device <id> --url <url>            # open an http/https/mailto link on the peer
handfast ping --device <id> [--message <msg>]       # send a ping
handfast ring --device <id>                         # ring a misplaced phone
handfast remote --device <id> <action>              # mpris-*, command, volume, mute, sftp, contacts-sync
handfast service install|uninstall|start|stop|status
handfast update check|apply
handfast version
```

Keyboard shortcuts in the desktop app: `Ctrl+1`–`Ctrl+8` switch workspaces, `F5` / `Ctrl+R` refreshes, `Ctrl+V` quick-shares clipboard content on the Share tab, and `Ctrl+Enter` sends SMS messages.

## Building from Source

Requires **Rust 1.99.1+**.

- **Linux GUI runtime libraries** (loaded dynamically via `dlopen` for `--features gui`; no C headers needed at build time): `libvulkan1 mesa-vulkan-drivers libwayland-client0 libxcb1 libxkbcommon0 libxkbcommon-x11-0`
- **Windows GUI toolchain**: `.NET 10 SDK` + Windows App SDK 1.6 (`ui/winui/Handfast.WinUI.csproj`; Windows builds compile zero Linux GUI / Rune crates and bridge to Rust through `handfast_daemon.dll`)

```sh
cargo run --locked -p xtask -- build                # release daemon + desktop GUI
cargo run --locked -p xtask -- check                # fmt, clippy (-D warnings), tests, docs
cargo run --locked -p handfast-testkit -- self-test # loopback protocol, TLS & payload checks
```

Daemon integration tests set `HANDFAST_HEADLESS_DESKTOP=1` automatically, so running `cargo test` never opens browser tabs, touches your clipboard, or pops up OS notifications.

## Security

See [SECURITY.md](SECURITY.md) for the full threat model and reporting instructions. Highlights:

- `unsafe_code = "deny"` across the workspace (OS FFI is confined to small, documented blocks) and Clippy warnings denied in CI.
- Mutual TLS 1.2/1.3 with persisted SHA-256 certificate pinning, `Zeroizing` private keys, and plaintext/cert/encrypted identity correlation (CVE-2025-66270).
- Incoming filenames strip path traversal, Windows reserved names (`CON`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), NTFS Alternate Data Streams (`:stream`), symlinks, and junctions.
- Same-user IPC permissions (Unix peer credentials / Windows per-`data_dir` named-pipe DACLs), `4 MiB` FFI cap with volatile response zeroization, exact GitHub `:443` redirect allowlist + `SHA256SUMS` + Authenticode whole-chain revocation checks for self-updates, and hardened systemd user units.

## Docs

- [Architecture](docs/ARCHITECTURE.md) — crate layout, runtime scheduler, IPC, and CI pipeline
- [Feature Parity Matrix](docs/PARITY.md) — all 31 plugins across Windows, Linux, and Android interop, plus `plugins.toml`
- [Interoperability Guide](docs/INTEROP.md) — real-device test plan for KDE Connect Android and `kdeconnect-kde`
- [Security Policy](SECURITY.md) — threat model and private vulnerability reporting
- [Releasing](docs/RELEASING.md) — automated release cuts, Renovate, signing, and distro packaging
- [Changelog](CHANGELOG.md) — version history

## License

MIT. Handfast implements the KDE Connect wire protocol cleanly from scratch, shares no code with KDE projects, and is not affiliated with KDE e.V.
