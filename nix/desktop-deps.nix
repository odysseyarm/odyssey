{
  pkgs,
  common,
  craneLib,
  toolchain,
}:
let
  platform = common.rustPlatformFor toolchain;

  # Cargo aliases do not change what Cargo compiles, so editing them must not rebuild the layer.
  cargoConfig = (pkgs.formats.toml { }).generate "config.toml" (
    removeAttrs (builtins.fromTOML (builtins.readFile ../.cargo/config.toml)) [ "alias" ]
  );

  # The rewritten config replaces the original, which would otherwise still key the source.
  sourceWithoutConfig =
    crates:
    pkgs.lib.cleanSourceWith {
      src = common.workspaceSource crates;
      filter = path: _: path != "${common.source.origSrc}/.cargo/config.toml";
    };

  # mkDummySrc keeps only the top-level Cargo.lock. A single-file path keeps the
  # dependency build independent of source edits.
  xtaskLock = builtins.path {
    path = ../crates/xtask/Cargo.lock;
    name = "xtask-Cargo.lock";
  };
  xtaskDummySrc = craneLib.mkDummySrc {
    src = sourceWithoutConfig [ "crates/xtask" ];
    extraDummyScript = ''
      mkdir -p "$out/crates/xtask" "$out/.cargo"
      cp --no-preserve=mode ${xtaskLock} "$out/crates/xtask/Cargo.lock"
      cp --no-preserve=mode ${cargoConfig} "$out/.cargo/config.toml"
    '';
  };

  # odyssey-cv builds against the real odyssey-common through the workspace path patch. Its
  # real manifest, and the root one it inherits lints and package fields from, keep the
  # crate's fingerprint equal to the app build's, so neither crate rebuilds there.
  dummySrc = craneLib.mkDummySrc {
    src = sourceWithoutConfig common.hostCrates;
    extraDummyScript = ''
      rm -rf "$out/crates/odyssey-common"
      cp -r ${../crates/odyssey-common} "$out/crates/odyssey-common"
      chmod -R u+w "$out/crates/odyssey-common"
      rm -f "$out/Cargo.toml"
      cp --no-preserve=mode ${../Cargo.toml} "$out/Cargo.toml"
      mkdir -p "$out/.cargo"
      cp --no-preserve=mode ${cargoConfig} "$out/.cargo/config.toml"
    '';
  };
in
{
  inherit dummySrc xtaskDummySrc;

  # `args` are the buildRustPackage arguments both builds share. Per-commit values (version,
  # install and fixup steps) belong to the app build, so a new commit reuses the layer.
  withLayer =
    args:
    let
      shared = args // {
        # Build scripts record absolute paths, so the layer and the app must build in the same directory.
        postUnpack = args.postUnpack + ''
          mv "$sourceRoot" odyssey-source
          sourceRoot=odyssey-source
        '';
        # The Cargo setup hook copies vendor files with fresh mtimes; Crane restores timestamps at epoch + 1.
        preBuild = ''
          find "$NIX_BUILD_TOP/cargo-vendor-dir" -exec touch -h -m -d @1 {} +
        ''
        + (args.preBuild or "");
      };
      deps = platform.buildRustPackage (
        shared
        // {
          pname = "${args.pname}-deps";
          src = dummySrc;
          nativeBuildInputs = shared.nativeBuildInputs ++ [
            craneLib.installCargoArtifactsHook
            pkgs.zstd
          ];
          installPhase = ''prepareAndInstallCargoArtifactsDir "$out"'';
          dontFixup = true;
          doCheck = false;
        }
      );
    in
    {
      inherit deps;
      app =
        extra:
        platform.buildRustPackage (
          shared
          // {
            cargoArtifacts = deps;
            nativeBuildInputs = shared.nativeBuildInputs ++ [
              craneLib.inheritCargoArtifactsHook
              pkgs.rsync
              pkgs.zstd
            ];
          }
          // extra
        );
    };
}
