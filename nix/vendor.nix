{
  pkgs,
  toolchain,
  fetchgit,
  sourceHash,
}:
{
  lockFile ? null,
  lockFileContents ? null,
}:
assert (lockFile == null) != (lockFileContents == null);
let
  inherit (pkgs) lib;
  contents = if lockFile != null then builtins.readFile lockFile else lockFileContents;
  lock = builtins.fromTOML contents;
  groups = lib.groupBy (package: package.source) (
    lib.filter (package: package ? source) (lock.package ++ (lock.patch.unused or [ ]))
  );
  importer =
    (pkgs.makeRustPlatform {
      cargo = toolchain;
      rustc = toolchain;
    }).importCargoLock.override
      {
        inherit fetchgit;
        cargo = toolchain;
      };
  entries = lib.mapAttrsToList (
    source: packages:
    let
      label = builtins.hashString "sha256" source;
      packageKeys = map (package: "${package.name}-${package.version}") packages;
      groupLock =
        "version = ${toString lock.version}\n"
        + lib.concatMapStrings (
          package:
          "\n[[package]]\n"
          +
            lib.concatMapStrings
              (key: lib.optionalString (package ? ${key}) "${key} = ${builtins.toJSON package.${key}}\n")
              [
                "name"
                "version"
                "source"
                "checksum"
              ]
        ) packages;
    in
    {
      inherit source label;
      path = importer {
        lockFileContents = groupLock;
        outputHashes = lib.optionalAttrs (lib.hasPrefix "git+" source) (
          lib.genAttrs packageKeys (_: sourceHash source)
        );
      };
    }
  ) groups;
  config = pkgs.writeText "vendor-groups.json" (builtins.toJSON entries);
  originalLock = pkgs.writeText "Cargo.lock" contents;
in
pkgs.runCommand "cargo-vendor-dir"
  {
    nativeBuildInputs = [ pkgs.python3 ];
  }
  ''
    mkdir -p "$out/.cargo" "$out/sources"
    ln -s ${originalLock} "$out/Cargo.lock"
    python3 - ${config} "$out" <<'PY'
    import json
    import pathlib
    import sys
    import tomllib

    groups = json.loads(pathlib.Path(sys.argv[1]).read_text())
    out = pathlib.Path(sys.argv[2])
    sources = {}
    for group in groups:
        path = pathlib.Path(group["path"])
        name = "vendor-" + group["label"]
        key = group["source"] if group["source"].startswith("git+") else "crates-io"
        config = tomllib.loads((path / ".cargo/config.toml").read_text())
        if key in sources:
            raise ValueError("Duplicate Cargo source mapping: " + key)
        sources[key] = dict(config["source"][key], **{"replace-with": name})
        sources[name] = {"directory": "cargo-vendor-dir/sources/" + group["label"]}
        (out / "sources" / group["label"]).symlink_to(path)
    with (out / ".cargo/config.toml").open("w") as target:
        for name, values in sources.items():
            target.write("[source." + json.dumps(name) + "]\n")
            for key, value in values.items():
                target.write(key + " = " + json.dumps(value) + "\n")
            target.write("\n")
    PY
  ''
