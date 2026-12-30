{
  pkgs,
  common,
  toolchain,
  xtask,
  gitRev ? "unknown",
}:
let
  inherit (pkgs) lib;

  triple = {
    appCore = "thumbv8m.main-none-eabihf";
    netCore = "thumbv8m.main-none-eabi";
    nrf52 = "thumbv7em-none-eabihf";
  };
  hostTriple = pkgs.stdenv.hostPlatform.rust.rustcTarget;

  arm = pkgs.gcc-arm-embedded;
  # The DFU package is signed by nrfutil's nrf5sdk-tools extension. 1.1.0 is the
  # version the release workflow used to install by hand.
  nrfutil = pkgs.nrfutil.withExtensions [ "nrfutil-nrf5sdk-tools" ];
  # nrf-sdc-sys and nrf-mpsl-sys run bindgen over headers that need the bare-metal
  # libc headers.
  bindgenEnv = {
    LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
    BINDGEN_EXTRA_CLANG_ARGS = "--sysroot=${arm}/arm-none-eabi -I${arm}/arm-none-eabi/include";
  };

  # Sources: each firmware crate builds from only itself, the crates it reaches
  # through path dependencies and what its build script reads, so a manifest
  # edit in one board does not rebuild the dependencies of another.
  root = common.source;
  # Read from the original tree so evaluation does not copy the whole repository.
  readable = root.origSrc or root;
  base = toString readable + "/";
  tomlOf = dir: builtins.fromTOML (builtins.readFile (readable + "/${dir}/Cargo.toml"));
  rootToml = builtins.fromTOML (builtins.readFile (readable + "/Cargo.toml"));

  # "a/b/../c" -> "a/c"
  join =
    dir: rel:
    lib.concatStringsSep "/" (
      lib.foldl' (
        parts: part:
        if part == ".." then
          lib.init parts
        else if part == "." || part == "" then
          parts
        else
          parts ++ [ part ]
      ) [ ] (lib.splitString "/" "${dir}/${rel}")
    );

  pathDeps =
    dir:
    let
      toml = tomlOf dir;
      tables = [ toml ] ++ lib.attrValues (toml.target or { });
      deps = lib.concatMap (
        table:
        lib.attrsToList (
          (table.dependencies or { }) // (table.build-dependencies or { }) // (table.dev-dependencies or { })
        )
      ) tables;
      resolve =
        { name, value }:
        if !(builtins.isAttrs value) then
          [ ]
        else if value.workspace or false then
          let
            shared = (rootToml.workspace.dependencies or { }).${name} or null;
          in
          lib.optional (builtins.isAttrs shared && shared ? path) (join "" shared.path)
        else
          lib.optional (value ? path) (join dir value.path);
    in
    lib.concatMap resolve deps;

  closure =
    dir:
    map (node: node.key) (
      lib.genericClosure {
        startSet = [ { key = dir; } ];
        operator = { key, ... }: map (key: { inherit key; }) (pathDeps key);
      }
    );

  mkSource =
    {
      dirs,
      files ? [ ],
    }:
    let
      keep = dirs ++ files;
    in
    lib.cleanSourceWith {
      src = root;
      filter =
        path: type:
        let
          rel = lib.removePrefix base path;
        in
        !(lib.hasPrefix base path)
        # The workspace manifest the odyssey-protocol path dependency inherits from.
        || lib.elem rel [
          "Cargo.toml"
          "clippy.toml"
        ]
        # Signing keys only go into the package that signs with them.
        || (lib.elem rel files)
        || (!(lib.hasSuffix ".pem" rel) && lib.any (dir: rel == dir || lib.hasPrefix "${dir}/" rel) dirs)
        || (type == "directory" && lib.any (kept: lib.hasPrefix "${rel}/" kept) keep);
    };
  # firmware/memory is read by every build script.
  sourceFor =
    {
      dir,
      files ? [ ],
    }:
    mkSource {
      dirs = closure dir ++ [ "firmware/memory" ];
      inherit files;
    };

  lockOf = dir: readable + "/${dir}/Cargo.lock";

  # Git source hashes and private checkouts are handled by common.vendor.
  vendorFetchgit =
    args:
    let
      src = common.fetchgit args;
      url = args.url or "";
      patch =
        name: script:
        pkgs.runCommand name { } ''
          cp -R --no-preserve=mode ${src}/. "$out"
          chmod -R u+w "$out"
          ${script}
        '';
    in
    if lib.hasInfix "github.com/embassy-rs/trouble" url then
      patch "trouble-vendored" ''
        cp "$out/README.md" "$out/host/README.md"
        substituteInPlace "$out/host/Cargo.toml" \
          --replace-fail 'readme = "../README.md"' 'readme = "README.md"'
      ''
    else if lib.hasInfix "github.com/alexmoon/nrf-sdc" url then
      patch "nrf-sdc-vendored" ''
        if grep -q '"third_party/nordic/nrfx/LICENSE",' "$out/nrf-mpsl-sys/Cargo.toml"; then
          substituteInPlace "$out/nrf-mpsl-sys/Cargo.toml" "$out/nrf-sdc-sys/Cargo.toml" \
            --replace-fail '"third_party/nordic/nrfx/LICENSE",' '"third_party/nordic/nrfx/**",'
          substituteInPlace "$out/nrf-sdc-sys/Cargo.toml" \
            --replace-fail '"src/**",' '"src/**", "include/**", "third_party/nordic/nrfxlib/mpsl/include/**",'
        fi
      ''
    else
      src;
  vendorOf =
    dir:
    (common.importCargoLock.override {
      fetchgit = vendorFetchgit;
    })
      { lockFile = lockOf dir; };
  sysrootFor = import ./sysroot.nix { inherit pkgs toolchain; };
  rustPlatform = common.rustPlatformFor toolchain;

  # Rust stores string lengths in code and in the bootloader record. Only replace
  # equal-width strings in flash, before xtask converts, hashes, or signs the ELF.
  stampElf =
    variant: path: linked: replacements:
    if replacements == { } then
      linked
    else
      pkgs.runCommand "${variant}-stamped"
        {
          nativeBuildInputs = [ (pkgs.python3.withPackages (ps: [ ps.pyelftools ])) ];
          stamps = builtins.toJSON replacements;
          passthru = { inherit linked; };
        }
        ''
          install -Dm644 ${linked}/${path} "$out/${path}"
          python - "$out/${path}" <<'PY'
          import json
          import os
          import sys

          from elftools.elf.elffile import ELFFile

          with open(sys.argv[1], "r+b") as image:
              elf = ELFFile(image)
              stamps = json.loads(os.environ["stamps"])
              sections = [elf.get_section_by_name(".rodata")]
              if record := elf.get_section_by_name(".bootloader_info"):
                  sections.append(record)
              for section in sections:
                  data = section.data()
                  for old, new in stamps.items():
                      old, new = old.encode("ascii"), new.encode("ascii")
                      if len(old) != len(new):
                          sys.exit(f"firmware stamp changed width: {old!r} -> {new!r}")
                      if old not in data:
                          sys.exit(f"missing {old!r} in {section.name}")
                      data = data.replace(old, new)
                  image.seek(section["sh_offset"])
                  image.write(data)
          PY
        '';

  # The two bank variants build from the same source and dependencies.
  mkCrate =
    {
      dir,
      bin,
      target,
      features ? null,
      buildStd ? false,
      app ? false,
      versioned ? true,
      files ? [ ],
      extraArgs ? "",
      buildEnv ? { },
    }:
    let
      name = lib.removePrefix "firmware/" dir;
      packageVersion = (tomlOf dir).package.version;
      version = common.firmwareVersionFor packageVersion;
      template = common.firmwareTemplateFor packageVersion;
      configPath = readable + "/${dir}/.cargo/config.toml";
      configuredFlags = lib.concatMap (table: table.rustflags or [ ]) (
        lib.attrValues ((builtins.fromTOML (builtins.readFile configPath)).target or { })
      );
      targetFlags =
        if app then
          [
            "-Zfmt-debug=none"
            "-Zunstable-options"
            "-Cpanic=immediate-abort"
          ]
        else
          configuredFlags;
      # Crate cfgs such as sha2's backend mean nothing to core, and buildRustCrate's shell
      # quoting would strip their value quotes.
      sysroot =
        if buildStd then
          sysrootFor.forTarget target (lib.filter (flag: !lib.hasPrefix "--cfg" flag) targetFlags)
        else
          null;
      # Rustc maps std's virtual source paths back to the toolchain's rust-src, which puts the
      # toolchain's store path into panic locations.
      remapToolchain = "--remap-path-prefix=${toolchain}=/rustc";
      rustFlags = lib.concatStringsSep " " (
        [
          "--sysroot=${sysroot}"
          remapToolchain
        ]
        ++ targetFlags
      );
      shared =
        common.cargoArgs {
          workspace = dir;
          pname = name;
        }
        // bindgenEnv
        // buildEnv
        // {
          cargoBuildFlags = [
            "--target"
            target
            "--bin"
            bin
          ]
          ++ lib.optionals (features != null) [
            "--features"
            features
          ]
          ++ lib.optionals (extraArgs != "") (lib.splitString " " extraArgs);
          DEFMT_LOG = "info";
          # Joins the workspace's own target rustflags rather than replacing them as RUSTFLAGS would.
          "CARGO_TARGET_${lib.toUpper (lib.replaceStrings [ "-" "." ] [ "_" "_" ] target)}_RUSTFLAGS" =
            remapToolchain;
        }
        // lib.optionalAttrs buildStd {
          RUSTFLAGS = rustFlags;
        };
      args = shared // {
        src = sourceFor {
          inherit dir;
          files = files ++ [ "crates/odyssey-version/src/build_stamp.rs" ];
        };
        cargoDeps = vendorOf dir;
        nativeBuildInputs = shared.nativeBuildInputs ++ [ arm ];
        CARGO_BUILD_WARNINGS = "deny";
        buildPhase = ''
          runHook preBuild
          cargo build --release --locked --offline -j "$NIX_BUILD_CORES" ${lib.escapeShellArgs shared.cargoBuildFlags}
          runHook postBuild
        '';
        doCheck = false;
        # cargo-auditable passes `-Wl,` flags rust-lld rejects on bare-metal targets.
        auditable = false;
        dontStrip = true;
        dontPatchELF = true;
      };
    in
    {
      elf =
        {
          variant ? name,
          bank ? null,
          describe ? false,
          targetDir ? (if bank == null then "target" else "target-bank-${bank}"),
        }:
        let
          path = "${dir}/${targetDir}/${target}/release/${bin}";
          logTemplate = lib.fixedWidthString (builtins.stringLength gitRev) "_" "ODY";
          linked = rustPlatform.buildRustPackage (
            args
            // lib.optionalAttrs versioned { ODYSSEY_BUILD_VERSION = template; }
            // lib.optionalAttrs describe { GIT_DESCRIBE = logTemplate; }
            // lib.optionalAttrs (bank != null) {
              # Read by the app's build script to pick the bank's memory layout.
              APP_BANK = "bank_${bank}";
            }
            // {
              pname = variant;
              installPhase = ''
                install -Dm444 target/${target}/release/${bin} $out/${path}
              '';
            }
          );
        in
        stampElf variant path linked (
          lib.optionalAttrs (versioned && template != version) { ${template} = version; }
          // lib.optionalAttrs describe { ${logTemplate} = gitRev; }
        );
    };

  # Packages whose ELFs xtask converts and packages, run from a scratch tree that
  # has only what xtask reads. The ELFs come in through ODYSSEY_PREBUILT, so
  # nothing is rebuilt, and the packaging is the code a local build runs.
  xtaskRun =
    {
      name,
      elfs,
      boardDir,
      command,
      outDir,
      expect,
      source ? null,
      tools ? [ ],
      pre ? "",
    }:
    let
      buildVersionEnv = {
        ODYSSEY_BUILD_VERSION = common.firmwareVersionFor (tomlOf boardDir).package.version;
      };
    in
    pkgs.runCommand name
      (
        {
          nativeBuildInputs = [
            xtask
            toolchain
          ]
          ++ tools;
          ODYSSEY_PREBUILT = pkgs.symlinkJoin {
            name = "${name}-prebuilt";
            paths = elfs;
          };
          passthru = { inherit elfs; };
        }
        // buildVersionEnv
      )
      ''
        export ODYSSEY_REPO="$PWD/repo"
        ${
          if source == null then
            ''mkdir -p "$ODYSSEY_REPO/${boardDir}"''
          else
            ''cp -r --no-preserve=mode ${source} "$ODYSSEY_REPO"''
        }
        ${pre}
        xtask ${command}
        mkdir -p "$out"
        cp -r "$ODYSSEY_REPO/${boardDir}/${outDir}/." "$out/"
        install -Dm644 ${common.source}/THIRD_PARTY_NOTICES.txt "$out/THIRD_PARTY_NOTICES.txt"
        for file in ${lib.escapeShellArgs expect}; do
          test -s "$out/$file" || { echo "missing or empty: $file" >&2; exit 1; }
        done
      '';

  # What `cargo xtask firmware <board> build` produces for a dual-core nRF5340 board.
  mkDualCore = { name, crates }: {
    app-a = crates.app.elf {
      variant = "${name}-app-a";
      bank = "a";
    };
    app-b = crates.app.elf {
      variant = "${name}-app-b";
      bank = "b";
    };
    bootloader = crates.bootloader.elf { };
    stage1 = crates.stage1.elf { };
    netcore-bootloader = crates.netcoreBootloader.elf { };
    net-core = crates.netCore.elf { };
  };

  lite1Crates = {
    app = mkCrate {
      dir = "firmware/lite1";
      bin = "app";
      target = triple.appCore;
      buildStd = true;
      app = true;
    };
    bootloader = mkCrate {
      dir = "firmware/lite1-bootloader";
      bin = "lite1-bootloader";
      target = triple.appCore;
      features = "defmt";
      buildStd = true;
    };
    stage1 = mkCrate {
      dir = "firmware/lite1-stage1-bootloader";
      versioned = false;
      bin = "lite1-stage1-bootloader";
      target = triple.appCore;
      buildStd = true;
      buildEnv.ODYSSEY_NETCORE_BOOTLOADER =
        pkgs.runCommand "lite1-immutable-netboot.bin" { nativeBuildInputs = [ arm ]; }
          ''
            arm-none-eabi-objcopy -O binary \
              ${
                lite1Crates.netcoreBootloader.elf { }
              }/firmware/lite1-netcore-bootloader/target/${triple.netCore}/release/lite1-netcore-bootloader \
              "$out"
          '';
    };
    netcoreBootloader = mkCrate {
      dir = "firmware/lite1-netcore-bootloader";
      versioned = false;
      bin = "lite1-netcore-bootloader";
      target = triple.netCore;
    };
    netCore = mkCrate {
      dir = "firmware/lite1-net-core";
      bin = "lite1-net-core";
      target = triple.netCore;
    };
  };
  legacyAtsliteCrates = {
    # The standard library rebuilt for size (see firmware/README.md). The bank
    # boundaries are fixed.
    app = mkCrate {
      dir = "firmware/legacy-atslite";
      bin = "app";
      target = triple.appCore;
      buildStd = true;
      app = true;
    };
    bootloader = mkCrate {
      dir = "firmware/legacy-atslite-bootloader";
      bin = "legacy-atslite-bootloader";
      target = triple.appCore;
      features = "defmt";
      buildStd = true;
    };
    stage1 = mkCrate {
      dir = "firmware/legacy-atslite-stage1-bootloader";
      versioned = false;
      bin = "legacy-atslite-stage1-bootloader";
      target = triple.appCore;
    };
    netcoreBootloader = mkCrate {
      dir = "firmware/legacy-atslite-netcore-bootloader";
      versioned = false;
      bin = "legacy-atslite-netcore-bootloader";
      target = triple.netCore;
    };
    netCore = mkCrate {
      dir = "firmware/legacy-atslite-net-core";
      bin = "legacy-atslite-net-core";
      target = triple.netCore;
    };
  };
  legacyVmCrates = {
    app = mkCrate {
      dir = "firmware/legacy-vm";
      bin = "app";
      target = triple.nrf52;
    };
    bootloader = mkCrate {
      dir = "firmware/legacy-vm-bootloader";
      versioned = false;
      bin = "legacy-vm-bootloader";
      target = triple.nrf52;
    };
  };
  markerCrates = {
    app = mkCrate {
      dir = "firmware/marker-control-board";
      bin = "app";
      target = triple.nrf52;
      buildStd = true;
    };
    # Its build script and a module are the app's.
    bootloader = mkCrate {
      dir = "firmware/marker-control-board-bootloader";
      bin = "marker-control-board-bootloader";
      target = triple.nrf52;
      buildStd = true;
      files = map (file: "firmware/marker-control-board/${file}") [
        "build_support.rs"
        "src/hardware.rs"
      ];
    };
  };
  dongleCrate = mkCrate {
    dir = "firmware/dongle-fw";
    bin = "dongle-fw";
    target = triple.nrf52;
    extraArgs = "--bin dongle-fw";
  };
  dongleBootloader =
    (mkCrate {
      dir = "firmware/dongle-bootloader";
      bin = "dongle-bootloader";
      target = triple.nrf52;
    }).elf
      { };

  lite1 = mkDualCore {
    name = "lite1";
    crates = lite1Crates;
  };
  legacyAtslite = mkDualCore {
    name = "legacy-atslite";
    crates = legacyAtsliteCrates;
  };
  legacyVm = {
    app = legacyVmCrates.app.elf { variant = "legacy-vm-app"; };
    bootloader = legacyVmCrates.bootloader.elf { };
  };
  marker = {
    app = markerCrates.app.elf { variant = "marker-control-board-app"; };
    bootloader = markerCrates.bootloader.elf { };
  };
  # The commit the dongle reports in its boot log. A checkout would ask git.
  dongle = dongleCrate.elf {
    variant = "dongle-fw";
    describe = true;
  };

  # `cargo xtask firmware <board> build` and `build-dual-bank`. Lite1 packaging checks the
  # stage1 binding hash at the address its memory layout gives.
  dualCoreImages =
    board: parts:
    let
      lite1 = board == "lite1";
      layout = lib.optionalAttrs lite1 {
        source = mkSource {
          dirs = [ ];
          files = [ "firmware/memory/memory-lite1.kdl" ];
        };
        pre = ''mkdir -p "$ODYSSEY_REPO/firmware/${board}"'';
      };
    in
    {
      "firmware-${board}-images" = xtaskRun (
        layout
        // {
          name = "firmware-${board}-images";
          elfs = [
            parts.stage1
            parts.app-a
            parts.app-b
            parts.bootloader
            parts.netcore-bootloader
            parts.net-core
          ];
          boardDir = "firmware/${board}";
          command = "firmware ${board} build";
          outDir = "build";
          expect = [
            "stage1-bootloader.hex"
            "stage2-bootloader.hex"
            "stage2-bootloader.bin"
            "app-a.hex"
            "app-a.bin"
            "app-b.hex"
            "app-b.bin"
            "netcore-bootloader.hex"
            "net-core.hex"
            "net-core.bin"
            "merged.hex"
          ];
        }
      );
      "firmware-${board}-images-dual-bank" = xtaskRun (
        layout
        // {
          name = "firmware-${board}-images-dual-bank";
          elfs = [
            parts.stage1
            parts.app-a
            parts.app-b
            parts.bootloader
            parts.netcore-bootloader
            parts.net-core
          ];
          boardDir = "firmware/${board}";
          command = "firmware ${board} build-dual-bank";
          outDir = "build";
          expect = [
            "stage1-bootloader.hex"
            "stage2-bootloader.hex"
            "app-a.hex"
            "app-a.bin"
            "app-b.hex"
            "app-b.bin"
            "netcore-bootloader.hex"
            "net-core.hex"
            "net-core.bin"
            "merged-dual.hex"
          ];
        }
      );
    };

  dongleDist = xtaskRun {
    name = "dongle-dist";
    elfs = [
      dongle
      dongleBootloader
    ];
    boardDir = "firmware/dongle-fw";
    command = "dongle dist";
    outDir = "dist";
    # Every file the firmware pack needs.
    expect = [
      "app.bin"
      "bridge-fanstel.zip"
      "bridge-laird.zip"
      "bootloader-fanstel.zip"
      "bootloader-laird.zip"
    ];
    # Provisioning packages use vendor signing keys; routine app updates use app.bin.
    source = mkSource {
      dirs = [ ];
      files =
        (map (file: "firmware/dongle-fw/${file}") [
          "Cargo.toml"
          "fanstel-debug.pem"
          "laird-dongle.pem"
        ])
        ++ [
          "firmware/dongle-bootloader/Cargo.toml"
          "firmware/memory/memory-dongle.kdl"
        ];
    };
    tools = [ nrfutil ];
    # nrfutil keeps state under its home, which the sandbox has to provide.
    pre = ''
      export HOME="$PWD/home" NRFUTIL_HOME="$PWD/home/nrfutil"
      mkdir -p "$HOME"
    '';
  };

  # `cargo xtask ... local-pack` over the Nix-built images: an offline pack of
  # this checkout's firmware for Odyssey Desktop. xtask only reads versions here.
  localPackSource = mkSource {
    dirs = [ ];
    files = [
      "THIRD_PARTY_NOTICES.txt"
      "crates/odyssey-desktop/Cargo.toml"
      "firmware/dongle-fw/Cargo.toml"
      "firmware/dongle-bootloader/Cargo.toml"
      "firmware/marker-control-board/Cargo.toml"
      "firmware/marker-control-board-bootloader/Cargo.toml"
    ]
    ++
      lib.concatMap
        (board: [
          "firmware/${board}/Cargo.toml"
          "firmware/${board}-bootloader/Cargo.toml"
          "firmware/${board}-net-core/Cargo.toml"
        ])
        [
          "lite1"
          "legacy-atslite"
        ];
  };
  localPack =
    name: devices:
    pkgs.runCommand name { nativeBuildInputs = [ xtask ]; } ''
      export ODYSSEY_REPO=${localPackSource}
      ${lib.concatMapStrings (device: ''
        ODYSSEY_BUILD_VERSION=${lib.escapeShellArg (common.firmwareVersionFor (tomlOf device.dir).package.version)} \
          xtask ${device.command} local-pack "$out" --images ${device.images}
      '') devices}
    '';
  localPackDevices = {
    firmware-lite1-local-pack = {
      dir = "firmware/lite1";
      command = "firmware lite1";
      images = (dualCoreImages "lite1" lite1).firmware-lite1-images;
    };
    firmware-legacy-atslite-local-pack = {
      dir = "firmware/legacy-atslite";
      command = "firmware legacy-atslite";
      images = (dualCoreImages "legacy-atslite" legacyAtslite).firmware-legacy-atslite-images;
    };
    firmware-marker-control-board-local-pack = {
      dir = "firmware/marker-control-board";
      command = "firmware marker-control-board";
      images = markerImages;
    };
    dongle-local-pack = {
      dir = "firmware/dongle-fw";
      command = "dongle";
      images = dongleDist;
    };
  };
  localPacks = lib.mapAttrs (name: device: localPack name [ device ]) localPackDevices // {
    firmware-local-pack = localPack "firmware-local-pack" (lib.attrValues localPackDevices);
  };
  # The programs in the pack before they get their version, which is most of the work. They stay the
  # same from one commit to the next until the firmware changes.
  firmwareLinked = pkgs.linkFarmFromDrvs "firmware-linked" (
    map (elf: elf.linked or elf) (
      lib.concatMap (device: device.images.elfs) (lib.attrValues localPackDevices)
    )
  );
  # cargo xtask firmware marker-control-board build: app.*, bootloader.*, merged.hex.
  markerImages = xtaskRun {
    name = "firmware-marker-control-board-images";
    elfs = [
      marker.app
      marker.bootloader
    ];
    boardDir = "firmware/marker-control-board";
    command = "firmware marker-control-board build";
    outDir = "build";
    expect = [
      "app.bin"
      "app.elf"
      "app.hex"
      "bootloader.elf"
      "bootloader.hex"
      "merged.hex"
    ];
  };

  # Host tests that Host CI runs. Dev profile keeps debug
  # assertions and overflow checks enabled.
  testArgs =
    {
      dir,
      pname,
      cargoExtraArgs,
    }:
    let
      baseArgs = common.cargoArgs {
        workspace = dir;
        inherit pname;
      };
      args = baseArgs // {
        src = sourceFor { inherit dir; };
        cargoDeps = vendorOf dir;
        CARGO_BUILD_WARNINGS = "deny";
        CARGO_PROFILE = "dev";
        buildType = "debug";
        nativeBuildInputs = (baseArgs.nativeBuildInputs or [ ]) ++ [ pkgs.cargo-nextest ];
        cargoBuildFlags = lib.filter (
          flag:
          !(builtins.elem flag [
            "--locked"
            "--offline"
          ])
        ) (lib.splitString " " cargoExtraArgs);
      };
    in
    rustPlatform.buildRustPackage (
      args
      // {
        doCheck = true;
        checkPhase = ''
          runHook preCheck
          cargo nextest run --test-threads "$NIX_BUILD_CORES" ${cargoExtraArgs}
          ${lib.optionalString (
            !lib.hasInfix "--lib" cargoExtraArgs
          ) "cargo test \${CARGO_PROFILE:+--profile $CARGO_PROFILE} ${cargoExtraArgs} --doc"}
          runHook postCheck
        '';
      }
    );
