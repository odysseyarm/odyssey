{
  pkgs,
  common,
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
  hostTests = rustGraph {
    name = "odyssey-host-tests";
    # Members without tests are named, so a member whose tests stop being found fails.
    select = ''
      project: nextest (map (name: {
        inherit name;
        tests = !(builtins.elem name [ "cargo-bin" "odyssey-hub" ]);
        features = [ "default" ]
          ++ (if name == "odyssey-hub-server" then [ "tracking-regression" ] else [])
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
  check =
    {
      name,
      workspace ? ".",
      command,
      native ? true,
    }:
    let
      args = common.cargoArgs {
        inherit workspace;
        pname = name;
      };
    in
    pkgs.stdenv.mkDerivation (
      args
      // pkgs.lib.optionalAttrs native nativeEnvironment
      // {
        nativeBuildInputs =
          args.nativeBuildInputs
          ++ [
            toolchain
            platform.cargoSetupHook
            pkgs.cargo-nextest
          ]
          ++ pkgs.lib.optionals native nativeInputs;
        buildInputs = pkgs.lib.optionals native nativeLibraries;
        dontConfigure = true;
        buildPhase = ''
          runHook preBuild
          export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
          ${command}
          runHook postBuild
        '';
        installPhase = "touch $out";
        dontFixup = true;
      }
    );
  features = "--features odyssey-hub-server/tracking-regression,odyssey-desktop/sim,odyssey-vision-tool/sim";
in
{
  inherit hostGraph;
  packages = {
    default = host;
    inherit host tracking xtask;
  };
  checks = {
    host-tests = hostTests;
    tracking-tests = trackingTests;
    host-lint = check {
      name = "odyssey-host-lint";
      command = "cargo clippy --release --locked --offline --workspace ${features} --all-targets -- -D warnings";
    };
    postcard-compatibility = check {
      name = "odyssey-postcard-compatibility";
      native = false;
      command = ''
        cargo nextest run --release --test-threads "$NIX_BUILD_CORES" --locked --offline \
          -p odyssey-protocol -p odyssey-protocol-macros --features odyssey-protocol/schema,odyssey-protocol/minicbor --lib --tests
        cargo nextest run --release --test-threads "$NIX_BUILD_CORES" --locked --offline \
          -p odyssey-protocol --no-default-features --features schema,serde-no-std,device,minicbor --lib --tests
        cargo clippy --release --locked --offline -p odyssey-protocol -p odyssey-protocol-macros \
          --features odyssey-protocol/schema,odyssey-protocol/minicbor --all-targets -- -D warnings
      '';
    };
    xtask-tests = check {
      name = "odyssey-xtask-tests";
      workspace = "crates/xtask";
      native = false;
      command = ''cargo nextest run --release --locked --offline --test-threads "$NIX_BUILD_CORES"'';
    };
    xtask-lint = check {
      name = "odyssey-xtask-lint";
      workspace = "crates/xtask";
      native = false;
      command = "cargo clippy --release --locked --offline --all-targets -- -D warnings";
    };
  };
}
