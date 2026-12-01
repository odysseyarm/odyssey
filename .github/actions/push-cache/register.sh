#!/usr/bin/env bash
set -euo pipefail
if [ "$#" -ne 1 ]; then
  echo 'usage: register.sh FLAKE_URI' >&2
  exit 2
fi
export ODYSSEY_CACHE_FLAKE=$1 ODYSSEY_CACHE_REPO
repo=$(jj git root)
revision=$(jj log --no-graph -r @ -T commit_id)
ODYSSEY_CACHE_REPO="git+file://${repo}?rev=${revision}"
if [ "$ODYSSEY_CACHE_FLAKE" = . ]; then ODYSSEY_CACHE_FLAKE=$ODYSSEY_CACHE_REPO; fi
# shellcheck disable=SC2016
metadata=$(nix eval --impure --raw --expr '
  let
    inherit (builtins) attrNames concatMap concatStringsSep currentSystem filter getAttr getEnv getFlake hasAttr map;
    source = getFlake (getEnv "ODYSSEY_CACHE_FLAKE");
    current = getFlake (getEnv "ODYSSEY_CACHE_REPO");
    exported = source.legacyPackages.${currentSystem}.publicCache or (source.publicCache or null);
    allowlist = current.legacyPackages.${currentSystem}.publicCache;
    packages = source.packages.${currentSystem} or {};
    checks = source.checks.${currentSystem} or {};
    legacy = name:
      if hasAttr name packages then getAttr name packages
      else if hasAttr name checks then getAttr name checks
      else null;
    entries = policy:
      let
        selected = if exported != null then exported else allowlist;
        names = attrNames (selected.${policy} or {});
        drvFor = name: if exported != null then getAttr name (getAttr policy exported) else legacy name;
      in map (name:
        let drv = drvFor name; in concatStringsSep " "
          ([ policy name drv.drvPath (concatStringsSep "," drv.outputs) ])
      ) (filter (name: drvFor name != null) names);
  in concatStringsSep "\n" ([ "private-source ${source.inputs.odyssey-cv.outPath}" ] ++ concatMap entries [ "closures" "private-closures" "outputs" ])
')
while read -r policy name planned_drv output_names; do
  if [ "$policy" = private-source ]; then
    printf '%s %s\n' "$policy" "$name"
    continue
  fi
  resolved_outputs=
  IFS=, read -ra outputs <<<"$output_names"
  for output in "${outputs[@]}"; do
    output_path=$(nix path-info "${planned_drv}^${output}" 2>/dev/null) || {
      resolved_outputs=$(nix-store --query --outputs "$planned_drv" 2>/dev/null) || resolved_outputs=
      break
    }
    resolved_outputs="$resolved_outputs $output_path"
  done
  if [ -n "$resolved_outputs" ]; then
    printf '%s %s%s\n' "$policy" "$name" "$(printf ' %s' "$planned_drv" $resolved_outputs)"
  fi
done <<<"$metadata"
