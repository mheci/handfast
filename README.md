<p align="center">
  <img src="packaging/linux/handfast.svg" alt="Handfast icon" width="96" height="96" />
</p>

<h1 align="center">Handfast</h1>

<p align="center">
  A fast, native Rust rewrite of KDE Connect for Windows 11 and Linux.
</p>

---

Handfast speaks the KDE Connect v7/v8 wire protocol directly, so it pairs out of the box with the official KDE Connect Android, iOS, and `kdeconnect-kde` desktop apps. On Windows 11 it runs the WinUI 3 desktop studio, tray icon, embedded daemon, and CLI in one single-process `.NET 10` NativeAOT + Rust executable (`Handfast.exe`). On Linux it runs the Rune desktop studio, embedded daemon, and CLI in one Rust binary (`handfast`).

The background daemon runs in-process on a single-threaded Tokio runtime, wakes from OS events instead of busy polling, and starts in the tray without loading XAML until you open the window.

## Features

All 31 KDE Connect plugin wire contracts are implemented:

- **Discovery and pairing**: LAN UDP discovery, mutual TLS 1.2/1.3, persisted SHA-256 certificate pinning, fast paired-peer reconnect recovery, and 8-character SAS verification keys.
- **Bi-directional clipboard**: Instant sync both ways with echo-loop suppression, host-wide timestamp tracking, sub-second retry on lock contention, and native Windows `WM_CLIPBOARDUPDATE` wakeups.
- **Files, folders, text, and URLs**: Window-wide drag-and-drop, Explorer "Send to -> Handfast", clipboard quick-share (`Ctrl+V`), multi-file batches, live progress, and per-transfer cancellation with `.part` cleanup.
- **Notifications and SMS**: Phone notifications mirrored to native toasts (with dismiss, actions, and inline reply) plus virtualized SMS thread browsing, contact name lookup, attachments, and quick-send (`Ctrl+Enter`).
- **Media, volume, and commands**: MPRIS playback deck with seek slider, loop mode, and shuffle, remote audio sink volume/mute, custom remote commands, on-demand SFTP credentials, and searchable vCard contacts.
- **Remote input and device actions**: Virtual touchpad with sub-pixel movement, keyboard input, presenter mode, ping, ring / Find My Phone, battery and dual-SIM signal telemetry, workstation lock, and screensaver inhibit.
- **Tray, autostart, and diagnostics**: Native system tray (Win32 `Shell_NotifyIconW` on Windows, D-Bus `StatusNotifierItem` on Linux), close-to-tray, logon autostart, `handfast doctor`, redacted diagnostics export, and verified GitHub self-updates.

## Install

