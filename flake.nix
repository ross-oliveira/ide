{
  description = "Keyboard-only terminal workspace: your editor, git UI, dev servers and shells as tabs in one terminal";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
    in
    {
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "ide";
          version = cargoToml.package.version;
          src = self;
          cargoLock.lockFile = ./Cargo.lock;
          # The PTY integration tests spawn shells and use stty/pgrep, which
          # the build sandbox does not reliably provide; run them with
          # `cargo test` instead.
          cargoTestFlags = [ "--lib" ];
          meta = {
            description = cargoToml.package.description;
            homepage = cargoToml.package.repository;
            license = with pkgs.lib.licenses; [ mit asl20 ];
            mainProgram = "ide";
            platforms = pkgs.lib.platforms.unix;
          };
        };
      });

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/ide";
        };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc clippy rustfmt rust-analyzer ];
        };
      });
    };
}