in
{
  packages =
    lib.mapAttrs' (name: drv: lib.nameValuePair "firmware-lite1-${name}" drv) lite1
    // lib.mapAttrs' (name: drv: lib.nameValuePair "firmware-legacy-atslite-${name}" drv) legacyAtslite
    // lib.mapAttrs' (name: drv: lib.nameValuePair "firmware-legacy-vm-${name}" drv) legacyVm
    // lib.mapAttrs' (name: drv: lib.nameValuePair "firmware-marker-control-board-${name}" drv) marker
    // {
      firmware-dongle-fw = dongle;
      firmware-dongle-bootloader = dongleBootloader;
      dongle-dist = dongleDist;
      firmware-linked = firmwareLinked;
      firmware-marker-control-board-images = markerImages;
      firmware-legacy-vm-images = xtaskRun {
        name = "firmware-legacy-vm-images";
        elfs = [
          legacyVm.app
          legacyVm.bootloader
        ];
        boardDir = "firmware/legacy-vm";
        command = "firmware legacy-vm build";
        outDir = "build";
        expect = [
          "app.hex"
          "bootloader.hex"
          "merged.hex"
        ];
      };
    }
    // localPacks
    // dualCoreImages "lite1" lite1
    // dualCoreImages "legacy-atslite" legacyAtslite;

  checks = {
    firmware-sysroot-tests =
      let
        target = "thumbv8m.main-none-eabihf";
        flags = [
          "-Zfmt-debug=none"
          "-Zunstable-options"
          "-Cpanic=immediate-abort"
        ];
        sysroot = sysrootFor.forTarget target flags;
      in
      pkgs.runCommand "firmware-sysroot-tests" { nativeBuildInputs = [ toolchain ]; } ''
        cat > smoke.rs <<'RS'
        #![no_std]
        extern crate alloc;
        pub fn copied(values: &[u8]) -> alloc::vec::Vec<u8> {
            values.to_vec()
        }
        RS
        mkdir -p "$out"
        rustc smoke.rs --crate-name sysroot_smoke --crate-type rlib --edition 2024 \
          --target ${target} --sysroot ${sysroot} ${lib.escapeShellArgs flags} \
          --out-dir "$out"
      '';
    # Host nextest check with explicit host target for marker-control-board.
    marker-control-board-tests = testArgs {
      dir = "firmware/marker-control-board";
      pname = "marker-control-board-tests";
      cargoExtraArgs = "--locked --offline --lib --features link --target ${hostTriple}";
    };
    # Builds the pairing simulator. Running it needs a BSWorld checkout, see firmware/README.md.
    ble-sim =
      (testArgs {
        dir = "firmware/ble-sim";
        pname = "ble-sim";
        cargoExtraArgs = "--locked --offline";
      }).overrideAttrs
        { doCheck = false; };
    # Host nextest check with dfu/integrity/application features enabled.
    better-dfu-tests = testArgs {
      dir = "firmware/better-dfu";
      pname = "better-dfu-tests";
      cargoExtraArgs = "--locked --offline --features dfu,integrity,application,embassy-time/std";
    };
    better-ota-tests = testArgs {
      dir = "firmware/better-ota";
      pname = "better-ota-tests";
      cargoExtraArgs = "--locked --offline";
    };
    ota-channel-tests = testArgs {
      dir = "firmware/ota-channel";
      pname = "ota-channel-tests";
      cargoExtraArgs = "--locked --offline --features embassy-sync/std --target ${hostTriple}";
    };
    dongle-link-tests = testArgs {
      dir = "firmware/dongle-link";
      pname = "dongle-link-tests";
      cargoExtraArgs = "--locked --offline";
    };
    hci-commands-tests = testArgs {
      dir = "firmware/hci-commands";
      pname = "hci-commands-tests";
      cargoExtraArgs = "--locked --offline";
    };
    tracker-link-tests = testArgs {
      dir = "firmware/tracker-link";
      pname = "tracker-link-tests";
      cargoExtraArgs = "--locked --offline --features log";
    };
    ble-crypto-tests = testArgs {
      dir = "firmware/ble-crypto";
      pname = "ble-crypto-tests";
      cargoExtraArgs = "--locked --offline";
    };
    donger-common-tests = testArgs {
      dir = "firmware/donger-common";
      pname = "donger-common-tests";
      cargoExtraArgs = "--locked --offline --features settings";
    };
    paj7025-tests = testArgs {
      dir = "firmware/paj7025";
      pname = "paj7025-tests";
      cargoExtraArgs = "--locked --offline";
    };
    pag7665qn-tests = testArgs {
      dir = "firmware/pag7665qn";
      pname = "pag7665qn-tests";
      cargoExtraArgs = "--locked --offline";
    };
    report-queue-tests = testArgs {
      dir = "firmware/report-queue";
      pname = "report-queue-tests";
      cargoExtraArgs = "--locked --offline";
    };
    firmware-image-tests = testArgs {
      dir = "firmware/firmware-image";
      pname = "firmware-image-tests";
      cargoExtraArgs = "--locked --offline --features provisioning";
    };
    lite1-boot-tests = testArgs {
      dir = "firmware/lite1-boot";
      pname = "lite1-boot-tests";
      cargoExtraArgs = "--locked --offline --target ${hostTriple}";
    };
  };

  # Extends the host shell's arguments so `cargo xtask` keeps its host tools from the repository root.
  devShellFor =
    hostArgs:
    pkgs.mkShell (
      hostArgs
      // {
        packages =
          hostArgs.packages
          ++ [
            pkgs.gcc
            arm
            nrfutil
            pkgs.probe-rs-tools
          ]
          # Nordic's tools only come for Linux.
          ++ lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.nrf-command-line-tools;
        # nrfutil runs extensions from its home (~/.nrfutil) before the ones on PATH.
        # Those are generic-Linux binaries NixOS cannot start, so the shell points it
        # at a home of its own and uses the nix-built ones.
        shellHook = hostArgs.shellHook + ''
          export NRFUTIL_HOME="''${XDG_CACHE_HOME:-$HOME/.cache}/nrfutil-nix"
        '';
      }
      // bindgenEnv
    );
}
