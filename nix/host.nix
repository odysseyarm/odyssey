{
  pkgs,
  common,
  crane,
  toolchain,
  rustGraph,
  nativeInputs,
  nativeLibraries,
  nativeEnvironment,
}:
let
  notices = ../THIRD_PARTY_NOTICES.txt;
  hostGraph = rustGraph {
    name = "odyssey-host-graph";
    select = ''
      project: map (name:
        project.workspaceMembers.''${name}.build.override {
          features = [ "default" ]
            ++ (if name == "odyssey-hub-server" then [ "tracking-regression" ] else [])
            ++ (if builtins.elem name [ "odyssey-desktop" "odyssey-vision-tool" ] then [ "sim" ] else []);
        }
      ) (builtins.attrNames project.workspaceMembers)
    '';
  };
  host = pkgs.symlinkJoin {
    name = "odyssey-host";
    paths = [ hostGraph ];
    nativeBuildInputs = [ pkgs.makeWrapper ];
    postBuild = ''
      for program in odyssey-desktop odyssey-vision-tool; do
        wrapProgram "$out/bin/$program" \
          --prefix LD_LIBRARY_PATH : "${nativeEnvironment.LD_LIBRARY_PATH}"
      done
      install -Dm644 ${notices} "$out/share/licenses/odyssey/THIRD_PARTY_NOTICES.txt"
    '';
    meta.mainProgram = "odyssey-desktop";
  };
  tracking = rustGraph {
    name = "odyssey-tracking-regression";
    select = ''
      project: [
        (project.workspaceMembers.odyssey-hub-server.build.override {
          features = [ "default" "tracking-regression" ];
        })
      ]
    '';
  };
  trackingTests = rustGraph {
    name = "odyssey-tracking-tests";
    select = ''
      project: nextest [
        { name = "odyssey-sim"; }
        {
          name = "odyssey-hub-server";
          features = [ "default" "tracking-regression" ];
        }
      ]
    '';
  };
  # An app and trackers that share a newer protocol version, with dongles and marker boards that
  # have today's. The simulator's tests show that everything still works.
  nextTrackerProtocolTests = rustGraph {
    name = "odyssey-next-tracker-protocol-tests";
    select = ''
      project: nextest [
        {
          name = "odyssey-protocol";
          features = [ "default" "next-tracker-protocol" ];
        }
        { name = "odyssey-usb"; }
        { name = "odyssey-sim"; }
        {
          name = "odyssey-hub-server";
          features = [ "default" "sim" ];
        }
      ]
    '';
  };
  hostTests = rustGraph {
    name = "odyssey-host-tests";
    # Members without tests are named, so a member whose tests stop being found fails.
    select = ''
      project: nextest (map (name: {
        inherit name;
        tests = !(builtins.elem name [ "cargo-bin" "odyssey-hub" ]);
        windowTests = name == "odyssey-desktop";
        features = [ "default" ]
          ++ (if name == "odyssey-hub-server" then [ "tracking-regression" ] else [])
          ++ (if name == "odyssey-phone-capture" then [ "drop-box" ] else [])
          ++ (if name == "odyssey-desktop" then [ "ui-automation" ] else [])
          ++ (if builtins.elem name [ "odyssey-desktop" "odyssey-vision-tool" ] then [ "sim" ] else []);
      }) (builtins.attrNames project.workspaceMembers))
    '';
  };
  xtaskBinary = rustGraph {
    name = "odyssey-xtask";
    workspace = "crates/xtask";
    select = "project: [ project.workspaceMembers.xtask.build ]";
  };
  xtask = pkgs.writeShellApplication {
    name = "xtask";
    runtimeInputs = [ pkgs.coreutils ];
    text = ''
      if [ -z "''${ODYSSEY_REPO:-}" ]; then
        root="$PWD"
        while [ "$root" != / ] && [ ! -f "$root/rust-toolchain.toml" ]; do
          root="$(dirname "$root")"
        done
        if [ ! -f "$root/crates/xtask/Cargo.toml" ]; then
          echo "Run xtask inside an Odyssey checkout or set ODYSSEY_REPO" >&2
          exit 1
        fi
        export ODYSSEY_REPO="$root"
      fi
      exec ${xtaskBinary}/bin/xtask "$@"
    '';
  };
  platform = common.rustPlatformFor toolchain;
  aliases = (builtins.fromTOML (builtins.readFile ../.cargo/config.toml)).alias;
  # Everything between `clippy` and `--`, which `cargo check` accepts too.
  lintFlags = "--locked --offline ${
    pkgs.lib.concatStringsSep " " (
      pkgs.lib.sublist 1 (
        pkgs.lib.lists.findFirstIndex (arg: arg == "--") null aliases.lint - 1
      ) aliases.lint
    )
  }";
  clippy =
    alias:
    "cargo clippy --release --locked --offline ${pkgs.lib.concatStringsSep " " (pkgs.lib.tail alias)}";
  lintArgs =
    let
      args = common.cargoArgs { pname = "odyssey-host-lint"; };
    in
    args
    // nativeEnvironment
    // {
      cargoVendorDir = null;
      nativeBuildInputs = args.nativeBuildInputs ++ nativeInputs ++ [ platform.cargoSetupHook ];
      buildInputs = nativeLibraries;
      # Cargo fingerprints can contain absolute paths from build scripts.
      postUnpack = args.postUnpack + ''
        mv "$sourceRoot" odyssey-source
        sourceRoot=odyssey-source
      '';
      # The Cargo setup hook copies vendor files with fresh mtimes; Crane restores timestamps at epoch + 1.
      preBuild = ''
        find ../cargo-vendor-dir -exec touch -h -m -d @1 {} +
      '';
    };
  # odyssey-cv imports odyssey-common through the workspace path patch.
  commonSource = builtins.path {
    path = ../crates/odyssey-common/src;
    name = "odyssey-common-source";
  };
  copyCommonSource = ''
    rm -rf "$out/crates/odyssey-common/src"
    cp -r ${commonSource} "$out/crates/odyssey-common/src"
    chmod -R u+w "$out/crates/odyssey-common/src"
  '';
  host-lint-deps = crane.buildDepsOnly (
    (removeAttrs lintArgs [ "src" ])
    // {
      dummySrc = crane.mkDummySrc {
        src = common.workspaceSource common.hostCrates;
        extraDummyScript = copyCommonSource;
      };
      doCheck = false;
      buildPhaseCargoCommand = "cargo check --release ${lintFlags}";
    }
  );
  # The xtask and protocol checks compile in one derivation each, so any source change
  # rebuilt every dependency. These cache the dependencies Crane-style, as for host-lint.
  craneArgs =
    { workspace, pname }:
    let
      args = common.cargoArgs { inherit workspace pname; };
    in
    args
    // {
      cargoVendorDir = null;
      nativeBuildInputs = args.nativeBuildInputs ++ [
        platform.cargoSetupHook
        pkgs.cargo-nextest
      ];
      cargoExtraArgs = "--locked --offline";
      preBuild = ''
        export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
        find "$NIX_BUILD_TOP/cargo-vendor-dir" -exec touch -h -m -d @1 {} +
      '';
    };
  depsOnly =
    crates: args: extraDummyScript: command:
    crane.buildDepsOnly (
      (removeAttrs args [ "src" ])
      // {
        dummySrc = crane.mkDummySrc {
          inherit extraDummyScript;
          src = common.workspaceSource crates;
        };
        doCheck = false;
        buildPhaseCargoCommand = command;
      }
    );
  # mkDummySrc keeps only the top-level Cargo.lock. A single-file path keeps the
  # dependency build independent of source edits.
  xtaskLock = builtins.path {
    path = ../crates/xtask/Cargo.lock;
    name = "xtask-Cargo.lock";
  };
  xtaskArgs = craneArgs {
    workspace = "crates/xtask";
    pname = "odyssey-xtask-check";
  };
  xtask-deps =
    depsOnly [ "crates/xtask" ] xtaskArgs ''cp ${xtaskLock} "$out/crates/xtask/Cargo.lock"''
      ''
        cargo check --release --locked --offline --all-targets
        cargo test --release --locked --offline --no-run
      '';
  protocolArgs = craneArgs {
    workspace = ".";
    pname = "odyssey-postcard-compatibility";
  };
  protocolFeatures = "-p odyssey-protocol -p odyssey-protocol-macros --features odyssey-protocol/schema,odyssey-protocol/minicbor";
  protocolNoStd = "-p odyssey-protocol --no-default-features --features schema,serde-no-std,device,minicbor";
  protocol-deps = depsOnly common.hostCrates protocolArgs copyCommonSource ''
    cargo test --release --locked --offline ${protocolFeatures} --lib --tests --no-run
    cargo test --release --locked --offline ${protocolNoStd} --lib --tests --no-run
    cargo check --release --locked --offline ${protocolFeatures} --all-targets
  '';
