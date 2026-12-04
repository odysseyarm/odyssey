{
  pkgs,
  inputs,
  system,
  common,
  toolchain,
}:
let
  inherit (pkgs) lib;
  drowse = inputs.drowse.lib.${system};
  privateSource = inputs.odyssey-cv;
  hashesFor =
    lockFile:
    builtins.listToAttrs (
      map
        (package: {
          name = "${builtins.head (lib.splitString "#" package.source)}#${package.name}@${package.version}";
          value = common.sourceHash package.source;
        })
        (
          lib.filter (package: lib.hasPrefix "git+" (package.source or ""))
            (builtins.fromTOML (builtins.readFile lockFile)).package
        )
    );
in
{
  name,
  workspace ? ".",
  select,
  source ? common.source,
}:
let
  lockFile = source + "/${workspace}/Cargo.lock";
  usesPrivate =
    lib.any (package: package.name == "odyssey-cv")
      (builtins.fromTOML (builtins.readFile lockFile)).package;
  hashes = pkgs.writeText "crate-hashes.json" (builtins.toJSON (hashesFor lockFile));
  vendor = common.vendor workspace { };
  gitPackages = pkgs.writeText "git-packages.json" (
    builtins.toJSON (
      map
        (package: {
          inherit (package) name version;
          path = "sources/${builtins.hashString "sha256" package.source}/${package.name}-${package.version}";
        })
        (
          lib.filter (package: lib.hasPrefix "git+" (package.source or ""))
            (builtins.fromTOML (builtins.readFile lockFile)).package
        )
    )
  );
  generated = pkgs.stdenv.mkDerivation {
    name = "${name}-crate-graph";
    src = source;
    cargoDeps = vendor;
    nativeBuildInputs = [
      toolchain
      pkgs.crate2nix
      pkgs.python3
      (common.rustPlatformFor toolchain).cargoSetupHook
    ];
    postUnpack = ''
      repoRoot="$PWD/$sourceRoot"
      ${lib.optionalString (workspace != ".") ''sourceRoot="$sourceRoot/${workspace}"''}
    '';
    buildPhase = ''
      runHook preBuild
      export HOME="$TMPDIR/home"
      mkdir -p "$HOME"
      cp ${hashes} "$TMPDIR/crate-hashes.json"
      chmod u+w "$TMPDIR/crate-hashes.json"
      crate2nix generate -h "$TMPDIR/crate-hashes.json"
      python3 - ${gitPackages} ${vendor} > crate-sources.json <<'PY'
      import json
      import pathlib
      import sys
      sources = {}
      for package in json.loads(pathlib.Path(sys.argv[1]).read_text()):
          source = str((pathlib.Path(sys.argv[2]) / package["path"]).resolve(strict=True))
          versions = sources.setdefault(package["name"], {})
          if package["version"] in versions and versions[package["version"]] != source:
              raise ValueError("Ambiguous git crate source: " + package["name"])
          versions[package["version"]] = source
      print(json.dumps(sources))
      PY
      runHook postBuild
    '';
    installPhase = ''
      mkdir -p "$out"
      cp -r "$repoRoot/." "$out/"
    '';
    dontFixup = true;
  };
in
drowse.instantiate {
  inherit name;
  NIX_CONFIG = ''
    allow-import-from-derivation = false
    extra-experimental-features = ca-derivations
  '';
  dontUnpack = true;
  expr = ''
    let
      basePkgs = import ${inputs.nixpkgs} { system = "${system}"; };
      common = import ${./.}/common.nix {
        pkgs = basePkgs;
        toolchain = builtins.storePath "${toolchain}";
        src = builtins.storePath "${source}";
        privateSource = ${
          if usesPrivate then
            ''
              {
                outPath = builtins.storePath "${privateSource}";
                rev = "${privateSource.rev}";
                narHash = "${privateSource.narHash}";
              }
            ''
          else
            "{}"
        };
      };
      pkgs = basePkgs // { fetchgit = common.fetchgit; };
      gitSources = builtins.fromJSON (builtins.unsafeDiscardStringContext (builtins.readFile ${generated}/${workspace}/crate-sources.json));
      # Keyed by name only; registry crates sharing a git crate's name keep their own source.
      gitOverrides = builtins.mapAttrs (_: versions: attrs:
        if builtins.hasAttr attrs.version versions then {
          src = builtins.storePath versions.''${attrs.version};
          workspace_member = null;
        } else { }) gitSources;
      crateOverrides = tests: (import ${./.}/host-overrides.nix {
        inherit pkgs tests;
        source = builtins.storePath "${source}";
      }) // gitOverrides;
      buildRustCrateForPkgs = pkgs: pkgs.buildRustCrate.override {
        rustc = builtins.storePath "${toolchain}";
        cargo = builtins.storePath "${toolchain}";
      };
      project = import ${generated}/${workspace}/Cargo.nix {
        inherit pkgs buildRustCrateForPkgs;
        defaultCrateOverrides = crateOverrides false;
      };
      nextest = import ${./.}/nextest.nix {
        inherit pkgs project;
        toolchain = builtins.storePath "${toolchain}";
        source = builtins.storePath "${source}";
        buildRustCrateForPkgsFunc = pkgs: (buildRustCrateForPkgs pkgs).override {
          defaultCrateOverrides = crateOverrides false;
        };
        testCrateOverrides = crateOverrides true;
      };
      selected = (${select}) project;
    in pkgs.symlinkJoin {
      name = "${name}";
      paths = selected;
    }
  '';
}
