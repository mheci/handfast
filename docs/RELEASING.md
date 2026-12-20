# Releasing

Releases are cut from a `v<MAJOR>.<MINOR>.<PATCH>` tag matching the workspace
version in `Cargo.toml` (for example, `v0.3.0`), either automatically via
[`.github/workflows/auto-release.yml`](../.github/workflows/auto-release.yml) or
manually by pushing a tag.

## Assets

| Platform | Asset | Build host |
| --- | --- | --- |
| Debian 13 (Trixie, latest Stable), amd64 | `handfast_<version>_debian13_amd64.deb` | `rust:1.100-trixie` |
| Debian 12 (Bookworm), amd64 | `handfast_<version>_debian12_amd64.deb` | `rust:1.100-bookworm` |
| Ubuntu 26.04 LTS, amd64 | `handfast_<version>_ubuntu26.04_amd64.deb` | `ubuntu-26.04` |
| Ubuntu 24.04 LTS, amd64 | `handfast_<version>_ubuntu24.04_amd64.deb` | `ubuntu-24.04` |
| Fedora, x86_64 | `handfast-<version>-1.fedora.x86_64.rpm` | `fedora:latest` |
| Arch Linux, x86_64 | `handfast-bin-<pkgver>-1-x86_64.pkg.tar.zst` | `archlinux:latest` |
| NixOS / Nix Flakes (`x86_64-linux`, `aarch64-linux`) | Verified by `nix flake check` & `nix build .#handfast` | `ubuntu-latest` + Determinate Nix |
| Windows 11, x64 | `handfast-<msi-version>-x64.msi` | `windows-latest` |
| Linux x86_64, portable | `handfast-x86_64-unknown-linux-gnu` | `rust:1.100-bookworm` |
| Windows x64, portable (signed releases) | `handfast-x86_64-pc-windows-msvc.exe` & `handfast-x86_64-pc-windows-msvc-winui.zip` | `windows-latest` |
| All platforms | `THIRD-PARTY-NOTICES.md` | `ubuntu-latest` |
| Every file above | `SHA256SUMS` | `ubuntu-latest` |

The Debian package version replaces `-` with `~`. The Arch package version
replaces `-` with `_`. The MSI version drops any pre-release suffix. For
`0.3.0` every asset uses `0.3.0`.

Every job builds with `cargo run -p xtask -- build`, which runs
`cargo build --release --locked -p handfast-daemon --features gui`. On Windows
MSVC, `build.rs` generates a multi-size (`16/32/48/256`) `handfast.ico` and
embeds both the application icon and `VERSIONINFO` metadata into `handfast.exe`
via `rc.exe`, exports `handfast_daemon.dll` (the C-ABI bridge), and `xtask msi`
publishes a self-contained native **WinUI 3** desktop studio
(`ui/winui/Handfast.WinUI.csproj`, Windows App SDK 1.6, `-p:SelfContained=true`)
into `target/release/winui/`, harvesting it with WiX `heat.exe` so clean
Windows 11 machines require no preinstalled `.NET 10` runtime. `xtask portable`
bundles `dist/handfast-x86_64-pc-windows-msvc-winui.zip` alongside the
standalone `handfast-x86_64-pc-windows-msvc.exe` updater asset. The Linux jobs
install the Vulkan loader, Mesa Vulkan drivers, Wayland client, XCB, and
xkbcommon runtime libraries loaded dynamically by the Rune GUI.
The portable assets are signed on Windows; `handfast update` downloads the bare
binary asset for its target triple and verifies `SHA256SUMS` (+ Authenticode
with full-chain revocation checks on Windows).

## Automated release cuts & Mend Renovate

### Mend Renovate (`renovate.json`)

Repository dependencies are kept up to date by **Mend Renovate** (`renovate.json`)
across:

- **Cargo** (`Cargo.toml` / `Cargo.lock` workspace + `fuzz/`)
- **NuGet** (`ui/winui` and `ui/winui-tests`)
- **Nix Flakes** (`flake.nix` / `flake.lock`)
- **GitHub Actions & CI containers** (with `helpers:pinGitHubActionDigests` SHA pinning)

Renovate uses Conventional Commits (`fix(deps):` for runtime Cargo and WinUI
NuGet dependencies; `chore(deps):` / `chore(ci):` / `chore(nix):` for dev, fuzz,
Nix, and CI tooling) and auto-merges passing PRs once all required CI checks
succeed.

### Automated Release Pipeline (`.github/workflows/auto-release.yml`)

