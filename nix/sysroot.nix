{
  pkgs,
  toolchain,
}:
let
  library = "${toolchain}/lib/rustlib/src/rust/library";
  rustFlags = [
    "-Copt-level=z"
    "-Cembed-bitcode=yes"
    "-Cdebuginfo=2"
    "-Zforce-unstable-if-unmarked"
    "-Zunstable-options"
    # Panic locations otherwise embed the toolchain's store path in every firmware image.
    "--remap-path-prefix=${toolchain}=/rustc"
  ];
  forTarget =
    target: targetFlags:
    let
      targetPkgs = import pkgs.path {
        system = pkgs.stdenv.buildPlatform.system;
        crossSystem = {
          config = "arm-none-eabi";
          extensions = {
            staticLibrary = ".a";
            library = ".a";
            executable = "";
          };
          rust.rustcTarget = target;
          rust.rustcTargetSpec = target;
        };
      };
      build = targetPkgs.buildRustCrate.override {
        rustc = toolchain;
        cargo = toolchain;
      };
      flags = rustFlags ++ targetFlags;
      args = {
        version = "0.0.0";
        src = library;
        edition = "2024";
        extraRustcOpts = flags;
        crateType = [ "rlib" ];
        stdlib = true;
        dontStrip = true;
      };
      core = build (
        args
        // {
          crateName = "core";
          libPath = "core/src/lib.rs";
          features = [ "optimize_for_size" ];
        }
      );
      compilerBuiltins = build (
        args
        // {
          crateName = "compiler_builtins";
          version = "0.1.160";
          src = library + "/compiler-builtins";
          libPath = "compiler-builtins/src/lib.rs";
          build = "compiler-builtins/build.rs";
          features = [
            "arch"
            "compiler-builtins"
            "unmangled-names"
            "core"
          ];
          dependencies = [ core ];
        }
      );
      alloc = build (
        args
        // {
          crateName = "alloc";
          libPath = "alloc/src/lib.rs";
          features = [ "optimize_for_size" ];
          dependencies = [
            core
            compilerBuiltins
          ];
        }
      );
      sysroot = pkgs.runCommand "odyssey-sysroot-${target}" { } ''
        mkdir -p "$out/lib/rustlib/${target}/lib"
        for crate in ${core.lib} ${compilerBuiltins.lib} ${alloc.lib}; do
          ln -s "$crate"/lib/*.rlib "$out/lib/rustlib/${target}/lib/"
        done
      '';
    in
    sysroot;
in
{
  inherit forTarget;
}
