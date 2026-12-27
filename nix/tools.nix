# The developer tools of a release: what they are, and the ZIP that holds them for one system.
{ pkgs, common }:
let
  inherit (pkgs) lib;
  manifest = builtins.fromTOML (
    builtins.readFile (common.source + "/crates/odyssey-desktop/Cargo.toml")
  );
  vendor = common.vendor "." { };
  # The Vision Tool carries egui's fonts.
  notices = pkgs.runCommand "odyssey-tools-notices" { } ''
    fonts=$(find -L ${vendor}/sources -mindepth 3 -maxdepth 3 -path '*/epaint_default_fonts-*/fonts')
    test -d "$fonts"
    cat ${../THIRD_PARTY_NOTICES.txt} > "$out"
    for license in "$fonts"/*.txt; do
      printf '\n\n%s (egui, https://github.com/emilk/egui)\n\n' "$(basename "$license" .txt)" >> "$out"
      cat "$license" >> "$out"
    done
  '';
in
rec {
  programs = [
    "odyssey-vision-tool"
    "odyssey-cli"
  ];
  packages = lib.concatMapStringsSep " " (program: "--package ${program}") programs;
  version = common.buildVersionFor manifest.package.version;

  # `check` runs in the folder with the programs.
  zip =
    {
      platform,
      files,
      check,
      tools,
    }:
    let
      name = "Odyssey-${version}-tools-${platform}";
    in
    pkgs.runCommand "odyssey-tools-${platform}-${version}"
      {
        nativeBuildInputs = [ pkgs.zip ] ++ tools;
        meta.platforms = [ "x86_64-linux" ];
      }
      ''
        mkdir -p "$out" ${name}
        cp ${lib.concatStringsSep " " files} ${name}/
        (
          cd ${name}
          ${check}
        )
        cp ${notices} ${name}/THIRD_PARTY_NOTICES.txt
        chmod u+w -R ${name}
        # ZIP times start in 1980.
        find ${name} -exec touch -d @315619200 {} +
        zip -X -r "$out/${name}.zip" ${name}
      '';
}
