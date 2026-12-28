# Builds a workspace member's test binaries crate by crate and runs them with nextest.
#
# Adapted from Dassie's shared feature resolution, `runTests` and `cargoMetadata`:
# https://github.com/justmoon/dassie/blob/a413f7d8f19c81f5428c8390b872a7a81b441690/nix/rust/default.nix
# Apache-2.0; the license is in ../LICENSES/dassie-Apache-2.0.txt.
# Odyssey adaptations: drowse generates the crate graph; nextest uses the default
# profile; metadata reads the whole source; test selection honours required-features; tests
# that open the app's window run on a virtual display.
{
  pkgs,
  project,
  toolchain,
  source,
  buildRustCrateForPkgsFunc,
  testCrateOverrides,
}:
let
  inherit (pkgs) lib;
  # A copy without the source's store path, so a run reads this file and not the workspace.
  file =
    path:
    builtins.toFile (baseNameOf path) (
      builtins.unsafeDiscardStringContext (builtins.readFile (source + "/${path}"))
    );
  # Content-addressed: an edit that leaves the manifests' meaning alone leaves every run on
  # it as it was.
  cargoMetadata =
    pkgs.runCommand "cargo-metadata"
      {
        nativeBuildInputs = [ toolchain ];
        __contentAddressed = true;
        outputHashMode = "recursive";
        outputHashAlgo = "sha256";
      }
      ''
        cp -r --no-preserve=mode ${source} "$NIX_BUILD_TOP/source"
        cd "$NIX_BUILD_TOP/source"
        CARGO_HOME=$TMPDIR cargo metadata --offline --no-deps --format-version 1 > $out
      '';
  triple = pkgs.stdenv.hostPlatform.rust.rustcTarget;
  native = import ./native.nix { inherit pkgs; };
  # The sandbox has no graphics card and no fonts.
  windowEnvironment = lib.toShellVars {
    LD_LIBRARY_PATH = lib.makeLibraryPath native.runtimeLibraries;
    VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
    FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
  };
