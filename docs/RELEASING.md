# Releasing

Releases are cut from a `v<MAJOR>.<MINOR>.<PATCH>` tag matching `[workspace.package] version` in `Cargo.toml`, either through [`.github/workflows/auto-release.yml`](../.github/workflows/auto-release.yml) or by pushing a tag manually.

## Release assets

| Platform | Asset | Build host |
| --- | --- | --- |
| Debian 13 (Trixie, Stable), amd64 | `handfast_<version>_debian13_amd64.deb` | `rust:1.100-trixie` |
| Debian 12 (Bookworm), amd64 | `handfast_<version>_debian12_amd64.deb` | `rust:1.100-bookworm` |
| Ubuntu 26.04 LTS, amd64 | `handfast_<version>_ubuntu26.04_amd64.deb` | `ubuntu-26.04` |
| Ubuntu 24.04 LTS, amd64 | `handfast_<version>_ubuntu24.04_amd64.deb` | `ubuntu-26.04` |
| Fedora, x86_64 | `handfast-<version>-1.fedora.x86_64.rpm` | `fedora:latest` |
| Arch Linux, x86_64 | `handfast-bin-<pkgver>-1-x86_64.pkg.tar.zst` | `archlinux:latest` |
| NixOS / Nix Flakes (`x86_64-linux`, `aarch64-linux`) | Verified by `nix flake check` and `nix build .#handfast`; published to `handfast.cachix.org` | `ubuntu-latest` + Determinate Nix + Cachix |
| Windows 11, x64 | `handfast-<version>-x64.msi` | `windows-latest` |
| Linux x86_64, portable | `handfast-x86_64-unknown-linux-gnu` | `rust:1.100-bookworm` |
| Windows x64, portable (signed releases) | `handfast-x86_64-pc-windows-msvc.exe`, `handfast-x86_64-pc-windows-msvc-winui.zip` | `windows-latest` |
| All platforms | `THIRD-PARTY-NOTICES.md`, `SHA256SUMS` | `ubuntu-latest` |

On Windows, `xtask build` builds `handfast_daemon.dll` and publishes the unified `.NET 10` NativeAOT WinUI 3 `Handfast.exe` (Windows App SDK 2.x), and `xtask msi` harvests it into a per-user WiX `.msi` with `.pdb` files pruned and high LZX CAB compression.

## Automated release pipeline

1. **Prepare PR (`auto-release.yml`)**: On pushes to `main` (or manual `workflow_dispatch`), inspects Conventional Commits since the last `v*` tag, runs `cargo run -p xtask -- bump-version <next>`, refreshes `Cargo.lock`, updates `CHANGELOG.md` and `docs/releases/<next>.md`, and opens `release/v<next>`.
2. **Cut tag and publish (`auto-release.yml` -> `release.yml`)**: When `main` has a `[workspace.package] version` with no matching `v<version>` tag on `origin`, `auto-release.yml` creates and pushes annotated tag `v<version>` and invokes `release.yml` via `workflow_call` to build every asset, generate `SHA256SUMS`, and publish the GitHub Release using `docs/releases/<version>.md`.

Dependency updates are managed by Mend Renovate (`renovate.json`) across Cargo, WinUI NuGet, Nix Flakes, and digest-pinned GitHub Actions.

## Manual release cut

1. Run `cargo run -p xtask -- bump-version <version>` and `cargo check --workspace` to refresh `Cargo.lock`.
2. Update `CHANGELOG.md` and add `docs/releases/<version>.md`.
3. Run `cargo run -p xtask -- check` (and `dotnet test` / `dotnet run --project ui/winui-tests/Handfast.WinUI.Tests.csproj -c Release -p:Platform=x64` on Windows).
4. Commit and push to `main`. `auto-release.yml` will tag `v<version>` and trigger `release.yml` automatically (or push `git tag -a v<version> -m "Release v<version>" && git push origin v<version>`).

## Windows code signing and Cachix publishing

The Windows job signs the executables, `handfast_daemon.dll`, and `.msi` with `signtool` (`SHA256`, DigiCert timestamp) and runs `signtool verify /pa /all` when both Windows signing secrets are configured. The Nix flake jobs push built store paths to `https://handfast.cachix.org` on `main` pushes and release tags when `CACHIX_AUTH_TOKEN` is configured:

| Secret | Value |
| --- | --- |
| `WINDOWS_CERT_PFX_BASE64` | Single-line Base64 of a trusted code-signing PFX |
| `WINDOWS_CERT_PASSWORD` | PFX password |
| `CACHIX_AUTH_TOKEN` | Read/write auth token for the `handfast` Cachix cache |

Without the Windows secrets, the release still publishes an unsigned `.msi`, but skips Windows portable updater assets because `handfast update` refuses unsigned binaries.

## Local package commands

```sh
cargo run -p xtask -- build                                # release daemon + GUI
cargo run -p xtask -- portable                             # dist/handfast-<target>(.exe)
cargo run -p xtask -- deb --glibc auto --label debian13    # dist/handfast_<version>_debian13_amd64.deb
cargo run -p xtask -- rpm --label fedora --out dist        # dist/handfast-<version>-1.fedora.x86_64.rpm
cargo run -p xtask -- arch --out dist                      # dist/handfast-bin-<pkgver>-1-x86_64.pkg.tar.zst
cargo run -p xtask -- msi                                  # dist/handfast-<version>-x64.msi
cargo run -p xtask -- checksums                            # dist/SHA256SUMS
cargo run -p xtask -- bump-version 0.4.1                   # bump Cargo manifests, WinUI csproj, and app.manifest
nix flake check && nix build .#handfast                    # NixOS flake build and module checks
```

`xtask msi` requires WiX Toolset 3.14 (`heat.exe`, `candle.exe`, `light.exe`) on `WIX_BIN` or `PATH`.
