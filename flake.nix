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
              python3
              scdoc
              # Shells the integration scripts are tested against.
              bash
              zsh
              fish
            ] ++ windowing ++ fonts;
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
