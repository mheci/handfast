{
  lib,
  rustPlatform,
  pkg-config,
  makeBinaryWrapper,
  vulkan-loader,
  wayland,
  libxkbcommon,
  xorg,
  libxcb ? xorg.libxcb,
  # Workspace `[profile.release]` enables `lto = "fat"` and `codegen-units = 1`;
  # unit tests run in dedicated CI jobs, while `installCheckPhase` verifies the
  # wrapped binary inside the Nix sandbox. Callers may override `doCheck = true`.
  doCheck ? false,
}:
let
  cargoToml = builtins.fromTOML (builtins.readFile ../Cargo.toml);
  runtimeLibs = [
    vulkan-loader
    wayland
    libxkbcommon
    libxcb
  ];
in
rustPlatform.buildRustPackage {
  pname = "handfast";
  version = cargoToml.workspace.package.version;

  src = lib.cleanSourceWith {
    src = ./..;
    filter =
      path: type:
      let
        rel = lib.removePrefix (toString ./.. + "/") (toString path);
      in
      lib.cleanSourceFilter path type
      && builtins.baseNameOf (toString path) != "flake.lock"
      && !(lib.hasPrefix "ui" rel)
      && !(lib.hasPrefix "docs" rel)
      && !(lib.hasPrefix "fuzz" rel)
      && !(lib.hasPrefix "packaging/windows" rel);
  };

  cargoLock = {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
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
    makeBinaryWrapper
  ];

  buildInputs = runtimeLibs;

  postInstall = ''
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
      ofl
      bsd3
    ];
    mainProgram = "handfast";
    platforms = lib.platforms.linux;
  };
}
