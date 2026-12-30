# Parity Matrix

Target: wire protocol v7/v8 interoperability with the official **KDE Connect
Android** and **`kdeconnect-kde`** desktop clients across all 31 KDE Connect
plugins, on **Linux** and **Windows** desktop hosts.

## Status Legend

- **Automated Wire/Testkit**: Plugin wire schema, `DeviceHost` dispatch, and
  unit/conformance tests pass in CI (`44` golden vectors in `handfast-testkit` +
  `handfast-plugins` / `handfast-daemon` test suites).
- **Linux Host**: Status of the desktop adapter on Linux (`native`/`CLI tool`,
  `no adapter needed`, `opt-in config`, or `not wired`).
- **Windows Host**: Status of the desktop adapter on Windows (`native Win32/WinRT`,
  `no adapter needed`, `opt-in config`, or `not wired`).
- **Android Interop Role**: How the official KDE Connect Android app interacts
  with this plugin (Handfast does not include an in-repo Android client).
- **Live Device E2E**: Whether verified on physical Android / `kdeconnect-kde`
  hardware. Entries marked `Windows 11 <-> Android 1.37.6` were verified live
  against official KDE Connect Android `1.37.6` (see
  [docs/INTEROP.md](INTEROP.md#recorded-live-hardware-runs)); Linux hosts,
  `kdeconnect-kde` desktop peers, and all other entries remain **unverified**
  until recorded on real hardware.

| # | Plugin | Wire packets | Linux Host | Windows Host | Android Interop Role | Automated Wire/Testkit | Live Device E2E |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `battery` | `kdeconnect.battery` | `/sys/class/power_supply` | Native Win32 `GetSystemPowerStatus` (omits outbound when no battery) | Bidirectional battery state | yes | Windows 11 <-> Android 1.37.6 (phone->desktop); Linux unverified |
| 2 | `clipboard` | `kdeconnect.clipboard`, `.clipboard.connect` | `wl-clipboard` (Wayland) / `xclip` or `xsel` (X11) | Native Win32 `HWND_MESSAGE` worker + `WM_CLIPBOARDUPDATE` | Bidirectional text clipboard | yes | Windows 11 <-> Android 1.37.8 (bidirectional + force-stop reconnect); Linux unverified |
| 3 | `connectivity-report` | `kdeconnect.connectivity_report` | No adapter needed | No adapter needed | Phone -> desktop cellular signal | yes | Windows 11 <-> Android 1.37.6; Linux unverified |
| 4 | `contacts` | `kdeconnect.contacts.request_all_uids_timestamps`, `.request_vcards_by_uid`, `.response_uids_timestamps`, `.response_vcards` | Client sync built-in; server opt-in via `[contacts] directory` | Client sync built-in; server opt-in via `[contacts] directory` | Phone -> desktop sync (and optional desktop -> peer vCards) | yes | unverified (request sent on Windows 11 <-> Android 1.37.6; peer permission not enabled) |
| 5 | `digitizer` | `kdeconnect.digitizer`, `.digitizer.session` | `xdotool` (X11) | Native Win32 `SendInput` (absolute) | Phone -> desktop stylus input | yes | unverified |
| 6 | `findmyphone` | `kdeconnect.findmyphone.request` | No adapter needed (CLI `ring` / GUI) | No adapter needed (CLI `ring` / GUI) | Desktop -> phone ring | yes | Windows 11 <-> Android 1.37.6; Linux unverified |
| 7 | `findthisdevice` | `kdeconnect.findmyphone.request` | `notify-send` | Native WinRT Toast | Phone -> desktop ring alert | yes | Windows 11 <-> Android 1.37.6; Linux unverified |
| 8 | `lockdevice` | `kdeconnect.lock`, `.lock.request` | `loginctl` | Native Win32 `LockWorkStation` | Phone -> desktop lock | yes | unverified (connect state verified on Windows 11 <-> Android 1.37.6; lock trigger skipped) |
| 9 | `mmtelephony` | `kdeconnect.telephony`, `.telephony.request_mute` | Opt-in `[mmtelephony] enabled = true` (`mmcli`) | Not wired (Linux ModemManager only) | Desktop modem -> peer call state | yes | unverified |
| 10 | `mousepad` | `kdeconnect.mousepad.request`, `.echo`, `.keyboardstate` | `xdotool` (X11) | Native Win32 `SendInput` | Phone -> desktop remote mouse & keyboard | yes | Windows 11 <-> Android 1.37.6 (pointer); Linux unverified |
| 11 | `mpriscontrol` | `kdeconnect.mpris`, `.mpris.request` | `playerctl` | Not wired (not advertised) | Phone -> desktop media control | yes | unverified |
| 12 | `mprisremote` | `kdeconnect.mpris`, `.mpris.request` | No adapter needed (CLI `remote mpris-*`) | No adapter needed (CLI `remote mpris-*`) | Desktop -> phone/peer media control | yes | Windows 11 <-> Android 1.37.6 (player list); Linux unverified |
| 13 | `notifications` | `kdeconnect.notification`, `.notification.action`, `.notification.reply`, `.notification.request` | `notify-send` + `gdbus` close | Native WinRT Toast + `History.Remove` | Phone -> desktop notifications + reply/dismiss/action | yes | unverified |
| 14 | `pausemusic` | `kdeconnect.telephony` | `playerctl` | Not wired (not advertised) | Phone call pauses desktop media | yes | unverified |
| 15 | `ping` | `kdeconnect.ping` | `notify-send` (CLI `ping` / GUI) | Native WinRT Toast (CLI `ping` / GUI) | Bidirectional ping | yes | Windows 11 <-> Android 1.37.6 (bidirectional); Linux unverified |
| 16 | `presenter` | `kdeconnect.presenter` | Contract only; no GUI overlay wired (not advertised) | Contract only; no GUI overlay wired (not advertised) | Phone -> desktop laser pointer (pending GUI overlay) | yes | unverified |
| 17 | `remotecommands` | `kdeconnect.runcommand`, `.runcommand.request`, `.runcommand.output` | No adapter needed (CLI `remote command`) | No adapter needed (CLI `remote command`) | Desktop -> peer command trigger | yes | unverified |
| 18 | `remotecontrol` | `kdeconnect.mousepad.request` | No adapter needed | No adapter needed | Desktop -> peer pointer control | yes | unverified |
| 19 | `remotekeyboard` | `kdeconnect.mousepad.request`, `.mousepad.echo`, `.mousepad.keyboardstate` | No adapter needed | No adapter needed | Desktop -> phone remote keyboard | yes | unverified |
| 20 | `remotesystemvolume` | `kdeconnect.systemvolume`, `.systemvolume.request` | No adapter needed (CLI `remote volume`/`mute`) | No adapter needed (CLI `remote volume`/`mute`) | Desktop -> peer volume control | yes | unverified |
| 21 | `runcommand` | `kdeconnect.runcommand`, `.runcommand.request`, `.runcommand.output` | Opt-in allowlist in `plugins.toml` (direct argv, no shell) | Opt-in allowlist in `plugins.toml` (direct argv, Windows paths supported) | Phone -> desktop allowlisted commands (`canAddCommand: false`) | yes | unverified |
| 22 | `screensaver-inhibit` | Connection state | `systemd-inhibit` | Native Win32 `SetThreadExecutionState` | Inhibits sleep/screensaver while paired peer connected | yes | unverified |
| 23 | `sendnotifications` | `kdeconnect.notification`, `.notification.request` | `notify-send` mirror, gated by `[sendnotifications] apps` | Native WinRT Toast, gated by `[sendnotifications] apps` | Desktop -> phone notifications | yes | unverified |
| 24 | `sftp` | `kdeconnect.sftp`, `.sftp.request` | Client request (`remote sftp`) wired; local SFTP server not wired | Client request (`remote sftp`) wired; local SFTP server not wired | Desktop requests Android SFTP mount info (`startBrowsing: true`) | yes | Windows 11 <-> Android 1.37.6 (client request); Linux unverified |
| 25 | `share` | `kdeconnect.share.request`, `.share.request.update` | Payload TLS, `LocalFiles`, `xdg-open` | Payload TLS, `LocalFiles` (DACL + reparse-point check), `ShellExecuteW` (`http`/`https`) | Bidirectional file, text, and URL share | yes | Windows 11 <-> Android 1.37.6 (bidirectional files/text/URL); Linux unverified |
| 26 | `shareinputdevices` | `kdeconnect.shareinputdevices`, `.shareinputdevices.request` | `xdotool` (X11), gated on explicit share request | Native Win32 `SendInput`, gated on explicit share request | Desktop-to-desktop input sharing (no double-dispatch with `mousepad`) | yes | unverified |
| 27 | `shareinputdevicesremote` | `kdeconnect.shareinputdevices`, `.shareinputdevices.request`, `kdeconnect.mousepad.request` | No adapter needed | No adapter needed | Desktop-to-desktop input sharing sender | yes | unverified |
| 28 | `sms` | `kdeconnect.sms.messages`, `.sms.request`, `.sms.request_conversation`, `.sms.request_conversations`, `.sms.request_attachment`, `.sms.attachment_file` | No adapter needed (v2 `sendSms` + attachment `Transfer`) | No adapter needed (v2 `sendSms` + attachment `Transfer`) | Desktop -> Android SMS history, send, and attachments | yes | unverified |
| 29 | `systemvolume` | `kdeconnect.systemvolume`, `.systemvolume.request` | `wpctl` (PulseAudio/PipeWire) | Not wired (not advertised) | Phone -> desktop volume control | yes | unverified |
| 30 | `telephony` | `kdeconnect.telephony` | `notify-send` (caller PII redacted in logs) | Native WinRT Toast (caller PII redacted in logs) | Phone -> desktop call alerts | yes | unverified |
| 31 | `virtualmonitor` | `kdeconnect.virtualmonitor`, `.virtualmonitor.request` | Contract only; not auto-installed (not advertised) | Contract only; not auto-installed (not advertised) | Desktop-to-desktop virtual display (Android has no support) | yes | unverified |

## Honest Capability Advertisement Rules

Handfast advertises a plugin's packet types in `incomingCapabilities` /
`outgoingCapabilities` **only** when the host actually has the required desktop
adapter installed (`Registry::capabilities(&desktop)`):

- **Presenter (`presenter`)** and **Virtual Monitor (`virtualmonitor`)** have
  complete wire contracts and unit tests, but because `handfast daemon` does not
  yet wire a real fullscreen presentation overlay or production virtual display
  driver, neither adapter is installed by default and neither capability is
  falsely advertised to peers.
- **SFTP (`sftp`)** is advertised as a client (requesting `startBrowsing: true`
  from Android and receiving redacted `SftpRemoteSession` details). Handfast
  does not advertise or spawn a local desktop `sshd` server by default.
- **Windows Media & Volume**: Because Windows SMTC and WASAPI adapters are not
  yet implemented, `mpriscontrol`, `pausemusic`, and `systemvolume` are not
  advertised on Windows.
- **Clipboard file sync**: Unimplemented `kdeconnect.clipboard.file` is not
  advertised.

## Configuration (`plugins.toml`)

Settings live in `plugins.toml` next to `state.db` (overridable via
`--config-file`). A missing file uses safe defaults: `runcommand` executes
nothing, `sendnotifications` forwards nothing, `contacts` does not serve local
files, and `mmtelephony` is disabled.

```toml
[runcommand]
# key:command, or key:Display name:command
commands = "lock:loginctl lock-session, music:Music:playerctl play-pause"

[sendnotifications]
apps = "firefox,kmail"

[contacts]
directory = "/home/alice/addressbook"

[mmtelephony]
# Linux only: explicitly enable ModemManager polling via mmcli
enabled = true
```

A malformed `plugins.toml` is a fatal startup error with a line number rather
than being silently ignored. Both `plugins.toml` (RunCommand allowlist,
`sendnotifications` apps, `contacts` directory, `mmtelephony` flag) and
persisted `device_name` / `incoming_dir` / global & per-device 31-plugin
inclusions (`plugin_state_v1` in `state.db`) can also be edited visually in
`handfast gui` (**Features & Plugins** and **Settings** workspaces), which
validates, atomically writes `plugins.toml`, and hot-toggles active sessions
live over the local control channel.
