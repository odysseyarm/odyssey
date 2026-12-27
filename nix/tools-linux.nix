{
  pkgs,
  toolchain,
  common,
  nativeInputs,
  nativeLibraries,
  nativeEnvironment,
  zigBackend,
  desktopDeps,
}:
let
  inherit (pkgs) lib;
  tools = import ./tools.nix { inherit pkgs common; };
  triple = "x86_64-unknown-linux-gnu";
  # The same oldest glibc as the AppImage.
  glibc = "2.39";
  backend = zigBackend glibc triple;
  cargoArgs = common.cargoArgs {
    pname = "odyssey-tools-linux";
  };
  args =
    cargoArgs
    // nativeEnvironment
    // {
      nativeBuildInputs =
        cargoArgs.nativeBuildInputs ++ nativeInputs ++ backend.tools ++ [ pkgs.removeReferencesTo ];
      buildInputs = nativeLibraries;
      buildPhase = ''
        runHook preBuild
        ${backend.build} ${tools.packages}
        runHook postBuild
      '';
      preBuild = backend.prelude + ''
        # zig's linker ignores NIX_LDFLAGS/LIBRARY_PATH.
        export RUSTFLAGS="$RUSTFLAGS ${
          lib.concatMapStringsSep " " (library: "-L native=${lib.getLib library}/lib") nativeLibraries
        }"
        export CARGO_PROFILE_RELEASE_STRIP=symbols
      '';
      doCheck = false;
    };
  layer = desktopDeps.withLayer args;
  programs = layer.app {
    inherit (tools) version;
    ODYSSEY_BUILD_VERSION = tools.version;
    installPhase = ''
      mkdir -p $out/bin
      for program in ${toString tools.programs}; do
        cp target/${triple}/release/$program $out/bin/
        remove-references-to -t ${toolchain} -t ${cargoArgs.cargoDeps} $out/bin/$program
      done
    '';
    # The programs keep the loader of an ordinary Linux.
    dontFixup = true;
    allowedReferences = [ ];
  };
in
{
  packages = {
    tools-linux-deps = layer.deps;
    tools-linux = tools.zip {
      platform = "linux-x86_64";
      files = map (program: "${programs}/bin/${program}") tools.programs;
      tools = [ pkgs.binutils ];
      # A Linux with glibc ${glibc} and systemd runs them without anything else installed.
      check = ''
        for program in ${toString tools.programs}; do
          readelf -Wl $program | grep -q 'interpreter: /lib64/ld-linux-x86-64.so.2'
          readelf -Wd $program | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | while read -r library; do
            case $library in
              ld-linux-x86-64.so.2 | libc.so.6 | libm.so.6 | libgcc_s.so.1) ;;
              # Part of systemd. Its device database only fits the library of the same system.
              libudev.so.1) ;;
              *) echo "$program needs $library" >&2; exit 1 ;;
            esac
          done
          newest=$(readelf -WV $program | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
          test "$(printf '%s\n' "$newest" GLIBC_${glibc} | sort -V | tail -1)" = GLIBC_${glibc} \
            || { echo "$program needs $newest" >&2; exit 1; }
        done
      '';
    };
  };
}
