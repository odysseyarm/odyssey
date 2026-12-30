{
  inputs,
  system,
  src,
}:
let
  pkgs = import inputs.nixpkgs {
    inherit system;
    overlays = [ inputs.rust-overlay.overlays.default ];
    config = {
      allowUnfreePredicate =
        package:
        builtins.elem (pkgs.lib.getName package) [
          "orbbec-sdk"
          "nrf-command-line-tools"
          "segger-jlink"
          "segger-jlink-headless"
          "nrfutil"
          "nrfutil-completion"
          "nrfutil-nrf5sdk-tools"
        ];
      segger-jlink.acceptLicense = true;
      permittedInsecurePackages = [ "segger-jlink-qt4-952" ];
    };
  };
  inherit (pkgs) lib;
  toolchain = pkgs.rust-bin.fromRustupToolchainFile ../rust-toolchain.toml;
  common = import ./common.nix {
    inherit pkgs toolchain src;
    privateSource = inputs.odyssey-cv;
  };
  rustGraph = import ./drowse.nix {
    inherit
      pkgs
      inputs
      system
      common
      toolchain
      ;
  };
  platform = common.rustPlatformFor toolchain;
  orbbecSdk = pkgs.callPackage ./pkgs/orbbec-sdk.nix {
    pin = builtins.fromJSON (builtins.readFile ../crates/odyssey-desktop/orbbec-sdk.json);
  };
  kani = pkgs.callPackage ./pkgs/kani.nix {
    toolchain = pkgs.rust-bin.nightly."2026-08-21".default.override {
      extensions = [
        "llvm-tools"
        "rustc-dev"
        "rust-src"
        "rustfmt"
      ];
    };
  };
  verus = pkgs.callPackage ./pkgs/verus.nix {
    toolchain = pkgs.rust-bin.stable."1.99.1".default;
  };
  releaseProofs = pkgs.stdenv.mkDerivation (
    (common.cargoArgs {
      workspace = "crates/xtask";
      pname = "release-proofs";
    })
    // {
      src = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          ../Cargo.toml
          ../crates/xtask/Cargo.toml
          ../crates/xtask/Cargo.lock
          ../crates/xtask/src/main.rs
          ../crates/odyssey-version/Cargo.toml
          ../crates/odyssey-version/src/lib.rs
          ../crates/odyssey-firmware-manifest/Cargo.toml
          ../crates/odyssey-firmware-manifest/src/lib.rs
          ../crates/odyssey-usb-power/Cargo.toml
          ../crates/odyssey-usb-power/src/lib.rs
          ../firmware/firmware-image/Cargo.toml
          ../firmware/firmware-image/src/lib.rs
          ../firmware/lite1-boot/Cargo.toml
          ../firmware/lite1-boot/src/lib.rs
        ];
      };
      nativeBuildInputs = [
        kani
        verus
        pkgs.jq
        toolchain
        platform.cargoSetupHook
      ];
      buildPhase = ''
        manifest=$(cargo metadata --locked --offline --format-version 1 \
          | jq -er '.packages[] | select(.name == "pure-release") | .manifest_path')
        cp -rL "$(dirname "$manifest")" "$TMPDIR/pure-release"
        chmod -R u+w "$TMPDIR/pure-release"
        (cd "$TMPDIR/pure-release" && sh tools/verify-verus.sh)
        cargo-kani kani --manifest-path "$TMPDIR/pure-release/Cargo.toml" \
          --lib --output-format terse
      '';
      doCheck = false;
      installPhase = "touch $out";
    }
  );
  wireProofs = pkgs.stdenv.mkDerivation (
    (common.cargoArgs {
      pname = "odyssey-wire-proofs";
    })
    // {
      nativeBuildInputs = [
        kani
        toolchain
        platform.cargoSetupHook
      ];
      buildPhase = ''
        cargo-kani kani -p odyssey-protocol --features minicbor --output-format terse
        cargo-kani kani -p odyssey-protocol --no-default-features --harness proofs:: --output-format terse
        cargo-kani kani -p odyssey-version --output-format terse
      '';
      doCheck = false;
      installPhase = "touch $out";
    }
  );
  verusProofs =
    name: crate:
    pkgs.runCommand name { nativeBuildInputs = [ verus ]; } ''
      cp -r ${crate} source
      cd source
      sh tools/verify-verus.sh
      touch "$out"
    '';
  inherit (import ./native.nix { inherit pkgs; })
    nativeInputs
    nativeLibraries
    nativeEnvironment
    ;
  host = import ./host.nix {
    crane = (inputs.crane.mkLib pkgs).overrideToolchain (_: toolchain);
    inherit
      pkgs
      toolchain
      rustGraph
      common
      nativeInputs
      nativeLibraries
      nativeEnvironment
      ;
  };
  # What Bevy links, and what winit, wgpu and the X11 libraries load at run time.
  gameLibraries = with pkgs; [
    alsa-lib
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    libxrandr
    vulkan-loader
    wayland
  ];
  playground =
    if system == "x86_64-linux" then
      import ./playground.nix {
        crane = (inputs.crane.mkLib pkgs).overrideToolchain (_: toolchain);
        libraries = gameLibraries;
        inherit pkgs toolchain common;
      }
    else
      {
        packages = { };
        checks = { };
      };
  sdk = import ./sdk.nix {
    inherit
      pkgs
      common
      toolchain
      ;
  };
  firmware = import ./firmware.nix {
    inherit
      pkgs
      common
      toolchain
      ;
    xtask = host.packages.xtask;
    gitRev = src.dirtyShortRev or src.shortRev or "unknown";
  };
  # Linux and Windows desktop builds share the stub sources of their dependency layers.
  desktopDeps = import ./desktop-deps.nix {
    inherit pkgs common toolchain;
    craneLib = inputs.crane.mkLib pkgs;
  };
  appimage =
    if system == "x86_64-linux" then
      import ./appimage.nix {
        inherit
          pkgs
          toolchain
          common
          nativeInputs
          nativeLibraries
          nativeEnvironment
          ;
        zigBackend = sdk.backendWith;
        firmwarePack = firmware.packages.firmware-local-pack;
        inherit desktopDeps;
      }
    else
      {
        packages = { };
        checks = { };
      };
  desktopNixos =
    if system == "x86_64-linux" then
      import ./desktop-nixos.nix {
        inherit
          pkgs
          toolchain
          common
          nativeInputs
          nativeLibraries
          nativeEnvironment
          ;
        firmwarePack = firmware.packages.firmware-local-pack;
        inherit desktopDeps;
      }
    else
      {
        packages = { };
        checks = { };
      };
  windows =
    if system == "x86_64-linux" then
      import ./desktop-windows.nix {
        inherit pkgs common;
        craneLib = inputs.crane.mkLib pkgs;
        firmwarePack = firmware.packages.firmware-local-pack;
        inherit desktopDeps;
      }
    else
      {
        packages = { };
        checks = { };
      };
  toolsLinux =
    if system == "x86_64-linux" then
      import ./tools-linux.nix {
        inherit
          pkgs
          toolchain
          common
          nativeInputs
          nativeLibraries
          nativeEnvironment
          ;
        zigBackend = sdk.backendWith;
        inherit desktopDeps;
      }
    else
      { packages = { }; };
  shellArgs = {
    packages = [
      toolchain
      pkgs.cargo-release
      pkgs.cargo-nextest
      pkgs.python3
      pkgs.gh
    ]
    ++ nativeInputs
    ++ nativeLibraries
    ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
      (pkgs.dotnetCorePackages.combinePackages [
        pkgs.dotnetCorePackages.sdk_10_0
        pkgs.dotnetCorePackages.runtime_8_0
      ])
    ];
    RUST_SRC_PATH = "${toolchain}/lib/rustlib/src/rust/library";
    shellHook = ''export PATH="${toolchain}/bin:$PATH"'';
  }
  // nativeEnvironment
  // lib.optionalAttrs (system == "x86_64-linux") {
    ODYSSEY_ORBBEC_SDK_DIR = "${orbbecSdk}/lib";
  };
  shell = pkgs.mkShell shellArgs;
