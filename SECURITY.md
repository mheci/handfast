# Security Policy

## Threat Model

Handfast operates exclusively on the local network (LAN) and never relies on a
cloud relay, account service, or telemetry endpoint. Its security boundary
treats the LAN, unpaired devices, malformed wire packets, remote filenames,
remote URLs, and remote update redirects as untrusted.

## Implemented Defenses

- **Transport & Mutual Authentication**:
  - TLS 1.2 and TLS 1.3 with mutual self-signed certificates (`CN == deviceId`).
  - Protocol-8 identity re-exchange verifies plaintext hello `deviceId`, TLS
    peer certificate `CN`, and post-TLS encrypted identity `deviceId` all agree
    (CVE-2025-66270 defense).
  - Durable trust is strictly a persisted SHA-256 certificate pin in `state.db`
    (`devices_v1`). Certificate pin mismatches are refused without clearing the
    stored pin.
  - Unpaired links are capped, rate-limited per IP, idle-closed after 60 s, and
    restricted exclusively to `kdeconnect.pair` packets.
  - Private keys are stored in `Zeroizing<Vec<u8>>` and zeroized on drop.
- **Same-User Local Control IPC & C-ABI Boundary**:
  - Unix control endpoints use `0600` Unix domain sockets with peer-credential
    UID verification.
  - Windows control endpoints use per-`data_dir` named pipes with protected
    single-user SDDL DACLs and `PIPE_REJECT_REMOTE_CLIENTS`.
  - `handfast_daemon.dll` (`handfast_ffi_call`) enforces a `4 MiB` request cap
    (`MAX_FFI_REQUEST_BYTES`), catches panics at the C-ABI boundary, and
    volatile-zeroizes every response buffer in `handfast_ffi_free` (scrubbing
    on-demand SFTP credentials from heap memory before release).
  - Local diagnostic exports (`handfast doctor [--json]`, `BridgeOp::RunDoctor`,
    and the WinUI redacted diagnostics report) strictly omit private keys,
    ephemeral SFTP passwords, full certificate fingerprints, and peer IP
    addresses, while verifying state directory and `state.db` ownership and
    reparse-point safety.
  - Runtime log rotation (`RotatingLogWriter`) caps `handfast.log` +
    `handfast.log.1` at `5 MiB` each so unattended daemons cannot exhaust disk
    space.
- **Filesystem, Filename & URL Isolation**:
  - State directories, `state.db`, incoming roots, and `.handfast-tmp` receive
    `0700`/`0600` permissions on Unix and protected single-user DACLs on
    Windows (`SetNamedSecurityInfoW` with `PROTECTED_DACL_SECURITY_INFORMATION`),
    rejecting symlinks and Windows reparse points/junctions.
  - Incoming share and SMS attachment filenames (`sanitize_share_filename`)
    strip path traversal (`/` and `\`), drive prefixes (`C:`), NTFS Alternate
    Data Streams (`:stream`), control/bidi characters, and trailing dots/spaces,
    and neutralize Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`,
    `CLOCK$`, `CONIN$`, `CONOUT$`, `COM0`–`COM9`, `LPT0`–`LPT9`, superscripts).
  - Outbound/inbound URL opening restricts schemes (`http`/`https`, plus
    `mailto` where supported) and rejects control characters, empty authorities,
    and `-`-prefixed flag injection.
  - Linux external desktop adapters (`wl-clipboard`, `xclip`, `playerctl`,
    `wpctl`, `loginctl`, `notify-send`, `gdbus`, `mmcli`, `xdotool`) run with
    explicit command timeouts, child-process reaping, and argument validation;
    packaged and installed systemd user units enforce `NoNewPrivileges=yes`,
    `LockPersonality=yes`, `RestrictRealtime=yes`, `RestrictSUIDSGID=yes`,
    `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, and
    `SystemCallArchitectures=native`.
- **Verified Self-Update (`handfast update`)**:
  - Every initial URL and every manual redirect hop (`max_redirects(0)`) is
    validated against an exact HTTPS GitHub host allowlist (`ALLOWED_HOSTS`),
    rejecting control characters, whitespace, authority backslashes, and
    non-`443` ports.
  - Downloaded binaries are verified against `SHA256SUMS`, and on Windows must
    also pass Authenticode verification with full-chain revocation checks
    (`WTD_REVOKE_WHOLECHAIN`).
- **Memory & Lint Posture**:
  - Workspace enforces `unsafe_code = "deny"` and Clippy
    `unwrap_used`/`expect_used`/`panic` warnings denied in CI. Narrow
    `#[allow(unsafe_code)]` blocks with `// SAFETY:` invariants are confined to
    OS FFI in `handfast-desktop`, `handfast-net`, and `handfast-daemon`.
  - Continuous `cargo-fuzz` targets exercise wire framing, control framing,
    identity/discovery JSON, and share request parsing in CI.

## Reporting a Vulnerability

Please report suspected security vulnerabilities privately via GitHub Security
Advisories on `https://github.com/mheci/handfast/security/advisories/new`
instead of opening a public issue. Include reproduction steps, affected
version/platform, and any relevant packet captures or logs (redacting personal
IPs/device IDs).
