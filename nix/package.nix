{
  lib,
  rustPlatform,
  pkg-config,
  makeWrapper,
  aws-lc,
  libGL,
  wayland,
  libxkbcommon,
  xorg,
  libX11 ? xorg.libX11,
  libXcursor ? xorg.libXcursor,
  libXi ? xorg.libXi,
  libXrandr ? xorg.libXrandr,
  # Workspace `[profile.release]` enables `lto = "fat"` and `codegen-units = 1`;
  # unit tests run in dedicated CI jobs, while `installCheckPhase` verifies the
  # wrapped binary inside the Nix sandbox. Callers may override `doCheck = true`.
  doCheck ? false,
}:
let
  cargoToml = builtins.fromTOML (builtins.readFile ../Cargo.toml);
  runtimeLibs = [
    libGL
    wayland
    libxkbcommon
    libX11
    libXcursor
    libXi
    libXrandr
  ];
in
rustPlatform.buildRustPackage {
  pname = "handfast";
  version = cargoToml.workspace.package.version;

  src = lib.cleanSourceWith {
    src = ./..;
    filter =
      path: type: lib.cleanSourceFilter path type && builtins.baseNameOf (toString path) != "flake.lock";
  };

  cargoLock = {
    lockFile = ../Cargo.lock;
  };

  cargoBuildFlags = [
    "-p"
    "handfast-daemon"
    "--bin"
    "handfast"
  ];
  buildFeatures = [ "gui" ];

  inherit doCheck;
  cargoTestFlags = [
    "-p"
    "handfast-daemon"
    "--lib"
  ];

  preCheck = ''
    export HOME="$(mktemp -d)"
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    "$out/bin/handfast" --version
    runHook postInstallCheck
  '';

  nativeBuildInputs = [
    pkg-config
    makeWrapper
  ];

  buildInputs = runtimeLibs ++ [ aws-lc ];

  postInstall = ''
    # Only distribute the `handfast` executable; drop internal cdylib artifacts on Linux.
    rm -f "$out"/lib/libhandfast_daemon.*
    rmdir --ignore-fail-on-non-empty "$out/lib" 2>/dev/null || true

    install -Dm644 packaging/linux/handfast.service "$out/lib/systemd/user/handfast.service"
    substituteInPlace "$out/lib/systemd/user/handfast.service" \
      --replace-fail "/usr/bin/handfast" "$out/bin/handfast"

    install -Dm644 packaging/linux/handfast.desktop "$out/share/applications/handfast.desktop"
    substituteInPlace "$out/share/applications/handfast.desktop" \
      --replace-fail "Exec=handfast gui" "Exec=$out/bin/handfast gui" \
      --replace-fail "TryExec=handfast" "TryExec=$out/bin/handfast"

    install -Dm644 packaging/linux/handfast.svg "$out/share/icons/hicolor/scalable/apps/handfast.svg"
    install -Dm644 README.md "$out/share/doc/handfast/README.md"
    install -Dm644 LICENSE-MIT "$out/share/licenses/handfast/LICENSE-MIT"
    install -Dm644 THIRD-PARTY-NOTICES.md "$out/share/licenses/handfast/THIRD-PARTY-NOTICES.md"

    wrapProgram "$out/bin/handfast" \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}"
  '';

  passthru = {
    inherit runtimeLibs;
  };

  meta = {
    description = "Clean-room, Rust-native KDE Connect implementation for Linux and Windows desktops";
    homepage = "https://github.com/mheci/handfast";
    license = with lib.licenses; [
      mit
      boost
      ofl
    ];
    mainProgram = "handfast";
    platforms = lib.platforms.linux;
  };
}
