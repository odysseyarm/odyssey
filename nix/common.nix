{
  pkgs,
  toolchain,
  src,
  privateSource,
}:
let
  inherit (pkgs) lib;
  validVersion =
    version:
    builtins.match "(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)(-nightly\\.[0-9]{8}\\.t[0-9]{6}\\.g[0-9a-f]{12}|-dev(\\+g[0-9a-f]{12}(\\.dirty)?)?)?" version
    != null;
  explicitVersion = builtins.getEnv "ODYSSEY_BUILD_VERSION";
  # Clean committed sources get a commit-time nightly stamp, so the same commit always
  # yields the same version and later master commits sort higher.
  commitVersionFor =
    template: packageVersion:
    let
      dirtyRevision = if src ? dirtyRev && src.dirtyRev != null then src.dirtyRev else "";
      sourceRevision = if (src.rev or null) != null then src.rev else dirtyRevision;
      revision = lib.toLower (lib.removeSuffix "-dirty" sourceRevision);
      hasRevision = builtins.match "[0-9a-f]{12,}" revision != null;
      short = if template then "decafbadcafe" else builtins.substring 0 12 revision;
      dirty = dirtyRevision != "";
      date = if template then "20000101000000" else src.lastModifiedDate or "";
      parts = lib.splitString "." packageVersion;
      nextPatch = toString (lib.toInt (builtins.elemAt parts 2) + 1);
      core = "${builtins.elemAt parts 0}.${builtins.elemAt parts 1}.${nextPatch}";
    in
    if hasRevision && !dirty && builtins.stringLength (src.lastModifiedDate or "") == 14 then
      "${core}-nightly.${builtins.substring 0 8 date}.t${builtins.substring 8 6 date}.g${short}"
    else
      "${core}-dev${lib.optionalString hasRevision "+g${short}"}${
        lib.optionalString (hasRevision && dirty) ".dirty"
      }";
  buildVersionFor =
    packageVersion:
    if explicitVersion != "" then
      if validVersion explicitVersion then
        explicitVersion
      else
        throw "invalid ODYSSEY_BUILD_VERSION: ${explicitVersion}"
    else
      commitVersionFor false packageVersion;
  # A Stable Desktop build ships each board's package version. Any other build stamps
  # firmware from the commit, never with Desktop's own version.
  firmwareVersion =
    template: packageVersion:
    if builtins.match "[0-9]+\\.[0-9]+\\.[0-9]+" explicitVersion != null then
      packageVersion
    else
      commitVersionFor template packageVersion;
  firmwareVersionFor = firmwareVersion false;
  firmwareTemplateFor = firmwareVersion true;

  source = lib.cleanSourceWith {
    src = src;
    filter =
      path: type:
      let
        name = baseNameOf path;
        relative = lib.removePrefix "${src}/" path;
        top = builtins.head (lib.splitString "/" relative);
        rustInput =
          path == toString src
          || builtins.elem relative [
            ".config"
            ".config/nextest.toml"
          ]
          || builtins.elem top [
            "crates"
            "firmware"
            "sdk"
            "tools"
            ".cargo"
            "Cargo.toml"
            "Cargo.lock"
            "rust-toolchain.toml"
            "rustfmt.toml"
            "clippy.toml"
            "LICENSE"
            "THIRD_PARTY_NOTICES.txt"
          ];
      in
      rustInput
      && !(builtins.elem name [
        ".git"
        ".jj"
        "target"
        "graphify-out"
        "result"
      ])
      && !(
        type == "directory"
        && builtins.elem name [
          "build"
          "dist"
          "target-bank-a"
          "target-bank-b"
        ]
      );
  };
  # The folders of `crates` and of every crate they use by path, directly or through
  # `workspace = true`.
  crateClosure =
    crates:
    let
      root = ../.;
      relative = path: lib.removePrefix "${toString root}/" (toString path);
      manifestOf = directory: builtins.fromTOML (builtins.readFile (root + "/${directory}/Cargo.toml"));
      shared = (manifestOf ".").workspace.dependencies;
      pathDependencies =
        crate:
        let
          manifest = manifestOf crate;
          tables = [ manifest ] ++ builtins.attrValues (manifest.target or { });
          dependencies = lib.concatMap (
            table:
            lib.concatMap (kind: lib.attrsToList (table.${kind} or { })) [
              "dependencies"
              "dev-dependencies"
              "build-dependencies"
            ]
          ) tables;
          resolve =
            { name, value }:
            if value.workspace or false then
              lib.optional (shared.${name} ? path) (relative (root + "/${shared.${name}.path}"))
            else
              lib.optional (value ? path) (relative (root + "/${crate}/${value.path}"));
        in
        lib.concatMap resolve dependencies;
    in
    map (item: item.key) (
      builtins.genericClosure {
        startSet = map (key: { inherit key; }) crates;
        operator = item: map (key: { inherit key; }) (pathDependencies item.key);
      }
    );
  # What Cargo reads to resolve `crates`: them, the crates they use by path, and the files at
  # the root. The SDKs and most firmware are other workspaces, so a dependency layer built from
  # this does not rebuild when only their manifests change.
  workspaceSource =
    crates:
    let
      directories = [ ".cargo" ] ++ crateClosure crates;
      within = directory: path: path == directory || lib.hasPrefix "${directory}/" path;
    in
    lib.cleanSourceWith {
      src = source;
      filter =
        path: type:
        let
          name = lib.removePrefix "${src}/" path;
        in
        (type != "directory" && !lib.hasInfix "/" name)
        || lib.any (directory: within directory name || within name directory) directories;
    };
  # The members of the root workspace, which leaves out xtask.
  hostCrates = map (name: "crates/${name}") (
    lib.remove "xtask" (
      builtins.attrNames (lib.filterAttrs (_: type: type == "directory") (builtins.readDir ../crates))
    )
  );
  gitHashes = builtins.fromJSON (builtins.readFile ./firmware-git-hashes.json);
  isPrivate = url: lib.hasInfix "github.com/odysseyarm/odyssey-cv" url;
  fetchgit =
    args:
    if isPrivate args.url then
      assert lib.assertMsg (
        args.rev == privateSource.rev
      ) "odyssey-cv flake input must match its Cargo.lock revision";
      pkgs.runCommand "odyssey-cv-source" { } ''
        cp -R ${privateSource} "$out"
        chmod -R u+w "$out"
        substituteInPlace "$out/third_party/eskf/Cargo.toml" \
          --replace-fail 'readme = "README.md"' 'readme = false'
      ''
    else
      pkgs.fetchgit args;
  # Keyed by source: two git sources may ship the same crate name and version.
  sourceHash =
    source:
    if isPrivate source then
      privateSource.narHash
    else
      gitHashes.${source} or (throw "Missing git source hash for ${source}");
  rustPlatformFor =
    toolchain:
    pkgs.makeRustPlatform {
      cargo = toolchain;
      rustc = toolchain;
    };
  importCargoLock = lib.makeOverridable (import ./vendor.nix) {
    inherit
      pkgs
      toolchain
      fetchgit
      sourceHash
      ;
  };
  vendor =
    workspace: overrides:
    let
      lockFile = source + "/${workspace}/Cargo.lock";
    in
    importCargoLock ({ inherit lockFile; } // overrides);
  cargoArgs =
    {
      workspace ? ".",
      pname,
      ...
    }@args:
    (builtins.removeAttrs args [ "workspace" ])
    // {
      inherit pname;
      version = "0.0.0";
      src = source;
      cargoDeps = vendor workspace { };
      postUnpack = ''
        export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
        ${lib.optionalString (workspace != ".") ''sourceRoot="$sourceRoot/${workspace}"''}
      '';
      strictDeps = true;
      nativeBuildInputs = [
        pkgs.pkg-config
        pkgs.protobuf
      ];
      PROTOC = "${pkgs.protobuf}/bin/protoc";
    }
    // lib.optionalAttrs (workspace == ".") {
      CARGO_PROFILE_RELEASE_STRIP = "symbols";
    };
in
{
  inherit
    buildVersionFor
    firmwareVersionFor
    firmwareTemplateFor
    source
    crateClosure
    workspaceSource
    hostCrates
    vendor
    cargoArgs
    rustPlatformFor
    importCargoLock
    fetchgit
    sourceHash
    gitHashes
    ;
  desktopNotices = pkgs.writeText "THIRD_PARTY_NOTICES.txt" (
    builtins.readFile ../THIRD_PARTY_NOTICES.txt
    + "\n\nInter 4.1 — https://github.com/rsms/inter/releases/tag/v4.1\n\n"
    + builtins.readFile ../crates/odyssey-desktop/fonts/LICENSE.txt
  );
}
