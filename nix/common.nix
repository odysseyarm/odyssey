{
  pkgs,
  craneLib,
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
  # Keep real odyssey-common source in dummy layers whose lockfile selects
  # odyssey-cv. Narrow source prevents unrelated application edits invalidating them.
  odysseyCommonSource = builtins.path {
    path = ../crates/odyssey-common;
    name = "odyssey-common-source";
  };
  odysseyCommonManifest = craneLib.writeTOML "odyssey-common-Cargo.toml" (
    craneLib.cleanCargoToml {
      cargoToml = ../crates/odyssey-common/Cargo.toml;
      cleanCargoTomlFilter = path: builtins.elem "lints" path || craneLib.filters.cargoTomlDefault path;
    }
  );
  workspaceLints = craneLib.writeTOML "workspace-lints.toml" {
    workspace.lints = (builtins.fromTOML (builtins.readFile ../Cargo.toml)).workspace.lints;
  };
  odysseyCommonDummyScript = ''
    rm -rf "$out/crates/odyssey-common/src"
    cp -R ${odysseyCommonSource}/src "$out/crates/odyssey-common/"
    # Match the final crate's build-script identity and rustc lint flags.
    cp --remove-destination ${odysseyCommonManifest} "$out/crates/odyssey-common/Cargo.toml"
    chmod u+w "$out/Cargo.toml"
    cat ${workspaceLints} >> "$out/Cargo.toml"
  '';
  # odyssey-cv (a private git dependency carrying the eskf crate) is vendored from
  # the flake input like any other dependency, so dependency layers compile it
  # once. Layers built from it go only to the private cache; the cache push
  # (.github/actions/push-cache/paths.sh) withholds them from the public one.
  #
  # `overrideVendorGitCheckout` hook: takes the odyssey-cv checkout from the flake
  # input, after checking that the input is the revision Cargo.lock pins.
  privateCheckout =
    packages: drv:
    if
      lib.any (package: lib.hasInfix "github.com/odysseyarm/odyssey-cv.git" package.source) packages
    then
      assert lib.assertMsg (
        !(privateSource ? rev)
        || lib.all (package: lib.hasSuffix "#${privateSource.rev}" package.source) packages
      ) "odyssey-cv flake input must match its Cargo.lock revision";
      drv.overrideAttrs (old: {
        src = privateSource;
        postPatch = (old.postPatch or "") + ''
          # Upstream eskf names a README that does not exist, and Cargo packaging validates it.
          substituteInPlace third_party/eskf/Cargo.toml \
            --replace-fail 'readme = "README.md"' 'readme = false'
        '';
      })
    else
      drv;
  vendor =
    workspace: overrides:
    craneLib.vendorCargoDeps (
      {
        cargoLock = source + "/${workspace}/Cargo.lock";
        overrideVendorGitCheckout = privateCheckout;
      }
      // overrides
    );
  mkArgs =
    {
      workspace ? ".",
      pname,
      cargoExtraArgs ? "--locked --offline",
      vendorOverrides ? { },
      ...
    }@args:
    (builtins.removeAttrs args [
      "workspace"
      "vendorOverrides"
    ])
    // {
      inherit pname cargoExtraArgs;
      version = "0.0.0";
      src = source;
      cargoLock = builtins.toFile "Cargo.lock" (builtins.readFile (source + "/${workspace}/Cargo.lock"));
      cargoVendorDir = vendor workspace vendorOverrides;
      postUnpack = lib.optionalString (workspace != ".") ''
        sourceRoot="$sourceRoot/${workspace}"
      '';
      strictDeps = true;
      nativeBuildInputs = [
        pkgs.pkg-config
        pkgs.protobuf
      ];
      PROTOC = "${pkgs.protobuf}/bin/protoc";
    }
    //
      lib.optionalAttrs
        (lib.any (package: package.name == "odyssey-cv")
          (builtins.fromTOML (builtins.readFile (source + "/${workspace}/Cargo.lock"))).package
        )
        {
          extraDummyScript = odysseyCommonDummyScript;
        }
    // lib.optionalAttrs (workspace == ".") {
      # Final builds need no artifact archive; dependency layers force it on.
      doInstallCargoArtifacts = false;
      # Release binaries carry no symbol table. Profiles are part of every
      # fingerprint, so this applies to the dependency layer too.
      CARGO_PROFILE_RELEASE_STRIP = "symbols";
    };
in
{
  inherit
    source
    vendor
    mkArgs
    privateCheckout
    ;
}
