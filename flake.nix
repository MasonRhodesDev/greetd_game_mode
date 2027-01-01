{
  description = "Console-style greetd game mode with gamepad entry and passkey approval";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      game-mode =
        {
          lib,
          rustPlatform,
          pkg-config,
          bash,
          openssl,
          udev,
        }:
        rustPlatform.buildRustPackage {
          pname = "game-mode";
          inherit (cargoToml.package) version;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
              ./verifier
              ./dist
              ./greetd
              ./README.md
              ./LICENSE
            ];
          };

          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "--workspace" ];
          cargoTestFlags = [ "--workspace" ];

          nativeBuildInputs = [ pkg-config ];
          buildInputs = [
            bash
            openssl
            udev
          ];

          postInstall = ''
            install -Dm755 greetd/scripts/game-mode-wrapper.sh $out/bin/game-mode-wrapper
            install -Dm755 greetd/scripts/game-mode-discord greetd/scripts/game-mode-overlay \
              greetd/scripts/steamos-session-select -t $out/bin

            install -Dm644 dist/*.service -t $out/lib/systemd/system
            install -Dm644 dist/greetd-skip-initial.conf \
              $out/lib/systemd/system/greetd.service.d/10-game-mode-skip-initial.conf
            for unit in game-mode game-mode-wol access-gate-verifier; do
              substituteInPlace $out/lib/systemd/system/$unit.service \
                --replace-fail /usr/bin/$unit $out/bin/$unit
            done
            substituteInPlace $out/lib/systemd/system/greetd.service.d/10-game-mode-skip-initial.conf \
              --replace-fail /usr/bin/game-mode-dispatch $out/bin/game-mode-dispatch

            install -Dm644 dist/game-mode.sysusers $out/lib/sysusers.d/game-mode.conf
            install -Dm644 dist/game-mode.tmpfiles $out/lib/tmpfiles.d/game-mode.conf
            install -Dm644 dist/70-game-mode-joystick.rules -t $out/lib/udev/rules.d

            install -Dm644 greetd/config.toml greetd/bg.png -t $out/share/game-mode/greetd
            install -Dm644 dist/sudoers-greeter-greetd $out/share/game-mode/sudoers/greeter-greetd
            install -Dm644 dist/binds.example -t $out/share/game-mode
            install -Dm644 LICENSE -t $out/share/licenses/game-mode
            install -Dm644 README.md -t $out/share/doc/game-mode
          '';

          meta = {
            description = "Console-style greetd game mode with gamepad entry and passkey approval";
            homepage = "https://github.com/MasonRhodesDev/greetd_game_mode";
            license = lib.licenses.mit;
            mainProgram = "game-mode";
            platforms = lib.platforms.linux;
          };
        };
    in
    {
      overlays.default = final: _prev: {
        game-mode = final.callPackage game-mode { };
      };

      packages = forAllSystems (pkgs: {
        game-mode = pkgs.callPackage game-mode { };
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.game-mode;
      });

      checks = forAllSystems (pkgs: {
        game-mode = self.packages.${pkgs.stdenv.hostPlatform.system}.game-mode;
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.game-mode ];
          packages = [
            pkgs.cargo-deny
            pkgs.clippy
            pkgs.rustfmt
            pkgs.rust-analyzer
          ];
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
