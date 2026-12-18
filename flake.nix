{
  description = "TouchGrassBar: Codex and Claude limits in the Linux status area";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        touchgrassbar = pkgs.callPackage ./nix/package.nix {
          version = "0.0.0-${self.shortRev or self.dirtyShortRev or "dirty"}";
        };
        default = touchgrassbar;
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.touchgrassbar ];
          packages = with pkgs; [
            clippy
            rustfmt
          ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.libayatana-appindicator ];
        };
      });
    };
}