in
members:
let
  inherit (project.internal) dependencyDerivations filterEnabledDependencies;
  idOf = name: project.workspaceMembers.${name}.packageId;
  memberIds = map (member: idOf member.name) members;
  crateConfigs = lib.mapAttrs (
    id: config:
    config
    // lib.optionalAttrs (lib.elem id memberIds) {
      devDependencies = lib.filter (dep: dep.packageId != id) (config.devDependencies or [ ]);
    }
  ) project.internal.crates;
  target = project.internal.makeDefaultTarget pkgs.stdenv.hostPlatform // {
    test = false;
  };
  # As in Dassie, resolve every selected member's test features into one graph,
  # matching Cargo's workspace-wide feature unification.
  features = lib.foldl' (
    cache: member:
    project.internal.mergePackageFeatures {
      inherit crateConfigs target;
      packageId = idOf member.name;
      features =
        (member.features or [ "default" ])
        ++ (((builtins.fromTOML (builtins.readFile (source + "/crates/${member.name}/Cargo.toml")))
          .dev-dependencies or { }
        ).${member.name}.features or [ ]
        );
      featuresByPackageId = cache;
      runTests = true;
    }
  ) { } members;
  featuresOf = id: features.${id} or [ ];
  depConfigs =
    id: kind:
    filterEnabledDependencies {
      features = featuresOf id;
      inherit target;
      dependencies = crateConfigs.${id}.${kind} or [ ];
    };
  depsOf =
    id: kind:
    dependencyDerivations {
      features = featuresOf id;
      inherit target;
      buildByPackageId = dep: crates.${dep};
      dependencies = crateConfigs.${id}.${kind} or [ ];
    };
  renamesOf =
    id: kinds:
    lib.mapAttrs
      (
        _:
        map (dep: {
          inherit (dep) rename;
          inherit (crateConfigs.${dep.packageId}) version;
        })
      )
      (
        lib.groupBy (dep: dep.name) (lib.filter (dep: dep ? rename) (lib.concatMap (depConfigs id) kinds))
      );
  argsOf =
    id:
    let
      config = removeAttrs crateConfigs.${id} [
        "resolvedDefaultFeatures"
        "devDependencies"
      ];
    in
    config
    // {
      src =
        config.src or (pkgs.fetchurl {
          name = "${config.crateName}-${config.version}.tar.gz";
          url = "https://static.crates.io/crates/${config.crateName}/${config.crateName}-${config.version}.crate";
          inherit (config) sha256;
        });
      features = featuresOf id;
      dependencies = depsOf id "dependencies";
      buildDependencies = depsOf id "buildDependencies";
      crateRenames = renamesOf id [
        "dependencies"
        "buildDependencies"
      ];
      release = true;
    };
  crates = lib.mapAttrs (id: _: buildRustCrateForPkgsFunc pkgs (argsOf id)) crateConfigs;
  runTests =
    {
      name,
      # Also runs the tests of the `gui` profile, which are ignored without a display.
      windowTests ? false,
      ...
    }:
    let
      packageId = idOf name;
      library = crates.${packageId};
      # The harness alone takes the test overrides; every crate below it is the one the
      # packages link.
      manifest = builtins.fromTOML (builtins.readFile (source + "/crates/${name}/Cargo.toml"));
      binaries = library.override (old: {
        buildTests = true;
        devDependencies = depsOf packageId "devDependencies";
        crateRenames = renamesOf packageId [
          "dependencies"
          "buildDependencies"
          "devDependencies"
        ];
        crateOverrides = testCrateOverrides;
        # buildRustCrate discovers every tests/ file, including targets Cargo would skip.
        preBuild =
          (old.preBuild or "")
          + lib.concatMapStringsSep "\n" (test: ''
            for feature in ${lib.escapeShellArgs (test.required-features or [ ])}; do
              if [[ " $crateFeatures " != *" $feature "* ]]; then
                rm -f -- ${
                  lib.escapeShellArg (
                    test.path or (
                      if builtins.pathExists (source + "/crates/${name}/tests/${test.name}.rs") then
                        "tests/${test.name}.rs"
                      else
                        "tests/${test.name}/main.rs"
                    )
                  )
                };
                break
              fi
            done
          '') (manifest.test or [ ]);
      });
      underscored = lib.replaceStrings [ "-" ] [ "_" ] name;
    in
    pkgs.runCommand "nextest-${name}"
      {
        nativeBuildInputs = [
          pkgs.cargo-nextest
          pkgs.jq
          toolchain
        ]
        ++ lib.optional windowTests pkgs.xvfb-run;
      }
      ''
        cd "$NIX_BUILD_TOP"
        mkdir -p source/crates
        if [ -d ${binaries.src}/crates/${name} ]; then
          cp -r --no-preserve=mode ${binaries.src}/. source
        else
          cp -r --no-preserve=mode ${binaries.src} source/crates/${name}
        fi
        cp ${file "Cargo.toml"} source/Cargo.toml
        package=$(jq -r '.packages[] | select(.name == "${name}") | .id' ${cargoMetadata})
        # The binaries as nextest lists those it built: the library's unit tests, and each
        # file in tests/.
        for binary in ${binaries}/tests/*; do
          [ -e "$binary" ] || continue
          base=$(basename "$binary")
          case "$base" in
            ${underscored}-*) jq -n --arg path "$binary" --arg pkg "$package" \
                '{"${name}": {"binary-id": "${name}", "binary-name": "${underscored}", "package-id": $pkg, "kind": "lib", "binary-path": $path, "build-platform": "target"}}' ;;
            *) jq -n --arg path "$binary" --arg pkg "$package" --arg base "$base" \
                '{("${name}::" + $base): {"binary-id": ("${name}::" + $base), "binary-name": $base, "package-id": $pkg, "kind": "test", "binary-path": $path, "build-platform": "target"}}' ;;
          esac
        done > rust-binaries.json
        # The crate's binaries, which nextest names to its integration tests as
        # CARGO_BIN_EXE_<name> when they run.
        mkdir -p target/release
        for bin in ${library}/bin/*; do
          [ -e "$bin" ] || continue
          install -m755 "$bin" target/release/
          jq -n --arg name "$(basename "$bin")" \
            '{"name": $name, "kind": "bin-exe", "path": ("release/" + $name), "build-platform": "target"}'
        done | jq -s --arg pkg "$package" '{($pkg): .} | with_entries(select(.value != []))' > non-test-binaries.json
        jq -s --arg target "$NIX_BUILD_TOP/target" --arg triple "${triple}" \
          --slurpfile bins non-test-binaries.json '{
          "rust-build-meta": {
            "target-directory": $target, "build-directory": $target,
            "base-output-directories": ["release"], "non-test-binaries": $bins[0],
            "build-script-out-dirs": {}, "build-script-info": {}, "linked-paths": [],
            "platforms": {"host": {"platform": {"triple": $triple, "target-features": "unknown"}, "libdir": {"status": "unavailable", "reason": "not-in-archive"}}, "targets": []},
            "target-platforms": [{"triple": $triple, "target-features": "unknown"}],
            "target-platform": null
          },
          "rust-binaries": (add // {})
        }' rust-binaries.json > binaries.json
        export HOME=$TMPDIR RUST_BACKTRACE=1
        run=(
          cargo-nextest nextest run --config-file ${file ".config/nextest.toml"}
          --no-tests=fail --color never --show-progress none
          --test-threads "$NIX_BUILD_CORES"
          --binaries-metadata binaries.json --cargo-metadata ${cargoMetadata}
          --workspace-remap "$NIX_BUILD_TOP/source"
        )
        "''${run[@]}"
        ${lib.optionalString windowTests ''
          export ODYSSEY_GUI_ARTIFACTS="$NIX_BUILD_TOP/gui"
          set -a
          ${windowEnvironment}
          set +a
          if ! xvfb-run --auto-servernum --server-args="-screen 0 1920x1080x24 -noreset" \
            "''${run[@]}" --profile gui --run-ignored only; then
            tail -n 50 "$ODYSSEY_GUI_ARTIFACTS"/*/*.log >&2 || true
            exit 1
          fi
        ''}
        mkdir -p $out
      '';
in
map (member: if member.tests or true then runTests member else crates.${idOf member.name}) members
