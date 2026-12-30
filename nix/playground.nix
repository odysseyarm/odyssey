# The Playground's tests and lint. It is a Cargo workspace of its own, and most of its build is
# Bevy, so the dependencies have a layer that only rebuilds when a manifest or the lock file changes.
{
  pkgs,
  common,
  crane,
  toolchain,
  libraries,
}:
let
  inherit (pkgs) lib;
  directory = "games/playground";
  root = ../.;
  crates = common.crateClosure [ directory ];
  manifests = lib.fileset.unions (
    [
      (root + "/Cargo.toml")
      (root + "/${directory}/Cargo.lock")
    ]
    ++ map (crate: root + "/${crate}/Cargo.toml") crates
  );
  sources = lib.fileset.unions (
    [
      manifests
      (root + "/crates/odyssey-desktop/fonts")
    ]
    ++ map (crate: root + "/${crate}") crates
  );
  sourceOf = fileset: lib.fileset.toSource { inherit root fileset; };
  args =
    common.cargoArgs {
      workspace = directory;
      pname = "odyssey-playground";
    }
    // {
      src = sourceOf sources;
      cargoDeps = common.importCargoLock { lockFile = root + "/${directory}/Cargo.lock"; };
      cargoVendorDir = null;
      nativeBuildInputs = [
        pkgs.pkg-config
        pkgs.protobuf
        (common.rustPlatformFor toolchain).cargoSetupHook
      ];
      buildInputs = libraries;
      # The tests load these at run time.
      LD_LIBRARY_PATH = lib.makeLibraryPath libraries;
      CARGO_PROFILE_DEV_DEBUG = "0";
      # Cargo's fingerprints hold the path of the source.
      postUnpack = ''
        mv "$sourceRoot" odyssey-source
        sourceRoot=odyssey-source/${directory}
        export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
      '';
      # The setup hook copies the crates with new timestamps, and Cargo compares them.
      preBuild = ''
        find "$NIX_BUILD_TOP/cargo-vendor-dir" -exec touch -h -m -d @1 {} +
      '';
      doCheck = false;
    };
  playground-deps = crane.buildDepsOnly (
    removeAttrs args [ "src" ]
    // {
      dummySrc = crane.mkDummySrc {
        src = sourceOf manifests;
        extraDummyScript = ''
          cp ${root + "/${directory}/Cargo.lock"} "$out/${directory}/Cargo.lock"
        '';
      };
      buildPhaseCargoCommand = ''
        cargo clippy --locked --offline --all-targets
        cargo test --locked --offline --no-run
      '';
    }
  );
  check =
    pname: command:
    crane.mkCargoDerivation (
      args
      // {
        inherit pname;
        cargoArtifacts = playground-deps;
        doInstallCargoArtifacts = false;
        buildPhaseCargoCommand = command;
        installPhaseCommand = "touch $out";
      }
    );
in
{
  packages = { inherit playground-deps; };
  checks = {
    playground-lint = check "odyssey-playground-lint" "cargo clippy --locked --offline --all-targets -- -D warnings";
    playground-tests = check "odyssey-playground-tests" "cargo test --locked --offline";
  };
}
