# Claritty, packaged to install next to nixpkgs' alacritty: the binary is `claritty` and nothing
# else in the output shares a path with the alacritty package. Terminfo, man pages and shell
# completions are left to that package for now.
{
  lib,
  rustPlatform,

  cmake,
  pkg-config,
  python3,

  expat,
  fontconfig,
  freetype,
  libGL,
  libxxf86vm,
  libxi,
  libxcursor,
  libx11,
  libxcb,
  libxkbcommon,
  sqlite,
  wayland,
  xdg-utils,

  # Short git revision, shown in the package version.
  gitHash ? null,
}:

let
  cargoToml = lib.importTOML ../alacritty/Cargo.toml;
  # Loaded at runtime with dlopen by winit, glutin and crossfont.
  rpathLibs = [
    expat
    fontconfig
    freetype
    libGL
    libx11
    libxcursor
    libxi
    libxxf86vm
    libxcb
    libxkbcommon
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = "claritty";
  version = cargoToml.package.version + lib.optionalString (gitHash != null) "+${gitHash}";

  src = lib.cleanSource ./..;
  cargoLock = {
    lockFile = ../Cargo.lock;
    # x11-clipboard is patched to a git revision in the workspace Cargo.toml.
    allowBuiltinFetchGit = true;
  };

  nativeBuildInputs = [
    cmake
    pkg-config
    python3
  ];

  # nixpkgs makes libsqlite3-sys link the system library instead of its bundled copy.
  buildInputs = rpathLibs ++ [ sqlite ];

  postPatch = ''
    substituteInPlace alacritty/src/config/ui_config.rs \
      --replace-fail xdg-open ${xdg-utils}/bin/xdg-open
  '';

  cargoBuildFlags = [ "--package" "alacritty" ];

  # Tests run on kirth-build (claritty-remote), not on every rebuild.
  doCheck = false;

  postInstall = ''
    mv $out/bin/alacritty $out/bin/claritty

    install -D extra/linux/Alacritty.desktop $out/share/applications/Claritty.desktop
    substituteInPlace $out/share/applications/Claritty.desktop \
      --replace-fail "TryExec=alacritty" "TryExec=claritty" \
      --replace-fail "Icon=Alacritty" "Icon=Claritty" \
      --replace-fail "Name=Alacritty" "Name=Claritty" \
      --replace-fail "Exec=alacritty" "Exec=claritty" \
      --replace-fail "StartupWMClass=Alacritty" "StartupWMClass=Claritty"
    for size in 32 48 64 128 256 512; do
      install -D extra/logo/claritty/claritty-$size.png \
        $out/share/icons/hicolor/''${size}x$size/apps/Claritty.png
    done

    # patchelf generates an ELF that binutils' strip rejects, so strip first.
    $STRIP -S $out/bin/claritty
    patchelf --add-rpath "${lib.makeLibraryPath rpathLibs}" $out/bin/claritty
  '';

  dontPatchELF = true;

  meta = {
    description = "Fork of Alacritty that understands the commands it runs";
    homepage = "https://github.com/Kirth/claritty";
    license = lib.licenses.asl20;
    mainProgram = "claritty";
    platforms = lib.platforms.linux;
  };
}