Download packages from [GitHub Releases](https://github.com/mheci/handfast/releases/latest):

### Windows 11 (x64)

Run `handfast-0.5.0-x64.msi`. It installs per-user to `%LOCALAPPDATA%\Handfast\Handfast.exe` with the Start Menu shortcut, Explorer "Send to -> Handfast" shortcut, logon autostart in tray, and an embedded single-process daemon (removing legacy `0.3.0` `winui\` leftovers on upgrade).

To install silently without logon autostart:

```powershell
msiexec /i handfast-0.5.0-x64.msi /qn ENABLE_AUTOSTART=0
```

Because a per-user installer cannot elevate, run `Handfast.exe service install` once if Windows Firewall blocks LAN discovery. It prints the two private-network `netsh` rules (`UDP 1716` and `TCP 1716-1764`).

### Debian and Ubuntu (amd64)

```sh
# Debian 13 (Trixie, Stable) / Debian 12 (Bookworm) / Ubuntu 26.04 LTS / Ubuntu 24.04 LTS
sudo apt install ./handfast_0.5.0_<distro>_amd64.deb
systemctl --user enable --now handfast
```

### Fedora (x86_64)

```sh
sudo dnf install ./handfast-0.5.0-1.fedora.x86_64.rpm
systemctl --user enable --now handfast
```

### Arch Linux (x86_64)

```sh
sudo pacman -U handfast-bin-0.5.0-1-x86_64.pkg.tar.zst
systemctl --user enable --now handfast
```

### NixOS and Nix Flakes (`x86_64-linux`, `aarch64-linux`)

Pre-built binaries for `handfast` and the default development shell are published to Cachix on every push to `main` and every release tag:

- Cache URL: `https://handfast.cachix.org`
- Public key: `handfast.cachix.org-1:+WSm4WYHGJQgIobEehl75cQU1Sm5JMd9I8NKqCJu1fg=`

Subscribe with Cachix so Nix downloads pre-built binaries instead of compiling from source:

```sh
cachix use handfast
```

Run directly with the flake's `nixConfig`:

```sh
nix run github:mheci/handfast --accept-flake-config
```

Or enable the NixOS module (`nixosModules.handfast`) or Home Manager module (`homeManagerModules.handfast`). Setting `services.handfast.useCachix = true` (the default) adds `https://handfast.cachix.org` and its public key to `nix.settings`:

```nix
{
  inputs.handfast.url = "github:mheci/handfast";
  imports = [ inputs.handfast.nixosModules.handfast ];

  services.handfast = {
    enable = true;
    openFirewall = true;
    autostart = true;
    withDesktopTools = true;
    useCachix = true;
  };
}
```

## Platform support

| Platform | Status | Notes |
| --- | --- | --- |
| **Windows 11 (x64)** | Native WinUI 3 + Rust daemon | Single `Handfast.exe` + `handfast_daemon.dll`. Native Win32/WinRT adapters for clipboard, notifications, battery, remote input, lock, screensaver inhibit, shell URLs, and tray. Local host adapters for `mpriscontrol`, `systemvolume`, `mmtelephony`, `virtualmonitor`, and `presenter` overlay are not implemented yet and are not advertised. |
| **Linux (x86_64 / aarch64)** | Native Rune studio + Rust daemon | Vulkan GPU rendering with `cpu-boot` fallback across Wayland and X11, D-Bus `StatusNotifierItem` tray, XDG portal pickers, AT-SPI2 accessibility, and standard tools (`wl-clipboard`/`xclip`/`xsel`, `notify-send`/`gdbus`, `playerctl`, `wpctl`, `xdotool`, `loginctl`, `systemd-inhibit`, `xdg-open`, `/sys/class/power_supply`, optional `mmcli`). |
| **Android / iOS** | Interop via official KDE Connect | Pair directly with official KDE Connect on Android or iOS. |
| **macOS** | Not supported yet | |

State lives in `%LOCALAPPDATA%\handfast` on Windows and `~/.local/share/handfast` (`$XDG_DATA_HOME/handfast`) on Linux. Pass `--data-dir <path>` to override it.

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

Keyboard shortcuts in the desktop app: `Ctrl+1` through `Ctrl+8` switch workspaces, `F5` or `Ctrl+R` refreshes, `Ctrl+V` quick-shares clipboard text on the Share tab, and `Ctrl+Enter` sends SMS messages.

## Building from source

Requires Rust 1.99.1+.

- **Linux GUI runtime libraries** (loaded via `dlopen` for `--features gui`): `libvulkan1 mesa-vulkan-drivers libwayland-client0 libxcb1 libxkbcommon0 libxkbcommon-x11-0`
- **Windows GUI toolchain**: `.NET 10 SDK` + Windows App SDK 2.x (`ui/winui/Handfast.WinUI.csproj`; Windows builds compile zero Rune crates)

```sh
cargo run --locked -p xtask -- build                # release daemon + desktop GUI
cargo run --locked -p xtask -- check                # fmt, clippy (-D warnings), tests, docs
cargo run --locked -p handfast-testkit -- self-test # loopback protocol, TLS & payload checks
```

## Security

See [SECURITY.md](SECURITY.md) for the threat model and reporting instructions.

## Docs

- [Architecture](docs/ARCHITECTURE.md): crate layout, runtime model, IPC, and security invariants
- [Parity matrix](docs/PARITY.md): all 31 plugins across Windows, Linux, and Android interop, plus `plugins.toml`
- [Interoperability](docs/INTEROP.md): automated vs live hardware verification and test checklist
- [Releasing](docs/RELEASING.md): automated release cuts, signing, and distro packaging
- [Changelog](CHANGELOG.md)
- [Glossary](GLOSSARY.md)
