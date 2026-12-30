# SDK builds: the C/C++ FFI library (sdk/odyssey-hub-client-ffi) and the UniFFI
# library (sdk/odyssey-hub-client-uniffi) with its Python wheels, C# natives and
# C# bindings.
#
# Each SDK row is an isolated Cargo build with shared vendored source from
# common.cargoArgs. Platform-specific frontends retain Zig, xwin and maturin
# behavior used by release artifacts.
{
  pkgs,
  common,
  toolchain,
}:
let
  inherit (pkgs) lib stdenv;
  xwin = import ./xwin.nix { inherit pkgs; };

  # nixpkgs' build of zig 0.16, its default, writes broken objects for some C files: symbols lose
  # their section, and the link stops at an undefined symbol without a name. Its 0.17 doesn't.
  # TODO: use pkgs.zig once that is 0.17 or newer.
  zig = pkgs.zig_0_17;

  # maturin has its own copy of cargo-zigbuild. Before 1.17 that copy writes a header into zig's
  # folder for 32-bit ARM, which fails because the Nix store is read-only.
  # TODO: use pkgs.maturin once that is 1.17 or newer.
  maturin = pkgs.maturin.overrideAttrs (
    finalAttrs: _: {
      version = "1.17.3";
      src = pkgs.fetchFromGitHub {
        owner = "PyO3";
        repo = "maturin";
        tag = "v${finalAttrs.version}";
        hash = "sha256-XIRkztLJB3UC3OpnmvLQRghye6g1Z5VinTDKLL6vT4Y=";
      };
      cargoDeps = pkgs.rustPlatform.fetchCargoVendor {
        inherit (finalAttrs) src;
        hash = "sha256-PrOfYWJrePIPGUZjp+ZeXEM2YdjP//VcIgVQSVWsK+A=";
      };
    }
  );

  pin = (builtins.fromTOML (builtins.readFile ../rust-toolchain.toml)).toolchain;
  toolchainFor =
    targets:
    pkgs.rust-bin.fromRustupToolchain {
      inherit (pin) channel profile;
      components = [ ];
      targets = lib.unique targets;
    };
  rustPlatformFor = common.rustPlatformFor;

  ffi = {
    dir = "sdk/odyssey-hub-client-ffi";
    package = "odyssey-hub-client-ffi";
  };
  uniffi = {
    dir = "sdk/odyssey-hub-client-uniffi";
    package = "odyssey-hub-client-uniffi";
  };
  # An SDK reads its own folder and the crates it uses, so a change elsewhere doesn't rebuild it.
  # The lock file at the root belongs to another workspace.
  sourceOf =
    workspaces:
    lib.cleanSourceWith {
      src = common.workspaceSource (map (ws: ws.dir) workspaces);
      filter = path: _: path != "${common.source.origSrc}/Cargo.lock";
    };
  argsFor =
    ws: suffix:
    common.cargoArgs {
      workspace = ws.dir;
      pname = "${ws.package}${suffix}";
    }
    // {
      src = sourceOf [ ws ];
    };
  gnu = {
    x86_64 = "x86_64-unknown-linux-gnu";
    x86 = "i686-unknown-linux-gnu";
    aarch64 = "aarch64-unknown-linux-gnu";
    armv7 = "armv7-unknown-linux-gnueabihf";
    ppc64le = "powerpc64le-unknown-linux-gnu";
  };
  musl = {
    x86_64 = "x86_64-unknown-linux-musl";
    x86 = "i686-unknown-linux-musl";
    aarch64 = "aarch64-unknown-linux-musl";
    armv7 = "armv7-unknown-linux-musleabihf";
  };
  windows = xwin.target;
  macos = {
    x64 = "x86_64-apple-darwin";
    arm64 = "aarch64-apple-darwin";
  };

  # manylinux2014's glibc. The released cross images were newer (2.23+), so
  # everything that loaded the old libs loads these. zig ships no ppc64le stubs
  # below 2.19 and auditwheel defines no manylinux_2_19/2_20-2_23 policy, so the
  # ppc64le row is manylinux_2_24.
  glibcFloor = triple: if lib.hasPrefix "powerpc64le" triple then "2.24" else "2.17";

  # Writable HOME/cache dirs: the sandbox HOME does not exist and zig, maturin
  # and cargo-xwin all want a cache directory.
  sandbox = ''
    export HOME="$TMPDIR/home"
    export XDG_CACHE_HOME="$TMPDIR/xdg-cache"
    export CARGO_NET_OFFLINE=true
    mkdir -p "$HOME" "$XDG_CACHE_HOME"
  '';

  # How one target is compiled against a given glibc floor (gnu rows only).
  # `build` is the cargo front end (without -p). `maturin` holds the extra maturin
  # flags that select the same cross backend.
  backendWith =
    glibc: triple:
    if lib.hasInfix "windows" triple then
      {
        tools = xwin.tools;
        prelude = sandbox + xwin.setup;
        build = "cargo xwin build --release --locked --offline --target ${triple}";
        maturin = "";
      }
    else if lib.hasInfix "apple-darwin" triple then
      {
        tools = [ ];
        # nixpkgs' darwin stdenv exports its own (newer) deployment target, which
        # would change the wheel tags and the libs' minimum macOS. Keep rustc's.
        prelude = sandbox + ''
          export MACOSX_DEPLOYMENT_TARGET=${if lib.hasPrefix "aarch64" triple then "11.0" else "10.12"}
        '';
        build = "cargo build --release --locked --offline --target ${triple}";
        maturin = "";
      }
    else
      {
        tools = [
          pkgs.cargo-zigbuild
          zig
        ];
        prelude =
          sandbox
          + ''
            # cargo-zigbuild puts the zig it was packaged with first in PATH.
            export CARGO_ZIGBUILD_ZIG_PATH=${lib.getExe zig}
            export ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig-global-cache"
            export ZIG_LOCAL_CACHE_DIR="$TMPDIR/zig-local-cache"
            # Zig links the target only. Build scripts and proc macros keep the Nix
            # linker: a zig-linked executable asks for /lib64/ld-linux-*, which the
            # sandbox lacks (matters when the target triple equals the host's).
            export CARGO_UNSTABLE_HOST_CONFIG=true
            export CARGO_UNSTABLE_TARGET_APPLIES_TO_HOST=true
            export CARGO_TARGET_APPLIES_TO_HOST=false
            export CARGO_HOST_LINKER=cc
            # rustc's default release `strip = "debuginfo"` reaches zig as a full
            # strip, dropping .symtab. uniffi-bindgen reads UniFFI metadata from it.
            export CARGO_PROFILE_RELEASE_STRIP=none
          ''
          + lib.optionalString (lib.hasInfix "musl" triple) ''
            # A cdylib needs a dynamic musl (musllinux wheels load into CPython).
            export RUSTFLAGS="-C target-feature=-crt-static"
          '';
        build = "cargo zigbuild --release --locked --offline --target ${
          if lib.hasInfix "-gnu" triple then "${triple}.${glibc}" else triple
        }";
        maturin = "--zig --compatibility ${
          if lib.hasInfix "musl" triple then
            "musllinux_1_2"
          else if glibc == "2.17" then
            "manylinux2014"
          else
            "manylinux_${lib.replaceStrings [ "." ] [ "_" ] glibc}"
        }";
      };
  backendFor = triple: backendWith (glibcFloor triple) triple;

  # One target build; cargoDeps is the shared vendored source, not compiled
  # dependency artifacts.
  mkTarget =
    ws: triple:
    let
      backend = backendFor triple;
      base = argsFor ws "-${triple}" // {
        nativeBuildInputs = (argsFor ws "").nativeBuildInputs ++ backend.tools;
        preBuild = backend.prelude;
        doCheck = false;
        dontFixup = true;
      };
      platform = rustPlatformFor (toolchainFor [ triple ]);
      cargoBuild = "${backend.build} -p ${ws.package} --lib";
      derive = args: platform.buildRustPackage (base // args);
    in
    {
      native =
        { suffix, install }:
        derive {
          pname = "${ws.package}${suffix}-${triple}";
          buildPhase = ''
            runHook preBuild
            ${cargoBuild}
            runHook postBuild
          '';
          installPhase = install;
        };
      # With `native`, a file name, the library is also the output of that name: C# loads the same
      # one that is in the wheel.
      wheel =
        {
          native ? null,
        }:
        derive {
          pname = "${ws.package}-wheel-${triple}";
          outputs = [ "out" ] ++ lib.optional (native != null) "native";
          nativeBuildInputs = base.nativeBuildInputs ++ [
            maturin
            pkgs.python3
          ];
          # nixpkgs' python hooks export _PYTHON_HOST_PLATFORM, which maturin
          # honors over its own manylinux/macOS platform tag detection.
          buildPhase = ''
            runHook preBuild
            unset _PYTHON_HOST_PLATFORM
            maturin build --release --locked --offline --out dist --target ${triple} ${backend.maturin}
            runHook postBuild
          '';
          installPhase = ''
            mkdir -p $out/dist
            cp dist/*.whl $out/dist/
          ''
          + lib.optionalString (native != null) (installFiles triple "$native" { ${native} = native; });
        };
    };

  # Install `from` (relative to target/<triple>/release) as `to` in `dir`.
  installFiles = triple: dir: files: ''
    mkdir -p "${dir}"
    ${lib.concatStringsSep "\n" (
      lib.mapAttrsToList (to: from: ''cp target/${triple}/release/${from} "${dir}/${to}"'') files
    )}
  '';

  # ---- C/C++ FFI (CMake bundle inputs) ----------------------------------------
  # Output layout: libs/<final bundle file names>, include/ (cbindgen headers,
  # identical for every target; build.rs writes them next to the crate).
  ffiHeaders = "mkdir -p $out/include && cp -r generated/include/. $out/include/";
  ffiRow =
    triplet: triple: files:
    (mkTarget ffi triple).native {
      suffix = "-libs-${triplet}";
      install = installFiles triple "$out/libs" files + "\n" + ffiHeaders;
    };
  ffiLinux =
    triplet: triple:
    ffiRow triplet triple {
      "libohc__${triplet}.a" = "libohc.a";
      "libohc__${triplet}.so" = "libohc.so";
    };
  ffiRows =
    lib.optionalAttrs stdenv.hostPlatform.isLinux {
      "sdk-ffi-linux_x64" = ffiLinux "linux_x64" gnu.x86_64;
      "sdk-ffi-linux_arm64" = ffiLinux "linux_arm64" gnu.aarch64;
      "sdk-ffi-win_x64" = ffiRow "win_x64" windows {
        "ohc__win_x64.lib" = "ohc.lib";
        "ohc__win_x64.dll" = "ohc.dll";
        "ohc__win_x64.dll.lib" = "ohc.dll.lib";
      };
    }
    // lib.optionalAttrs stdenv.hostPlatform.isDarwin (
      lib.mapAttrs' (
        name: triple:
        lib.nameValuePair "sdk-ffi-macos_${name}" (
          ffiRow "macos_${name}" triple {
            "libohc__macos_${name}.a" = "libohc.a";
            "libohc__macos_${name}.dylib" = "libohc.dylib";
          }
        )
      ) macos
    );

  # ---- UniFFI: Python wheels ---------------------------------------------------
  # Artifact names keep the CI scheme python-<os>-<manylinux>-<target>.
  wheelFor =
    triple:
    (mkTarget uniffi triple).wheel (
      lib.optionalAttrs (dotnetFiles ? ${triple}) { native = dotnetFiles.${triple}; }
    );
  wheelRows =
    lib.optionalAttrs stdenv.hostPlatform.isLinux (
      lib.mapAttrs' (
        arch: triple: lib.nameValuePair "sdk-python-linux-auto-${arch}" (wheelFor triple)
      ) gnu
      // lib.mapAttrs' (
        arch: triple: lib.nameValuePair "sdk-python-linux-musllinux_1_2-${arch}" (wheelFor triple)
      ) musl
      // {
        "sdk-python-windows-${windows}" = wheelFor windows;
      }
    )
    // lib.optionalAttrs stdenv.hostPlatform.isDarwin (
      lib.mapAttrs' (
        name: triple:
        lib.nameValuePair "sdk-python-macos-${if name == "x64" then "x86_64" else "aarch64"}" (
          wheelFor triple
        )
      ) macos
    );

  # ---- UniFFI: C# natives -------------------------------------------------------
  # One file per triple, named as the NuGet project expects it under
  # target/<triple>/release/.
  dotnetFiles =
    lib.optionalAttrs stdenv.hostPlatform.isLinux {
      ${gnu.x86_64} = "libohc_uniffi.so";
      ${gnu.aarch64} = "libohc_uniffi.so";
      ${windows} = "ohc_uniffi.dll";
    }
    // lib.optionalAttrs stdenv.hostPlatform.isDarwin (
      lib.genAttrs (lib.attrValues macos) (_: "libohc_uniffi.dylib")
    );
  dotnetRows = lib.mapAttrs' (
    triple: _: lib.nameValuePair "sdk-dotnet-native-${triple}" (wheelFor triple).native
  ) dotnetFiles;

  # ---- UniFFI: C# bindings generator ---------------------------------------------
  # Pinned to the tag the C# project and xtask name (v<tool>+v<uniffi>, must
  # match uniffi in sdk/odyssey-hub-client-uniffi/Cargo.toml, and also
  # UNIFFI_BINDGEN_CS_TAG in crates/xtask/src/sdk.rs).
  uniffiBindgenCs =
    let
      src = pkgs.fetchFromGitHub {
        owner = "NordSecurity";
        repo = "uniffi-bindgen-cs";
        rev = "e10ce410eb3a10cc19c7928b93ea8d84e038c034"; # tag v0.11.0+v0.31.0
        hash = "sha256-vrT6t5YV4jH+434so/4bL5sTyZatCm1XvzZXExhAuXU=";
      };
    in
    (rustPlatformFor toolchain).buildRustPackage {
      pname = "uniffi-bindgen-cs";
      version = "0.11.0+v0.31.0";
      inherit src;
      cargoHash = "sha256-TcGTugnewS4QxO8KHM/2tBSOuYSz7cnKMQbl4RuRyc0=";
      cargoBuildFlags = [
        "-p"
        "uniffi-bindgen-cs"
      ];
      doCheck = false;
    };

  # Build host tools separately; Cargo's vendored source is shared, compiled
  # artifacts are not treated as a portable dependency cache.
  uniffiHostArgs = argsFor uniffi "-host";
  hostPlatform = rustPlatformFor toolchain;
  csBindgen = hostPlatform.buildRustPackage (
    uniffiHostArgs
    // {
      pname = "odyssey-hub-client-cs-bindgen";
      doCheck = false;
      buildPhase = ''
        runHook preBuild
        cargo build --locked --offline -p odyssey-hub-client-uniffi --bin cs_bindgen
        runHook postBuild
      '';
      installPhase = ''
        mkdir -p $out/bin
        cp target/debug/cs_bindgen $out/bin/
      '';
    }
  );

  # C# bindings use generated UniFFI metadata from the x86_64 Linux native.
  csBindings = hostPlatform.buildRustPackage (
    argsFor uniffi "-csharp-bindings"
    // {
      nativeBuildInputs = (argsFor uniffi "").nativeBuildInputs ++ [
        csBindgen
        uniffiBindgenCs
      ];
      preBuild = sandbox;
      doCheck = false;
      buildPhase = ''
        runHook preBuild
        cd dotnet/OdysseyHubClient
        cs_bindgen ${
          dotnetRows."sdk-dotnet-native-${gnu.x86_64}"
        }/libohc_uniffi.so OdysseyHubClient/generated
        cd ../..
        runHook postBuild
      '';
      installPhase = ''
        mkdir -p $out
        cp -r dotnet/OdysseyHubClient/OdysseyHubClient/generated/. $out/
      '';
    }
  );

  checkPlatform = rustPlatformFor (
    pkgs.rust-bin.fromRustupToolchain {
      inherit (pin) channel profile;
      components = [ "clippy" ];
      targets = [ ];
    }
  );
  hostCheck =
    {
      pname,
      args,
      command,
      nativeBuildInputs ? [ ],
    }:
    checkPlatform.buildRustPackage (
      args
      // {
        inherit pname;
        nativeBuildInputs = (args.nativeBuildInputs or [ ]) ++ nativeBuildInputs;
        doCheck = false;
        buildPhase = ''
          runHook preBuild
          ${command}
          runHook postBuild
        '';
        installPhase = "touch $out";
      }
    );
  ffiHostArgs = argsFor ffi "-host";
  testCheck =
    pname: args:
    hostCheck {
      inherit pname args;
      nativeBuildInputs = [ pkgs.cargo-nextest ];
      command = "cargo nextest run --locked --offline --workspace --show-progress none --test-threads $NIX_BUILD_CORES";
    };

  # The C and C++ samples, built against the installed CMake package and run without a hub.
  # `bundle` is the release zip that ffi-build.yml assembles, for this platform only.
  ffiSamples =
    pkgs.runCommandCC "sdk-ffi-samples"
      {
        nativeBuildInputs = [
          pkgs.cmake
          pkgs.ninja
          pkgs.pkg-config
        ];
        # What the static library links, see DeclareOhcTarget.cmake.
        buildInputs = [
          pkgs.dbus
          pkgs.udev
        ];
      }
      ''
        sdk=${sourceOf [ ffi ]}/${ffi.dir}
        mkdir bundle
        cp -r $sdk/{CMakeLists.txt,Config.cmake.in,VERSION,cmake} bundle/
        cp -r ${ffiRows.sdk-ffi-linux_x64}/include bundle/include
        cp -r ${ffiRows.sdk-ffi-linux_x64}/libs bundle/lib

        # The installed linkage has to win over the BUILD_SHARED_LIBS of the project using it.
        for installed in ON OFF; do
          cmake -G Ninja -S bundle -B "package-$installed" -DBUILD_SHARED_LIBS=$installed
          cmake --install "package-$installed" --prefix "$PWD/installed-$installed"
          for shared in ON OFF; do
            for sample in c cpp; do
              build="$sample-$installed-$shared"
              cmake -G Ninja -S "$sdk/samples/$sample/odyssey-hub-client" -B "$build" \
                -DCMAKE_PREFIX_PATH="$PWD/installed-$installed" -DBUILD_SHARED_LIBS=$shared
              cmake --build "$build"
              timeout 60 "$build/odyssey-hub-client" | tee "$build.log"
              grep -qi "connect" "$build.log"
              timeout --preserve-status 2 "$build/session" | tee "$build-session.log"
              grep -q "Start Odyssey Desktop" "$build-session.log"
            done
          done
        done

        # install.md's other way: the extracted zip as a folder of the project.
        mkdir project
        cp -r bundle project/odyssey-hub-client
        cp $sdk/samples/c/odyssey-hub-client/src/odyssey-hub-client.c project/main.c
        cat > project/CMakeLists.txt <<'EOF'
        cmake_minimum_required(VERSION 3.16)
        project(your_app C CXX)
        add_executable(your_app main.c)
        add_subdirectory(odyssey-hub-client)
        target_link_libraries(your_app PRIVATE ohc)
        EOF
        cmake -G Ninja -S project -B project/build
        cmake --build project/build

        # An app ships the shared library with it, so the app must find it in another folder.
        mkdir shipped
        cp c-ON-ON/odyssey-hub-client installed-ON/lib/libohc__linux_x64.so shipped/
        mv installed-ON moved
        LD_LIBRARY_PATH=$PWD/shipped timeout 60 shipped/odyssey-hub-client
        touch $out
      '';

  # Installs the wheel this builder can run, then type-checks and runs the Python samples and the
  # quickstart programs with it. mypy.ini has no ohc_uniffi types, so python-types can't.
  wheelImport =
    name: wheel:
    pkgs.runCommand name
      {
        nativeBuildInputs = [
          (pkgs.python3.withPackages (ps: [
            ps.mypy
            ps.pip
          ]))
        ];
        LD_LIBRARY_PATH = lib.optionalString stdenv.hostPlatform.isLinux "${stdenv.cc.cc.lib}/lib";
      }
      ''
        export HOME=$TMPDIR
        pip install --no-index --no-deps --target "$TMPDIR/site" ${wheel}/dist/*.whl
        export PYTHONPATH="$TMPDIR/site"
        python -c "import ohc_uniffi"
        samples=${../sdk/odyssey-hub-client-uniffi/samples/py}
        MYPYPATH="$TMPDIR/site" mypy --follow-imports=silent "$samples"/odyhubclient/*.py
        python "$samples/test_samples.py" ${../docs/sdk/quickstart.md}
        touch $out
      '';
  nativeWheel =
    if stdenv.hostPlatform.isLinux then
      wheelRows."sdk-python-linux-auto-${if stdenv.hostPlatform.isAarch64 then "aarch64" else "x86_64"}"
    else
      wheelRows."sdk-python-macos-${if stdenv.hostPlatform.isAarch64 then "aarch64" else "x86_64"}";

  # ---- NuGet package ----------------------------------------------------------
  # The pack step is host-native (below) because the macOS natives come from
  # other runners. Everything it consumes is pinned here: the .NET SDK and the
  # restored NuGet packages (a fixed-output `dotnet restore`).
  dotnetSdk = pkgs.dotnetCorePackages.combinePackages [
    pkgs.dotnetCorePackages.sdk_10_0
    pkgs.dotnetCorePackages.runtime_8_0
  ];
  dotnetEnv = ''
    export HOME="$TMPDIR/home"
    export DOTNET_CLI_HOME="$HOME"
    export DOTNET_NOLOGO=1
    export DOTNET_CLI_TELEMETRY_OPTOUT=1
    export DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1
    export MSBUILDDISABLENODEREUSE=1
    mkdir -p "$HOME"
  '';
  dotnetProjectDir = "sdk/odyssey-hub-client-uniffi/dotnet/OdysseyHubClient";
  nugetDeps = pkgs.stdenvNoCC.mkDerivation {
    pname = "odyssey-hub-client-nuget-deps";
    version = "0.0.0";
    src = lib.cleanSourceWith {
      src = common.source + "/${dotnetProjectDir}";
      filter =
        path: _:
        !(builtins.elem (baseNameOf path) [
          "bin"
          "obj"
          "generated"
          "nugets"
          "output"
        ]);
    };
    nativeBuildInputs = [ dotnetSdk ];
    SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
    outputHashMode = "recursive";
    outputHashAlgo = "sha256";
    outputHash = "sha256-CkHz6LTm/RAs/sf8A1Vvi1UqPtDlFjQwUYcOlrP4Awc=";
    dontFixup = true;
    buildPhase = dotnetEnv + ''
      dotnet restore OdysseyHubClient/OdysseyArm.HubClient.csproj --source https://api.nuget.org/v3/index.json --packages "$out" -p:NuGetAudit=false
    '';
    installPhase = "true";
  };
  # The C# package, its test app and the session sample, built from the pinned packages. They have
  # no hub to connect to here, so they only show that the native library loads and errors arrive.
  dotnetClient = pkgs.runCommand "sdk-dotnet-client" { nativeBuildInputs = [ dotnetSdk ]; } ''
    ${dotnetEnv}
    cp -r --no-preserve=mode ${sourceOf [ uniffi ]}/${uniffi.dir}/dotnet dotnet
    cp -r --no-preserve=mode ${csBindings} dotnet/OdysseyHubClient/OdysseyHubClient/generated
    mkdir -p target/x86_64-unknown-linux-gnu/release
    cp ${dotnetRows.sdk-dotnet-native-x86_64-unknown-linux-gnu}/* target/x86_64-unknown-linux-gnu/release/
    cd dotnet/OdysseyHubClient
    dotnet restore OdysseyHubClient.Test --source ${nugetDeps} -p:NuGetAudit=false -p:UseAppHost=false
    dotnet publish OdysseyHubClient.Test -o output --no-restore -p:UseAppHost=false
    dotnet output/OdysseyArm.HubClient.Test.dll > output.log || true
    cat output.log
    grep -q "ConnectionFailure" output.log

    dotnet restore OdysseyHubClient.UnitTest --source ${nugetDeps} -p:NuGetAudit=false -p:UseAppHost=false
    dotnet run --project OdysseyHubClient.UnitTest --no-restore -p:UseAppHost=false

    dotnet restore OdysseyHubClient.Session --source ${nugetDeps} -p:NuGetAudit=false -p:UseAppHost=false
    dotnet publish OdysseyHubClient.Session -o session --no-restore -p:UseAppHost=false
    timeout 10 dotnet session/OdysseyArm.HubClient.Session.dll > session.log || true
    cat session.log
    grep -q "Start Odyssey Desktop" session.log
    touch $out
  '';
  # nix run .#sdk-dotnet-pack -- [version] from the repository root, after the
  # natives are in sdk/odyssey-hub-client-uniffi/target/<triple>/release and the
  # bindings in OdysseyHubClient/generated: restores from the pinned packages
  # only, builds and packs OdysseyArm.HubClient into nugets/.
  dotnetPack = pkgs.writeShellApplication {
    name = "odyssey-dotnet-pack";
    runtimeInputs = [ dotnetSdk ];
    text = ''
      version="''${1:-}"
      export DOTNET_NOLOGO=1 DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1
      cd "$(git rev-parse --show-toplevel 2>/dev/null || pwd)/${dotnetProjectDir}"
      version_props=()
      if [ -n "$version" ]; then
        version_props=(-p:Version="$version")
      fi
      dotnet restore OdysseyHubClient --source ${nugetDeps} -p:NuGetAudit=false
      # Explicit Release build first: GeneratePackageOnBuild makes `dotnet pack`
      # skip its implicit build, and pack looks in bin/Release.
      dotnet build OdysseyHubClient -c Release --no-restore "''${version_props[@]}"
      dotnet pack OdysseyHubClient -o nugets --no-restore "''${version_props[@]}"
    '';
  };

  allTargets =
    lib.optionals stdenv.hostPlatform.isLinux (lib.attrValues gnu ++ lib.attrValues musl ++ [ windows ])
    ++ lib.optionals stdenv.hostPlatform.isDarwin (lib.attrValues macos);
in
{
  packages =
    ffiRows
    // wheelRows
    // dotnetRows
    // {
      "uniffi-bindgen-cs" = uniffiBindgenCs;
      "sdk-dotnet-sdk" = dotnetSdk;
      "sdk-dotnet-nuget-deps" = nugetDeps;
      "sdk-dotnet-pack" = dotnetPack;
    }
    // lib.optionalAttrs stdenv.hostPlatform.isLinux {
      "sdk-dotnet-csharp-bindings" = csBindings;
      "sdk-xwin-sysroot" = xwin.sysroot;
    };

  checks = {
    sdk-ffi-lint = hostCheck {
      pname = "sdk-ffi-lint";
      args = ffiHostArgs;
      command = "cargo clippy --locked --offline --all-targets -- -D warnings";
    };
    sdk-uniffi-lint = hostCheck {
      pname = "sdk-uniffi-lint";
      args = uniffiHostArgs;
      command = "cargo clippy --locked --offline --workspace --all-targets -- -D warnings";
    };
    # One of them compares the calls of both SDKs.
    sdk-ffi-tests = testCheck "sdk-ffi-tests" (
      ffiHostArgs
      // {
        src = sourceOf [
          ffi
          uniffi
        ];
      }
    );
    sdk-uniffi-tests = testCheck "sdk-uniffi-tests" uniffiHostArgs;
    sdk-python-wheel-import = wheelImport "sdk-python-wheel-import" nativeWheel;
  }
  // lib.optionalAttrs (stdenv.hostPlatform.system == "x86_64-linux") {
    sdk-ffi-samples = ffiSamples;
    sdk-dotnet-client = dotnetClient;
  };

  devShell = pkgs.mkShell {
    packages = [
      (toolchainFor allTargets)
      pkgs.protobuf
      pkgs.pkg-config
      pkgs.python3
      maturin
      uniffiBindgenCs
    ]
    ++ lib.optionals stdenv.hostPlatform.isLinux (
      [
        pkgs.cargo-zigbuild
        zig
      ]
      ++ xwin.tools
    )
    ++ [ dotnetSdk ];
    PROTOC = "${pkgs.protobuf}/bin/protoc";
    shellHook = lib.optionalString stdenv.hostPlatform.isLinux (
      ''
        export CARGO_ZIGBUILD_ZIG_PATH=${lib.getExe zig}
      ''
      + xwin.setupAt "\${XDG_CACHE_HOME:-$HOME/.cache}/odyssey-xwin"
    );
  };

  inherit xwin backendWith;
}
