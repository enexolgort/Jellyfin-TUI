{
  description = "A terminal client for Jellyfin";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      # x86_64-darwin is left out: nixpkgs-unstable (26.11) dropped it and fails to evaluate.
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      cargoToml = lib.importTOML ./Cargo.toml;

      package =
        {
          lib,
          rustPlatform,
          makeWrapper,
          pkg-config,
          aws-lc,
          cacert,
          mpv,
        }:
        rustPlatform.buildRustPackage {
          pname = "jellyfin-tui";
          inherit (cargoToml.package) version;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
              ./tests
              # read by tests that keep the keybinding docs in sync with the code
              ./README.md
              ./docs/KEYBINDINGS.md
            ];
          };

          cargoLock.lockFile = ./Cargo.lock;

          # reqwest's rustls backend pulls in aws-lc-rs; nixpkgs' cargo hook sets
          # AWS_LC_SYS_USE_SYSTEM=1, so link the packaged aws-lc instead of vendoring it.
          nativeBuildInputs = [
            makeWrapper
            pkg-config
          ];
          buildInputs = [ aws-lc ];

          # reqwest's rustls client fails to build without a CA store, even though
          # the tests only talk to a mock server on 127.0.0.1.
          nativeCheckInputs = [ cacert ];

          # Tests marked #[ignore] need a real mpv and stay skipped (cargo default).
          preCheck = ''
            export HOME=$TMPDIR
          '';

          postInstall = ''
            wrapProgram $out/bin/jellyfin-tui \
              --prefix PATH : ${lib.makeBinPath [ mpv ]}
          '';

          meta = {
            description = "Terminal client for Jellyfin with mpv playback";
            license = lib.licenses.mit;
            mainProgram = "jellyfin-tui";
            platforms = lib.platforms.linux ++ lib.platforms.darwin;
          };
        };
    in
    {
      overlays.default = final: _prev: {
        jellyfin-tui = final.callPackage package { };
      };

      packages = forAllSystems (pkgs: rec {
        jellyfin-tui = pkgs.callPackage package { };
        default = jellyfin-tui;
      });

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          meta.description = "Run jellyfin-tui";
        };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
            mpv
          ];
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
