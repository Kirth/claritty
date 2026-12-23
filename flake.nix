{
  description = "Claritty — a fork of Alacritty that understands the commands it runs";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      # Loaded at runtime by winit/glutin, so they go on LD_LIBRARY_PATH too.
      windowingLibs = pkgs: with pkgs; [
        libxkbcommon
        wayland
        libGL
        libx11
        libxcursor
        libxrandr
        libxi
        libxcb
      ];
      # Linked at build time by crossfont.
      fontLibs = pkgs: with pkgs; [ fontconfig freetype expat ];
      # Headless screenshot harness (scripts/claritty-shots): display servers,
      # input injection, screen capture, image tools and the pinned font.
      shotTools = pkgs: with pkgs; [
        xvfb
        xdotool
        xwininfo
        sway
        grim
        wtype
        jq
        imagemagick
        dejavu_fonts
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (pkgs:
        let
          windowing = windowingLibs pkgs;
          fonts = fontLibs pkgs;
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              git
              pkg-config
              cmake
              # pywayland: the screenshot harness's virtual pointer (vpointer.py).
              (python3.withPackages (ps: [ ps.pywayland ]))
              scdoc
              # Shells the integration scripts are tested against.
              bash
              zsh
              fish
              # Programs whose output link helpers read, for the scenarios.
              ripgrep
              fd
              tree
            ] ++ windowing ++ fonts ++ shotTools pkgs;
            # Font directory the screenshot harness pins its fontconfig to.
            CLARITTY_SHOTS_FONT_DIR = "${pkgs.dejavu_fonts}/share/fonts";
            # Protocol XML the harness generates its pywayland bindings from.
            CLARITTY_SHOTS_WAYLAND_XML = "${pkgs.wayland-scanner}/share/wayland/wayland.xml";
            CLARITTY_SHOTS_VPOINTER_XML =
              "${pkgs.wlr-protocols}/share/wlr-protocols/unstable/wlr-virtual-pointer-unstable-v1.xml";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (windowing ++ fonts);
          };
        });

      packages = forAllSystems (pkgs: rec {
        claritty = pkgs.callPackage ./nix/package.nix {
          gitHash = self.shortRev or self.dirtyShortRev or null;
        };
        default = claritty;
      });
    };
}