1. **Prepare Release PR (`prepare-release-pr`)**:
   - Triggered on pushes to `main` (ignoring `chore(release):` commits) or
     manually via `workflow_dispatch` (`bump: auto|patch|minor|major` or an
     explicit `version: MAJOR.MINOR.PATCH`).
   - Inspects Conventional Commits since the latest `v*` tag (`BREAKING CHANGE`
     / `!:` -> major on `>=1.x`, minor on `0.x`; `feat:` -> minor; `fix:` /
     `perf:` / `revert:` -> patch; skips cleanly when no releasable commits
     exist on auto-push).
   - Runs `cargo run -p xtask -- bump-version <next>` (atomically updating
     `Cargo.toml`, internal `crates/*/Cargo.toml` path-dep versions, and
     `ui/winui/Handfast.WinUI.csproj`), refreshes `Cargo.lock`, prepends notes
     to `CHANGELOG.md`, writes `docs/releases/<next>.md` if absent, and opens
     or updates the `release/v<next>` pull request (`chore(release): v<next>`).
2. **Cut Tag & Publish (`cut-tag-and-publish` -> `release.yml`)**:
   - When the release PR merges to `main` (so `Cargo.toml`'s workspace version
     has no matching `v<version>` tag on `origin`), `auto-release.yml` creates
     and pushes annotated tag `v<version>` and immediately calls
     `./.github/workflows/release.yml` via `workflow_call` (`tag: v<version>`).
   - Calling `release.yml` directly via `workflow_call` avoids GitHub's
     `GITHUB_TOKEN` tag-push trigger suppression without requiring a PAT.

## Signing secrets

The Windows job signs `handfast.exe`, `handfast_daemon.dll`, `Handfast.WinUI.exe`,
and the `.msi` when both secrets are present, then runs `signtool verify /pa /all`.
Without them it builds an unsigned MSI and the release still includes it. The
Windows updater refuses an unsigned asset, so self-update requires a signed
release.

| Secret | Value |
| --- | --- |
| `WINDOWS_CERT_PFX_BASE64` | Base64 of a code-signing PFX with the private key and certificate chain |
| `WINDOWS_CERT_PASSWORD` | Password for the PFX |

The certificate must chain to an authority that Windows trusts. A self-signed
certificate will fail verification in CI.

Create the base64 value on Windows:

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes("handfast.pfx"))
```

Or on Linux:

```sh
base64 -w0 handfast.pfx
```

Store the single-line result in `WINDOWS_CERT_PFX_BASE64`. The PFX is written
only to the runner's temporary directory and is removed by the `always()` step.

## Manual release cut

If you need to cut a release manually instead of merging an automated release PR:

1. Run `cargo run -p xtask -- bump-version <version>` and `cargo check --workspace`
   to refresh `Cargo.lock`, then run the normal local checks.
2. Update `CHANGELOG.md` and add `docs/releases/<version>.md` (the publish job
   uses that file as the release body when present, falling back to
   `--generate-notes`).
3. Commit, push to `main`, and wait for CI to pass.
4. Tag the commit and push the tag:

   ```sh
   git tag -a v0.3.0 -m "Release v0.3.0"
   git push origin v0.3.0
   ```

A manual `workflow_dispatch` run on `release.yml` builds and uploads run
artifacts without publishing a GitHub release. Set `sign_windows` to `false` to
build an unsigned MSI without signing secrets.

## Build packages locally

```sh
cargo run -p xtask -- build                                # target/release/handfast + WinUI 3 on Windows
cargo run -p xtask -- portable                             # dist/handfast-<target>(.exe) (+ winui zip on Windows)
cargo run -p xtask -- deb --glibc auto --label debian13    # dist/handfast_<version>_debian13_amd64.deb
cargo run -p xtask -- rpm --label fedora --out dist        # dist/handfast-<version>-1.fedora.x86_64.rpm
cargo run -p xtask -- arch --out dist                      # dist/handfast-bin-<pkgver>-1-x86_64.pkg.tar.zst
cargo run -p xtask -- msi                                  # dist/handfast-<version>-x64.msi (self-contained WinUI 3)
cargo run -p xtask -- checksums                            # dist/SHA256SUMS
cargo run -p xtask -- bump-version 0.3.1                   # bump Cargo.toml, crates/*, and Handfast.WinUI.csproj
nix flake check && nix build .#handfast                    # NixOS flake build & module check
```

`xtask deb` calls `packaging/linux/make-deb.sh` (`dpkg-deb` + `bash`; `--glibc auto`
auto-detects the host `libc6` version). `xtask rpm` calls
`packaging/linux/make-rpm.sh` (`rpmbuild`). `xtask arch` calls
`packaging/linux/make-arch.sh` (`makepkg`). `xtask msi` requires WiX Toolset
3.14 (`heat.exe`, `candle.exe`, `light.exe`) resolved from `WIX_BIN` or `PATH`.

## Install

Debian 13 (Trixie, latest Debian Stable) / Debian 12 (Bookworm):

```sh
sudo apt install ./handfast_0.3.0_debian13_amd64.deb
# or ./handfast_0.3.0_debian12_amd64.deb on Debian 12
systemctl --user enable --now handfast
```

Ubuntu 26.04 LTS / Ubuntu 24.04 LTS:

```sh
sudo apt install ./handfast_0.3.0_ubuntu26.04_amd64.deb
# or ./handfast_0.3.0_ubuntu24.04_amd64.deb on Ubuntu 24.04 LTS
systemctl --user enable --now handfast
```

Fedora:

```sh
sudo dnf install ./handfast-0.3.0-1.fedora.x86_64.rpm
systemctl --user enable --now handfast
```

Arch Linux:

```sh
sudo pacman -U handfast-bin-0.3.0-1-x86_64.pkg.tar.zst
systemctl --user enable --now handfast
```

NixOS / Home Manager:

```nix
# flake.nix input: handfast.url = "github:mheci/handfast";
imports = [ inputs.handfast.nixosModules.handfast ];
services.handfast = {
  enable = true;
  openFirewall = true;
  autostart = true;
  withDesktopTools = true;
};
```

Linux packages install `/usr/bin/handfast`, `/usr/lib/systemd/user/handfast.service`,
`/usr/share/applications/handfast.desktop`, `/usr/share/icons/hicolor/scalable/apps/handfast.svg`,
and license + third-party notices. `systemctl --user enable --now handfast`
starts the daemon at login. `handfast service install` writes a unit for the
current binary instead, which is what a portable install under `~/.local/bin`
needs.

Windows 11: open `handfast-0.3.0-x64.msi`. It installs per user to
`%LOCALAPPDATA%\Handfast` (with the self-contained WinUI 3 bundle under
`%LOCALAPPDATA%\Handfast\winui`), registers Add/Remove Programs branding, adds
a Start Menu shortcut named `Handfast` (with `System.AppUserModel.ID = Handfast`),
registers per-user logon autostart for both the console-free background daemon
(`handfast service install` Task Scheduler task) and the minimized WinUI 3
system tray client (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Handfast`),
and starts the daemon immediately (`ServiceStart`). Enterprise or silent
deployments can opt out of logon autostart with:

