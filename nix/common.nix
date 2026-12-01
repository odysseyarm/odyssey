{
  pkgs,
  toolchain,
  src,
  privateSource,
}:
let
  inherit (pkgs) lib;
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
          "dist-bootloader"
          "dist-netcore"
          "target-bank-a"
          "target-bank-b"
        ]
      );
  };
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
    source
    vendor
    cargoArgs
    rustPlatformFor
    importCargoLock
    fetchgit
    sourceHash
    gitHashes
    ;
}
