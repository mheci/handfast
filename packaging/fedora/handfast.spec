%global debug_package %{nil}
%global _build_id_links none
%global _binary_payload w9.xzdio

Name:           handfast
Version:        %{pkg_version}
Release:        %{?pkg_release}%{!?pkg_release:1%{?dist}}
Summary:        Clean-room, Rust-native KDE Connect implementation
License:        MIT AND CDLA-Permissive-2.0 AND OFL-1.1 AND BSD-3-Clause
URL:            https://github.com/mheci/handfast

Provides:       handfastd = %{version}-%{release}
Obsoletes:      handfastd < 0.3.0
Conflicts:      handfastd

# Runtime libraries loaded via dlopen() by Rune on Wayland, X11, and Vulkan.
Requires:       vulkan-loader
Requires:       libwayland-client
Requires:       libxcb
Requires:       libxkbcommon
Requires:       libxkbcommon-x11

Recommends:     wl-clipboard
Recommends:     xclip
Recommends:     xsel
Recommends:     libnotify
Recommends:     playerctl
Recommends:     wireplumber
Recommends:     xdotool
Recommends:     xdg-utils

%description
Handfast is a clean-room, Rust-native KDE Connect implementation for Linux
desktops, designed for wire interoperability with the official KDE Connect
Android, iOS, and kdeconnect-kde clients. Ships a single binary providing the
background daemon, CLI, systemd user unit, and 8-workspace desktop studio.

%prep
cp -f "%{repo_root}/README.md" .
cp -f "%{repo_root}/LICENSE-MIT" .
cp -f "%{repo_root}/THIRD-PARTY-NOTICES.md" .

%build
# Pre-compiled with `cargo run -p xtask -- build` (`--release --locked --features gui`).

%install
install -Dm0755 "%{repo_root}/target/release/handfast" "%{buildroot}%{_bindir}/handfast"
install -Dm0644 "%{repo_root}/packaging/linux/handfast.service" "%{buildroot}%{_prefix}/lib/systemd/user/handfast.service"
install -Dm0644 "%{repo_root}/packaging/linux/handfast.desktop" "%{buildroot}%{_datadir}/applications/handfast.desktop"
install -Dm0644 "%{repo_root}/packaging/linux/handfast.svg" "%{buildroot}%{_datadir}/icons/hicolor/scalable/apps/handfast.svg"

%files
%license LICENSE-MIT THIRD-PARTY-NOTICES.md
%doc README.md
%{_bindir}/handfast
%{_prefix}/lib/systemd/user/handfast.service
%{_datadir}/applications/handfast.desktop
%{_datadir}/icons/hicolor/scalable/apps/handfast.svg