```powershell
msiexec /i handfast-0.3.0-x64.msi /qn ENABLE_AUTOSTART=0
```

On upgrade or uninstall, the MSI stops the running daemon before removing files
and runs `handfast service uninstall` (removing both the Task Scheduler task and
the `HKCU\...\Run` entry) only on full removal. Because a per-user install
cannot add Windows Firewall rules, run `handfast service install` once after
install to print the two elevated private-network `netsh` commands:

```text
netsh advfirewall firewall add rule name="Handfast (UDP 1716)" dir=in action=allow program="C:\Users\<you>\AppData\Local\Handfast\handfast.exe" protocol=UDP localport=1716 profile=private enable=yes
netsh advfirewall firewall add rule name="Handfast (TCP 1716-1764)" dir=in action=allow program="C:\Users\<you>\AppData\Local\Handfast\handfast.exe" protocol=TCP localport=1716-1764 profile=private enable=yes
```

Until those rules exist, the daemon runs but discovers no peers.

## Upgrading from 0.2.0

Windows: uninstall the 0.2.0 MSI once (Settings > Apps > Installed apps >
Handfast > Uninstall), then install 0.3.0. Windows Installer cannot replace a
per-machine product with a per-user product without elevation, and both carry
the same `UpgradeCode`. 0.3.0 and later upgrade in place with no manual step.

Linux: `apt` and `pacman` replace `handfastd` with `handfast` in one step. The
deb carries `Conflicts`, `Replaces` and `Provides: handfastd`; the Arch package
carries `conflicts=('handfastd-bin')` and `replaces=('handfastd-bin')`. The data
directory and the store schema do not change, so the install keeps its device ID
and its pairings.

## Manual checks

The workflow cannot prove these, so run them on the release candidate:

- Install the MSI on Windows 11, verify Add/Remove Programs icon, Start Menu
  shortcut, `handfast service status`, `HKCU\...\Run\Handfast` entry, and
  console-free sign-in autostart. Test `msiexec /i handfast.msi ENABLE_AUTOSTART=0`
  and verify full uninstall removes both the task and Run key.
- Inspect `.deb` (`dpkg-deb -I` / `dpkg-deb -c`), `.rpm` (`rpm -qip` / `rpm -qlp`),
  and `.pkg.tar.zst` (`tar -tf`) archives for `/usr/bin/handfast`, the systemd
  unit, `.desktop` file, `.svg` icon, and `THIRD-PARTY-NOTICES.md`.
- Run `handfast update check` and `handfast update apply` from a draft release.
- Run the real Android and KDE Connect desktop checklist in [INTEROP.md](INTEROP.md).
