{
  pkgs,
  toolchain,
  common,
  nativeInputs,
  nativeLibraries,
  nativeEnvironment,
  firmwarePack,
  desktopDeps,
}:
let
  inherit (pkgs) lib;

  manifest = builtins.fromTOML (
    builtins.readFile (common.source + "/crates/odyssey-desktop/Cargo.toml")
  );
  version = common.buildVersionFor manifest.package.version;
  packager = manifest.package.metadata.packager;
  mainBinary =
    (lib.findFirst (
      b: b.main or false
    ) (throw "odyssey-desktop packager metadata has no main binary") packager.binaries).path;
  iconPath =
    lib.findFirst (lib.hasSuffix ".png") (throw "odyssey-desktop packager metadata has no png icon")
      packager.icons;
  icon = common.source + "/crates/odyssey-desktop/${iconPath}";
  notices = common.desktopNotices;
  runtimeLibraries = nativeLibraries ++ [
    pkgs.freetype
    pkgs.stdenv.cc.cc.lib
    pkgs.zlib
    pkgs.wayland
    pkgs.vulkan-loader
    pkgs.libglvnd
    pkgs.libx11
    pkgs.libxcursor
    pkgs.libxi
    pkgs.libxrandr
  ];
  runtimeLibraryPath = lib.makeLibraryPath runtimeLibraries + ":/run/opengl-driver/lib";
  # Games are built for other Linux systems, so they need libraries in the usual places.
  gameRunner = pkgs.buildFHSEnv (
    pkgs.appimageTools.defaultFhsEnvArgs
    // {
      name = "odyssey-game-runner";
      runScript = pkgs.writeShellScript "run-game" ''exec "$@"'';
      # A game keeps running when Desktop closes.
      dieWithParent = false;
    }
  );
  cargoArgs = common.cargoArgs {
    pname = "odyssey-desktop-nixos";
  };
  args =
    cargoArgs
    // nativeEnvironment
    // {
      nativeBuildInputs = nativeInputs ++ cargoArgs.nativeBuildInputs;
      # strictDeps: pkg-config only sees OpenSSL (via openssl-sys) if it is a build input.
      buildInputs = nativeLibraries;
      cargoBuildFlags = [
        "--package"
        "odyssey-desktop"
      ];
      doCheck = false;
    };
  layer = desktopDeps.withLayer args;
  desktop = layer.app {
    inherit version;
    # nixpkgs' Cargo hook turns off the strip that ./common.nix asks for. The public cache serves
    # this program, and its symbol table would name code from the private odyssey-cv.
    stripAllList = [ "bin" ];
    ODYSSEY_BUILD_VERSION = version;
    meta.mainProgram = mainBinary;
    postInstall = ''
      wrapProgram "$out/bin/${mainBinary}" \
        --prefix LD_LIBRARY_PATH : "${runtimeLibraryPath}" \
        --set ODYSSEY_GAME_RUNNER ${lib.getExe gameRunner}
      install -Dm644 ${icon} "$out/share/icons/hicolor/256x256/apps/${mainBinary}.png"
      install -Dm644 ${notices} "$out/share/licenses/odyssey/THIRD_PARTY_NOTICES.txt"
      install -Dm644 ${../crates/odyssey-usb/70-odyssey.rules} "$out/lib/udev/rules.d/70-odyssey.rules"
      mkdir -p "$out/share/odyssey"
      cp -r --no-preserve=mode ${firmwarePack} "$out/share/odyssey/firmware"
      mkdir -p "$out/share/applications"
      cat > "$out/share/applications/${mainBinary}.desktop" <<EOF
      [Desktop Entry]
      Type=Application
      Name=${packager.productName}
      Comment=${packager.description}
      Exec=$out/bin/${mainBinary}
      Icon=${mainBinary}
      Terminal=false
      Categories=Utility;
      EOF
    '';
  };
in
{
  packages.desktop-nixos = desktop;
  packages.desktop-nixos-deps = layer.deps;
  checks.desktop-nixos-glibc =
    pkgs.runCommand "odyssey-desktop-nixos-check"
      {
        nativeBuildInputs = [
          pkgs.binutils
          pkgs.patchelf
        ];
      }
      ''
        test -s ${desktop}/share/licenses/odyssey/THIRD_PARTY_NOTICES.txt
        test -s ${desktop}/share/odyssey/firmware/releases.json
        test -s ${desktop}/lib/udev/rules.d/70-odyssey.rules
        exe=${desktop}/bin/.${mainBinary}-wrapped
        test "$(patchelf --print-interpreter "$exe")" = "${pkgs.glibc}/lib/ld-linux-x86-64.so.2"
        if readelf -SW "$exe" | grep -q ' \.symtab '; then
          echo "$exe has a symbol table, which names private code" >&2
          exit 1
        fi
        touch $out
      '';
}
