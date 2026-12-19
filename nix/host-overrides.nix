{
  pkgs,
  source,
  # A test harness is a binary, so `dead_code_pub_in_binary` would flag a library's whole
  # public API there; `dead_code` stays denied.
  tests ? false,
}:
let
  inherit (pkgs) lib;
  native = import ./native.nix { inherit pkgs; };
  root = builtins.fromTOML (builtins.readFile (source + "/Cargo.toml"));
  directories = builtins.readDir (source + "/crates");
  localOverrides = builtins.listToAttrs (
    map
      (
        dir:
        let
          manifest = builtins.fromTOML (builtins.readFile (source + "/crates/${dir}/Cargo.toml"));
          lints = if manifest.lints.workspace or false then root.workspace.lints else manifest.lints or { };
        in
        {
          name = manifest.package.name;
          value = _: {
            lints =
              builtins.removeAttrs lints [
                "cargo"
                "workspace"
              ]
              // lib.optionalAttrs (tests && lints ? rust) {
                rust = builtins.removeAttrs lints.rust [ "dead_code_pub_in_binary" ];
              };
            capLints = "forbid";
            extraRustcOpts = [ "-Dwarnings" ];
            codegenUnits = 16;
            # buildRustCrate omits it; uniffi derives read it.
            CARGO_CRATE_NAME = builtins.replaceStrings [ "-" ] [ "_" ] (
              manifest.lib.name or manifest.package.name
            );
          };
        }
      )
      (
        lib.filter (
          dir: directories.${dir} == "directory" && builtins.pathExists (source + "/crates/${dir}/Cargo.toml")
        ) (builtins.attrNames directories)
      )
  );
in
pkgs.defaultCrateOverrides
// localOverrides
// {
  opencv =
    _:
    native.nativeEnvironment
    // {
      nativeBuildInputs = native.nativeInputs;
      buildInputs = native.nativeLibraries;
    };
  clang-sys = _: { LIBCLANG_PATH = native.nativeEnvironment.LIBCLANG_PATH; };
  yeslogic-fontconfig-sys = _: {
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = [ pkgs.fontconfig ];
  };
  # Cargo always sets this for build scripts; buildRustCrate does not, and these unwrap it.
  av-scenechange = _: { CARGO_ENCODED_RUSTFLAGS = ""; };
  rav1e = _: { CARGO_ENCODED_RUSTFLAGS = ""; };
  # const-random-macro draws build-time randomness for ahash. Unseeded, every rebuild has a
  # different crate hash, and cached dependents then fail to find their dependencies.
  const-random-macro = _: { CONST_RANDOM_SEED = "odyssey"; };
  # TODO: remove once khronos_api releases the fix from https://github.com/rust-windowing/gl-rs/pull/517.
  khronos_api = _: {
    postPatch = ''
      substituteInPlace build.rs \
        --replace-fail 'for entry in root.read_dir().unwrap() {' \
          'let mut entries = root.read_dir().unwrap().collect::<Vec<_>>();
           entries.sort_by_key(|entry| entry.as_ref().unwrap().file_name());
           for entry in entries {'
    '';
  };
  # buildRustCrate keys DEP_* metadata by crate name, not `links`, and points it into
  # the build sandbox; publish the icons from the store under the `links` name.
  gpui-kit-assets = _: {
    postInstall = ''
      cp -r assets/icons "$lib/icons"
      echo "export DEP_GPUI_KIT_DEFAULT_ICONS_ICONS_DIR=$lib/icons" >> "$lib/env"
    '';
  };
  odyssey-hub-server-interface =
    attrs:
    localOverrides.odyssey-hub-server-interface attrs
    // {
      nativeBuildInputs = [ pkgs.protobuf ];
      PROTOC = "${pkgs.protobuf}/bin/protoc";
    };
  # Embeds artwork from crates/odyssey-autocalib, so it needs the workspace tree.
  odyssey-desktop =
    attrs:
    localOverrides.odyssey-desktop attrs
    // {
      src = source;
      workspace_member = "crates/odyssey-desktop";
      buildInputs = native.nativeLibraries;
    };
  odyssey-vision-tool =
    attrs:
    localOverrides.odyssey-vision-tool attrs
    // {
      buildInputs = native.nativeLibraries;
    };
  odyssey-hub-server =
    attrs:
    localOverrides.odyssey-hub-server attrs
    // {
      src = source;
      workspace_member = "crates/odyssey-hub-server";
    };
}