in
{
  inherit pkgs;
  packages =
    host.packages
    // sdk.packages
    // firmware.packages
    // appimage.packages
    // desktopNixos.packages
    // windows.packages
    // toolsLinux.packages
    // playground.packages
    // {
      cargo-release = pkgs.cargo-release;
    }
    // lib.optionalAttrs (system == "x86_64-linux") {
      orbbec-sdk = orbbecSdk;
      inherit kani verus;
    };
  checks =
    host.checks
    // sdk.checks
    // firmware.checks
    // appimage.checks
    // desktopNixos.checks
    // windows.checks
    // playground.checks
    // {
      # Runs mypy --strict (mypy.ini) over every tracked .py file, which is also
      # what the python-types workflow runs. The fileset keeps the derivation
      # independent of the rest of the tree.
      python-types =
        let
          root = ../.;
          pythonSource = lib.fileset.toSource {
            inherit root;
            fileset = lib.fileset.unions [
              (lib.fileset.fileFilter (file: file.hasExt "py") root)
              (root + "/mypy.ini")
            ];
          };
        in
        pkgs.runCommand "odyssey-python-types"
          {
            nativeBuildInputs = [
              (pkgs.python3.withPackages (ps: [
                ps.mypy
                ps.pytest
              ]))
            ];
          }
          ''
            cd ${pythonSource}
            mypy --config-file mypy.ini --cache-dir "$TMPDIR/mypy" $(find . -name '*.py')
            touch "$out"
          '';
    }
    // lib.optionalAttrs (system == "x86_64-linux") {
      release-proofs = releaseProofs;
      wire-proofs = wireProofs;
      slot-table-proofs = verusProofs "slot-table-proofs" ../firmware/slot-table;
      tracker-exposure-proofs = verusProofs "tracker-exposure-proofs" ../crates/odyssey-tracker-exposure;
    };
  devShells = {
    default = shell;
    sdk = sdk.devShell;
    firmware = firmware.devShellFor shellArgs;
    tracking = pkgs.mkShell (
      shellArgs
      // {
        packages = shellArgs.packages ++ [
          pkgs.blender
          pkgs.rerun
          (pkgs.python3.withPackages (ps: [ ps.rerun-sdk ]))
        ];
      }
    );
  }
  # `pkgs`, and `lib` from it, fail on x86_64-darwin, where the shells can still be listed.
  // inputs.nixpkgs.lib.optionalAttrs (inputs.nixpkgs.lib.hasSuffix "-linux" system) {
    games = pkgs.mkShell {
      packages = [
        toolchain
        pkgs.pkg-config
        pkgs.protobuf
      ];
      buildInputs = gameLibraries;
      LD_LIBRARY_PATH = lib.makeLibraryPath gameLibraries;
    };
  };
}
