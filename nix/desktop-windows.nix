# Windows desktop release artifacts, cross-compiled from Linux in the Nix sandbox.
#
# The Windows runner downloads `desktop-windows` and runs:
#
#   tools/xtask.exe desktop bundle <online|full> --prebuilt <that directory>
#
# `desktop-windows` layout (crates/xtask/src/desktop/prebuilt.rs reads exactly this):
#
{
  pkgs,
  common,
  craneLib,
  firmwarePack,
  ...
}:
let
  inherit (pkgs) lib;
  xwin = import ./xwin.nix { inherit pkgs; };
  inherit (xwin) target;

  pin = (builtins.fromTOML (builtins.readFile ../rust-toolchain.toml)).toolchain;
  toolchain = pkgs.rust-bin.fromRustupToolchain {
    inherit (pin) channel profile;
    components = [ ];
    targets = [ target ];
  };
  rustPlatform = common.rustPlatformFor toolchain;
  crane = craneLib.overrideToolchain (_: toolchain);

  # A sandbox HOME and the cargo-xwin cache around the pinned sysroot.
  sandbox = ''
    export HOME="$TMPDIR/home"
    export XDG_CACHE_HOME="$TMPDIR/xdg-cache"
    export CARGO_NET_OFFLINE=true
    mkdir -p "$HOME" "$XDG_CACHE_HOME"
  ''
  + xwin.setup;

  cargoXwin = "cargo xwin build --release --locked --offline --target ${target}";

  # Wine and fxc stay build-time tools; only generated DXBC enters outputs.

  # ---- Microsoft fxc.exe -------------------------------------------------------
  # `Windows SDK for Windows Store Apps Tools` of Windows SDK 10.0.26100 (the SDK
  # in ./xwin.nix's manifest). The cab is what that MSI's File table points at, and the
  # two members are the x64 fxc.exe and the x64 d3dcompiler_47.dll it loads.
  fxcCab = pkgs.fetchurl {
    url = "https://download.visualstudio.microsoft.com/download/pr/6452c1f1-dc1e-413c-8b19-991b61870a8b/944d105a33e16da614cbf2a17da22954/69661e20556b3ca9456b946c2c881ddd.cab";
    hash = "sha256-vvWwOPziiPodsjS9YcPkUKvswC9aOGJIYlBzqDAQ9h4=";
  };
  fxc = pkgs.runCommand "microsoft-fxc-10.0.26100" { nativeBuildInputs = [ pkgs.cabextract ]; } ''
    cabextract -q -d members \
      -F fil6dfaf6bbf56939fbab75b569ffa0fd41 \
      -F fil0d3f984977487cd87127d614f654195b ${fxcCab}
    mkdir -p $out/lib
    cp members/fil6dfaf6bbf56939fbab75b569ffa0fd41 $out/lib/fxc.exe
    cp members/fil0d3f984977487cd87127d614f654195b $out/lib/d3dcompiler_47.dll
    cd $out/lib
    sha256sum --check <<'EOF'
    31fa10504b1551337de4d06ec2194143885a76a8b5a81177999e2faa34729183  fxc.exe
    2b23efdc8b45adc4b79c1c0b940a906336628cd35ed80defd489d70d22ff6d74  d3dcompiler_47.dll
    EOF
  '';

  wine = pkgs.wine64;
  # Console fxc needs no display: the graphics drivers stay off, and Wine's
  # built-in d3dcompiler (vkd3d) must never stand in for Microsoft's.
  wineEnv = ''
    export WINEDEBUG=-all
    export WINEARCH=win64
    export WINEDLLOVERRIDES="mscoree,mshtml,winex11.drv,winewayland.drv=d;d3dcompiler_47=n"
    unset DISPLAY WAYLAND_DISPLAY XDG_RUNTIME_DIR
  '';
  # gpui's build script runs this as `fxc /T … /E … /Fh <out> /Vn … /O3 <hlsl>`.
  # Absolute Unix paths become Z: paths. Switches (/T, /Fh, /O3, …) have no second slash.
  fxcUnderWine = pkgs.writeShellScript "fxc-under-wine" ''
    : "''${WINEPREFIX:?fxcPrefix has not run}"
    ${wineEnv}
    args=()
    for arg in "$@"; do
      case "$arg" in
        /*/*) arg="Z:''${arg//\//\\}" ;;
      esac
      args+=("$arg")
    done
    exec ${wine}/bin/wine ${fxc}/lib/fxc.exe "''${args[@]}"
  '';
  fxcPrefix = ''
    export WINEPREFIX="$TMPDIR/wine-prefix"
    (
      ${wineEnv}
      ${wine}/bin/wineboot --init
      ${wine}/bin/wineserver --wait
    )
  '';

  # gpui-pre-windows 0.3.12 only compiles its shaders when the *host* is
  # Windows. The patch moves that decision to the target and keeps the rest of
  # upstream's build.rs. It is tied to this version and refuses any other.
  gpuiVendorBase = common.vendor "." { };
  gpuiVendor =
    # The vendor config names `cargo-vendor-dir`; the setup hook copies to the derivation name.
    pkgs.runCommand "cargo-vendor-dir"
      {
        nativeBuildInputs = [
          pkgs.patch
          pkgs.coreutils
        ];
      }
      ''
        mkdir -p "$out"
        cp -R --no-preserve=mode ${gpuiVendorBase}/. "$out/"
        gpui=$(find -L "$out/sources" -mindepth 2 -maxdepth 2 -name gpui-pre-windows-0.3.12)
        test -n "$gpui"
        group=$(dirname "$gpui")
        source=$(realpath "$group")
        rm "$group"
        cp -R --no-preserve=mode "$source" "$group"
        if [ -L "$gpui" ]; then
          source=$(realpath "$gpui")
          rm "$gpui"
          cp -R "$source" "$gpui"
        fi
        chmod -R u+w "$gpui"
        patch -p1 -d "$gpui" < ${./patches/gpui-pre-windows-0.3.12-cross-build.patch}
      '';

  # ---- the app -------------------------------------------------------------------
  appCommon = common.cargoArgs {
    pname = "odyssey-desktop-windows";
  };
  appBase = appCommon // {
    cargoDeps = gpuiVendor;
    cargoVendorDir = null;
    nativeBuildInputs =
      appCommon.nativeBuildInputs
      ++ [
        rustPlatform.cargoSetupHook
        pkgs.removeReferencesTo
        pkgs.jq
      ]
      ++ xwin.tools;
    GPUI_FXC_PATH = "${fxcUnderWine}";
    # Build scripts record absolute paths, so the dependency layer and the app must build in the same directory.
    postUnpack = appCommon.postUnpack + ''
      mv "$sourceRoot" odyssey-source
      sourceRoot=odyssey-source
    '';
    # The Cargo setup hook copies vendor files with fresh mtimes; Crane restores timestamps at epoch + 1.
    preBuild =
      sandbox
      + fxcPrefix
      + ''
        find ../cargo-vendor-dir -exec touch -h -m -d @1 {} +
      '';
    doCheck = false;
  };
  guiTest = "cargo xwin test --release --locked --offline --target ${target} -p odyssey-desktop --no-default-features --features ui-automation,sim --test gui_smoke --no-run";
  # Third-party crates for all three builds, against stub workspace sources, so a commit that
  # leaves the manifests and lockfile alone reuses them.
  deps = crane.buildDepsOnly (
    (removeAttrs appBase [ "src" ])
    // {
      pname = "odyssey-desktop-windows-deps";
      dummySrc = crane.mkDummySrc {
        inherit (appBase) src;
        # odyssey-cv builds against the real odyssey-common through the workspace path patch. Its
        # real manifest, and the root one it inherits lints and package fields from, keep the
        # crate's fingerprint equal to the app build's, so neither crate rebuilds there.
        extraDummyScript = ''
          rm -rf "$out/crates/odyssey-common"
          cp -r ${../crates/odyssey-common} "$out/crates/odyssey-common"
          chmod -R u+w "$out/crates/odyssey-common"
          rm -f "$out/Cargo.toml"
          cp --no-preserve=mode ${../Cargo.toml} "$out/Cargo.toml"
        '';
      };
      buildPhaseCargoCommand = ''
        ${cargoXwin} -p odyssey-desktop
        ${cargoXwin} -p odyssey-desktop --no-default-features
        ${guiTest}
      '';
    }
  );
  build =
    {
      pname,
      command,
      install,
    }:
    crane.mkCargoDerivation (
      appBase
      // {
        inherit pname;
        cargoArtifacts = deps;
        ODYSSEY_BUILD_VERSION = desktopVersion;
        buildPhaseCargoCommand = command;
        installPhaseCommand = install;
        doInstallCargoArtifacts = false;
        dontFixup = true;
      }
    );
  app =
    { variant, flags }:
    build {
      pname = "odyssey-desktop-windows-${variant}";
      command = "${cargoXwin} -p odyssey-desktop ${flags}";
      install = ''
        mkdir -p $out/bin
        cp target/${target}/release/odyssey-desktop.exe $out/bin/
        remove-references-to -t ${toolchain} -t ${gpuiVendor} "$out/bin/odyssey-desktop.exe"
      '';
    };
  online = app {
    variant = "online";
    flags = "";
  };
  # The full installer carries the SDK and never downloads it.
  full = app {
    variant = "full";
    flags = "--no-default-features";
  };
  gui = build {
    pname = "odyssey-desktop-windows-gui";
    command = ''
      ${guiTest} --message-format=json-render-diagnostics > cargo-test-output.json
      jq -ers '[.[] | select(.reason == "compiler-artifact" and .target.name == "gui_smoke" and .executable != null) | .executable]
        | if length == 1 then .[0] else error("expected exactly one gui_smoke executable") end' \
        cargo-test-output.json > gui-smoke-executable.txt
    '';
    install = ''
      mkdir -p $out/app $out/tests
      cp target/${target}/release/odyssey-desktop.exe $out/app/
      cp "$(cat gui-smoke-executable.txt)" $out/tests/gui_smoke.exe
      remove-references-to -t ${toolchain} -t ${gpuiVendor} "$out/app/odyssey-desktop.exe"
      remove-references-to -t ${toolchain} -t ${gpuiVendor} "$out/tests/gui_smoke.exe"
    '';
  };
  desktopWindowsGui =
    pkgs.runCommand "odyssey-desktop-windows-gui"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.llvmPackages.llvm
        ];
        allowedReferences = [ ];
        meta.platforms = [ "x86_64-linux" ];
      }
      ''
        mkdir -p $out/app $out/tests
        cp ${gui}/app/odyssey-desktop.exe $out/app/
        cp ${gui}/tests/gui_smoke.exe $out/tests/
        for exe in $out/app/odyssey-desktop.exe $out/tests/gui_smoke.exe; do
          llvm-readobj --file-headers "$exe" | grep -q IMAGE_FILE_MACHINE_AMD64 \
            || { echo "$exe is not an x86-64 PE file" >&2; exit 1; }
        done
        cd $out
        sha256sum app/odyssey-desktop.exe tests/gui_smoke.exe \
          | jq -Rn '{sha256: ([inputs | capture("^(?<hash>[0-9a-f]{64})  (?<file>.+)$") | {key: .file, value: .hash}] | from_entries)}' > manifest.json
      '';

  # ---- xtask (its own workspace and lockfile) ---------------------------------------
  xtaskArgs = common.cargoArgs {
    workspace = "crates/xtask";
    pname = "odyssey-xtask-windows";
  };
  xtask = pkgs.stdenv.mkDerivation (
    xtaskArgs
    // {
      nativeBuildInputs = [
        toolchain
        rustPlatform.cargoSetupHook
        pkgs.removeReferencesTo
      ]
      ++ xwin.tools;
      preBuild = sandbox;
      doCheck = false;
      dontFixup = true;
      buildPhase = ''
        runHook preBuild
        ${cargoXwin}
        runHook postBuild
      '';
      installPhase = ''
        mkdir -p $out/bin
        cp target/${target}/release/xtask.exe $out/bin/
        remove-references-to -t ${toolchain} -t ${xtaskArgs.cargoDeps} "$out/bin/xtask.exe"
      '';
    }
  );

  # ---- cargo-packager ------------------------------------------------------------------
  # The version Cargo.toml pins for `cargo bin` (workspace.metadata.bin) is the
  # only version here. Its source hash is pinned next to it below, and a new
  # version has no hash until someone adds one. The crate's own Cargo.lock
  # (`locked = true`) fixes every dependency.
  root = builtins.fromTOML (builtins.readFile (common.source + "/Cargo.toml"));
  packagerPin = root.workspace.metadata.bin.cargo-packager;
  packagerSourceHashes = {
    "0.11.8" = "sha256-DjqrsomwtM5JzGrBIjfREZ15pUijza+/p+3CwXe+dSY=";
  };
  packagerSource = pkgs.fetchCrate {
    pname = "cargo-packager";
    inherit (packagerPin) version;
    hash =
      packagerSourceHashes.${packagerPin.version}
        or (throw "cargo-packager ${packagerPin.version} is pinned in Cargo.toml but has no source hash in nix/desktop-windows.nix");
  };
  packagerVendor = rustPlatform.fetchCargoVendor {
    src = packagerSource;
    hash = "sha256-rSNBn8CkqJN52ApHjhH6wJpy23DLv5BSN/rjWZrl5mk=";
  };
  packagerBuild = pkgs.stdenv.mkDerivation {
    pname = "cargo-packager";
    inherit (packagerPin) version;
    src = packagerSource;
    cargoDeps = packagerVendor;
    strictDeps = true;
    nativeBuildInputs = [
      pkgs.pkg-config
      pkgs.protobuf
      toolchain
      rustPlatform.cargoSetupHook
      pkgs.removeReferencesTo
    ]
    ++ xwin.tools;
    preBuild = sandbox;
    dontFixup = true;
    buildPhase = ''
      runHook preBuild
      export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
      ${cargoXwin} --bin cargo-packager
      runHook postBuild
    '';
    installPhase = ''
      mkdir -p $out/bin
      cp target/${target}/release/cargo-packager.exe $out/bin/
      remove-references-to -t ${toolchain} -t ${packagerVendor} "$out/bin/cargo-packager.exe"
    '';
  };
  cargoPackager =
    assert lib.assertMsg (packagerPin.locked or false
    ) "cargo-packager must stay `locked = true` in [workspace.metadata.bin]";
    packagerBuild;

  # ---- the bundle the Windows job downloads ---------------------------------------------
  desktopManifest = builtins.fromTOML (
    builtins.readFile (common.source + "/crates/odyssey-desktop/Cargo.toml")
  );
  desktopVersion = common.buildVersionFor desktopManifest.package.version;
  msiVersionParts = builtins.match "([0-9]+\\.[0-9]+\\.[0-9]+)(-.*|\\+.*)?" desktopVersion;
  msiCore =
    if msiVersionParts == null then
      throw "desktop version ${desktopVersion} has no numeric MSI version"
    else
      builtins.elemAt msiVersionParts 0;
  msiFields = map builtins.fromJSON (lib.splitString "." msiCore);
  msiVersion =
    if
      builtins.elemAt msiFields 0 > 255
      || builtins.elemAt msiFields 1 > 255
      || builtins.elemAt msiFields 2 > 65535
    then
      throw "desktop version ${desktopVersion} exceeds Windows Installer version limits"
    else
      msiCore;
  packagerConfig = pkgs.writeText "packager.json" (
    builtins.toJSON (
      desktopManifest.package.metadata.packager
      // {
        name = desktopManifest.package.name;
        version = msiVersion;
      }
    )
  );

  desktopWindows =
    pkgs.runCommand "odyssey-desktop-windows-${desktopVersion}"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.llvmPackages.llvm
        ];
        allowedReferences = [ ];
        meta.platforms = [ "x86_64-linux" ];
      }
      ''
        mkdir -p $out/online $out/full $out/tools
        cp ${online}/bin/odyssey-desktop.exe $out/online/
        cp ${full}/bin/odyssey-desktop.exe $out/full/
        cp ${cargoPackager}/bin/cargo-packager.exe ${xtask}/bin/xtask.exe $out/tools/
        cp ${packagerConfig} $out/packager.json
        cp ${common.desktopNotices} $out/THIRD_PARTY_NOTICES.txt
        cp -r --no-preserve=mode ${firmwarePack} $out/firmware

        # Each is a 64-bit Windows binary, and the apps carry their icon and manifest.
        for exe in $out/online/odyssey-desktop.exe $out/full/odyssey-desktop.exe \
                   $out/tools/cargo-packager.exe $out/tools/xtask.exe; do
          llvm-readobj --file-headers "$exe" | grep -q IMAGE_FILE_MACHINE_AMD64 \
            || { echo "$exe is not an x86-64 PE file" >&2; exit 1; }
        done
        for exe in $out/online/odyssey-desktop.exe $out/full/odyssey-desktop.exe; do
          llvm-objdump -h "$exe" | grep -q ' \.rsrc ' \
            || { echo "$exe has no resource section (icon, manifest)" >&2; exit 1; }
        done

        cd $out
        sha256sum online/odyssey-desktop.exe full/odyssey-desktop.exe \
          tools/cargo-packager.exe tools/xtask.exe packager.json THIRD_PARTY_NOTICES.txt \
          firmware/releases.json \
          | jq -Rn --arg version ${lib.escapeShellArg desktopVersion} --arg packager ${lib.escapeShellArg packagerPin.version} '{
              version: $version,
              cargoPackager: $packager,
              sha256: ([inputs | capture("^(?<hash>[0-9a-f]{64})  (?<file>.+)$") | {key: .file, value: .hash}] | from_entries)
            }' > prebuilt.json
      '';
in
{
  packages = {
    desktop-windows = desktopWindows;
    desktop-windows-gui = desktopWindowsGui;
    desktop-windows-online = online;
    desktop-windows-deps = deps;
    desktop-windows-full = full;
    xtask-windows = xtask;
    cargo-packager-windows = cargoPackager;
  };
  checks = { };
}