in
{
  inherit hostGraph;
  packages = {
    default = host;
    inherit host tracking xtask;
    inherit host-lint-deps xtask-deps protocol-deps;
  };
  checks = {
    host-tests = hostTests;
    tracking-tests = trackingTests;
    # The page that calibrates a screen with a phone. TypeScript checks its scripts against the
    # types that the Rust side sends.
    phone-page =
      pkgs.runCommand "odyssey-phone-page"
        {
          src = pkgs.lib.fileset.toSource {
            root = ../crates/odyssey-phone-capture;
            fileset = pkgs.lib.fileset.unions [
              ../crates/odyssey-phone-capture/src/web
              ../crates/odyssey-phone-capture/tests/web
            ];
          };
          nativeBuildInputs = [
            pkgs.nodejs
            pkgs.typescript
          ];
        }
        ''
          tsc -p "$src/src/web/tsconfig.json"
          tsc -p "$src/src/web/tsconfig.sw.json"
          node --test "$src/tests/web/*.test.mjs"
          touch $out
        '';
    next-tracker-protocol-tests = nextTrackerProtocolTests;
    host-lint = crane.mkCargoDerivation (
      lintArgs
      // {
        cargoArtifacts = host-lint-deps;
        doInstallCargoArtifacts = false;
        buildPhaseCargoCommand = ''
          ${clippy aliases.lint}
          ${clippy aliases.lint-no-defaults}
        '';
        installPhaseCommand = "touch $out";
      }
    );
    postcard-compatibility = crane.mkCargoDerivation (
      protocolArgs
      // {
        cargoArtifacts = protocol-deps;
        doInstallCargoArtifacts = false;
        buildPhaseCargoCommand = ''
          cargo nextest run --release --test-threads "$NIX_BUILD_CORES" --locked --offline \
            ${protocolFeatures} --lib --tests
          cargo nextest run --release --test-threads "$NIX_BUILD_CORES" --locked --offline \
            ${protocolNoStd} --lib --tests
          cargo clippy --release --locked --offline ${protocolFeatures} --all-targets -- -D warnings
        '';
        installPhaseCommand = "touch $out";
      }
    );
    xtask-tests = crane.mkCargoDerivation (
      xtaskArgs
      // {
        pname = "odyssey-xtask-tests";
        cargoArtifacts = xtask-deps;
        doInstallCargoArtifacts = false;
        buildPhaseCargoCommand = ''cargo nextest run --release --locked --offline --test-threads "$NIX_BUILD_CORES"'';
        installPhaseCommand = "touch $out";
      }
    );
    xtask-lint = crane.mkCargoDerivation (
      xtaskArgs
      // {
        pname = "odyssey-xtask-lint";
        cargoArtifacts = xtask-deps;
        doInstallCargoArtifacts = false;
        buildPhaseCargoCommand = "cargo clippy --release --locked --offline --all-targets -- -D warnings";
        installPhaseCommand = "touch $out";
      }
    );
  };
}
