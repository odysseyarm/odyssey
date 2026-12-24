#!/usr/bin/env bash
set -euo pipefail
selector=$(realpath "$(dirname "$0")/paths.sh")
# The fixture's builder has to be a store path. A runner's /usr/bin/bash is not one.
repo=$(realpath "$(dirname "$0")/../../..")
shell=$(nix build --no-link --print-out-paths --inputs-from "$repo" nixpkgs#bash.out)/bin/bash
work=$(mktemp -d)
# Store directories are read-only, so rm alone cannot empty the isolated store.
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
cd "$work"
mkdir source
printf 'fn private_fixture() { let secret = 73; }\n' >source/private.rs
private=$(nix-store --add source)
hash=$(nix hash path source)
jq -n --arg hash "$hash" '{root:"root",nodes:{root:{inputs:{"odyssey-cv":"private"}},private:{locked:{narHash:$hash}}}}' >flake.lock
cat >fixture.nix <<'NIX'
{ shell, private }:
let
  mk = name: attrs: builtins.derivation ({
    inherit name;
    system = builtins.currentSystem;
    builder = builtins.storePath shell;
    args = [ "-c" "printf '%s' fixture > $out" ];
  } // attrs);
  ca = name: attrs: mk name ({ __contentAddressed = true; } // attrs);
  dependency = mk "cache-build-only" {};
in rec {
  public = mk "cache-public-output" { buildOnly = dependency; };
  unbuilt = mk "cache-never-built" { buildOnly = dependency; };
  privateBuild = mk "cache-private-build" { source = builtins.storePath private; };
  privateRuntime = mk "cache-private-runtime" {
    source = builtins.storePath private;
    args = [ "-c" "printf '%s' \"$source\" > $out" ];
  };
  privateConsumer = mk "cache-private-consumer" {
    library = mk "cache-private-build" { source = builtins.storePath private; };
    args = [ "-c" "printf '%s' \"$library\" > $out" ];
  };
  wrapper = ca "cache-wrapper" {
    outputs = [ "out" "safe" ];
    tool = mk "microsoft-fxc-0.0.0" {};
    args = [ "-c" "printf '%s' \"$tool\" > $out; printf safe > $safe" ];
  };
  dynamicInner = mk "cache-dynamic-inner" {};
  dynamicProducer = builtins.derivation {
    name = "cache-dynamic-inner.drv";
    system = builtins.currentSystem;
    builder = builtins.storePath shell;
    args = [ "-c" "IFS= read -r contents < \"$drv\" || :; printf '%s' \"$contents\" > $out" ];
    drv = dynamicInner.drvPath;
    outputHashMode = "text";
    outputHashAlgo = "sha256";
    __contentAddressed = true;
  };
  dynamicPublic = mk "cache-dynamic-wrapper" {
    inner = builtins.outputOf dynamicProducer.outPath "out";
    args = [ "-c" "printf '%s' \"$inner\" > $out" ];
  };
  caPrivate = ca "cache-ca-private" { source = builtins.storePath private; };
  fetched = mk "cache-fetched" {
    outputHashAlgo = "sha256";
    outputHashMode = "flat";
    outputHash = builtins.hashString "sha256" "fixture";
  };
  fetchedConsumer = mk "cache-fetched-consumer" { buildOnly = fetched; };
}
NIX
public_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A public)
private_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A privateBuild)
runtime_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A privateRuntime)
public=$(nix-store --realise "$public_drv")
runtime=$(nix-store --realise "$runtime_drv")
dependency=$(nix-store --query --binding buildOnly "$public_drv")
dynamic_wrapper_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A dynamicPublic)
dynamic_producer_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A dynamicProducer)
ca_private_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A caPrivate)
dynamic_wrapper=$(nix-store --realise "$dynamic_wrapper_drv")
dynamic_public=$dynamic_wrapper
dynamic_stage=$(nix path-info "${dynamic_producer_drv}^out")
ca_private=$(nix-store --realise "$ca_private_drv")
if nix-store --query --outputs "$dynamic_wrapper_drv" >/dev/null 2>&1; then
  echo 'Dynamic fixture unexpectedly exposes floating output through nix-store query' >&2
  exit 1
fi
test "$(nix path-info "${dynamic_wrapper_drv}^out")" = "$dynamic_public"
nix-store --check-validity "$(<"$dynamic_wrapper")"
PATHS="$public" PUBLIC_BUILDS='' bash "$selector" >runtime-paths
if grep -qxF "$dependency" runtime-paths; then
  echo 'Build-only output leaked into runtime closure' >&2
  exit 1
fi
PATHS='' PUBLIC_BUILDS="$public_drv" bash "$selector" >build-paths
grep -qxF "$public" build-paths
grep -qxF "$dependency" build-paths
if PATHS="$runtime" PUBLIC_BUILDS='' bash "$selector"; then
  echo 'Private runtime closure accepted' >&2
  exit 1
fi
private_build=$(nix-store --realise "$private_drv")
if PATHS='' PUBLIC_BUILDS="$private_drv" bash "$selector"; then
  echo 'Private build accepted as public' >&2
  exit 1
fi
PRIVATE_SELECTION=private-build-paths PRIVATE_BUILDS="$private_drv" PATHS='' PUBLIC_BUILDS='' bash "$selector" >private-build-public
if grep -qxF -e "$private" -e "$private_build" -e "$private_drv" private-build-public; then
  echo 'Build closure derived from private source selected for public upload' >&2
  exit 1
fi
grep -qxF "$private" private-build-paths
grep -qxF "$private_build" private-build-paths
if PRIVATE_BUILDS="$public_drv" PATHS="$public" PUBLIC_BUILDS='' bash "$selector"; then
  echo 'Explicit private output also accepted as public' >&2
  exit 1
fi
consumer_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A privateConsumer)
consumer=$(nix-store --realise "$consumer_drv")
if PRIVATE_BUILDS="$private_drv" PATHS="$consumer" PUBLIC_BUILDS='' bash "$selector"; then
  echo 'Runtime reference to private output accepted publicly' >&2
  exit 1
fi
PRIVATE_SELECTION=mixed-private PRIVATE_BUILDS="$private_drv" PATHS='' PUBLIC_BUILDS="$public_drv" bash "$selector" >mixed-public
grep -qxF "$public" mixed-public
grep -qxF "$private_build" mixed-private
if PATHS='' PUBLIC_BUILDS='' bash "$selector"; then
  echo 'Empty cache selection accepted' >&2
  exit 1
fi
PATHS='' PUBLIC_BUILDS="$public_drv" PRIVATE_BUILDS='' bash "$selector" >build-paths
nix copy --no-recursive --to "file://$work/cache" --stdin <build-paths
# shellcheck disable=SC2046
PUBLIC_SELECTION="$work/public-installables" PRIVATE_SELECTION="$work/private-paths" PRIVATE_INSTALLABLE_SELECTION="$work/private-installables" \
  PATHS='' PUBLIC_BUILDS="$dynamic_wrapper_drv" PRIVATE_BUILDS="$ca_private_drv" bash "$selector" >build-paths
grep -qxF "$dynamic_public" build-paths
grep -qxF "$ca_private" "$work/private-paths"
consumer_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A fetchedConsumer)
fetched_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A fetched)
nix-store --realise "$consumer_drv" >/dev/null
PRIVATE_SELECTION=fetched-paths PRIVATE_INSTALLABLE_SELECTION=fetched-installables \
  PATHS='' PUBLIC_BUILDS='' PRIVATE_BUILDS="$consumer_drv" bash "$selector" >/dev/null
grep -qxF "$(nix-store --query --outputs "$fetched_drv")" fetched-paths
grep -qxF "$fetched_drv^*" fetched-installables
failing_nix=$work/failing-nix
mkdir -p "$failing_nix"
real_nix=$(command -v nix)
# shellcheck disable=SC2016
printf '#!/bin/sh\nif [ "$1 $2" = "derivation show" ]; then exit 1; fi\nexec %s "$@"\n' "$real_nix" >"$failing_nix/nix"
chmod +x "$failing_nix/nix"
if PATH="$failing_nix:$PATH" PRIVATE_INSTALLABLE_SELECTION="$work/failed-installables" \
  PATHS='' PUBLIC_BUILDS='' PRIVATE_BUILDS="$ca_private_drv" bash "$selector" >/dev/null 2>&1; then
  echo 'A failed derivation read must stop the selection instead of selecting nothing' >&2
  exit 1
fi
for reference in $(nix-store --query --references "$dynamic_stage"); do
  grep -qxF "$reference" build-paths || {
    echo "Generated derivation reference missing: $reference" >&2
    exit 1
  }
done
# shellcheck disable=SC2046
nix copy --no-recursive --to "file://$work/cache" $(cat build-paths)
nix copy --no-recursive --to "file://$work/cache" --stdin <"$work/public-installables"
nix copy --no-recursive --to "file://$work/private-cache" --stdin <"$work/private-paths"
nix copy --no-recursive --to "file://$work/private-cache" --stdin <"$work/private-installables"
store_hash=${dynamic_public#/nix/store/}
test -s "cache/${store_hash%%-*}.narinfo"
python3 - "$work/cache" "$work/private-cache" "$dynamic_public" "$dynamic_stage" "$ca_private" <<'PY'
import json
from pathlib import Path
import sys

public_cache, private_cache, public, stage, private = map(Path, sys.argv[1:])
public_records = [json.loads(path.read_text()) for path in (public_cache / "build-trace-v2").glob("*/*.doi")]
private_records = [json.loads(path.read_text()) for path in (private_cache / "build-trace-v2").glob("*/*.doi")]
assert any(Path(record["outPath"]).name == stage.name for record in public_records)
assert any(Path(record["outPath"]).name == private.name for record in private_records)
assert all(Path(record["outPath"]).name != private.name for record in public_records)
PY
isolated="local?root=$work/isolated"
nix copy --no-check-sigs --from "file://$work/cache" --to "$isolated" "$public"
if NIX_REMOTE="$isolated" nix-store --check-validity "$public_drv" 2>/dev/null; then
  echo 'Isolated output copy unexpectedly includes its derivation' >&2
  exit 1
fi
NIX_REMOTE="$isolated" PATHS="$public" PUBLIC_BUILDS='' bash "$selector" >isolated-paths
grep -qxF "$public" isolated-paths
# A release uploads the layers it built and skips the ones it copied from a cache.
layers=$(dirname "$selector")/build-layers.sh
RUNNER_TEMP=$work GITHUB_OUTPUT=$work/built-layers bash "$layers" "$public_drv^*"
grep -qxF "built=$public_drv" built-layers
nix copy --no-check-sigs --to "$isolated" --derivation "$public_drv"
NIX_REMOTE="$isolated" RUNNER_TEMP=$work GITHUB_OUTPUT=$work/copied-layers bash "$layers" "$public_drv^*"
grep -qxF 'built=' copied-layers
wrapper_drv=$(nix-instantiate fixture.nix --argstr shell "$shell" --argstr private "$private" -A wrapper)
nix-store --realise "$wrapper_drv" >/dev/null
wrapper=$(nix path-info "$wrapper_drv^out")
safe=$(nix path-info "$wrapper_drv^safe")
microsoft=$(nix-store --query --references "$wrapper")
PATHS="$wrapper $public" PUBLIC_BUILDS='' PRIVATE_BUILDS='' PRIVATE_SELECTION=private-paths \
  bash "$selector" >wrapper-public
grep -qxF "$public" wrapper-public
test ! -s private-paths
PRIVATE_SELECTION=private-paths PRIVATE_INSTALLABLE_SELECTION=private-installables \
  PATHS='' PUBLIC_BUILDS='' PRIVATE_BUILDS="$wrapper_drv" bash "$selector" >wrapper-private
test ! -s wrapper-private
grep -qxF "$safe" private-paths
if grep -qxF -e "$wrapper" -e "$microsoft" wrapper-public private-paths ||
  grep -qxF "$wrapper_drv^*" private-installables; then
  echo 'Microsoft input or its referrer selected for upload' >&2
  exit 1
fi
python3 "$repo/.github/actions/push-cache/upload_test.py"
python3 "$repo/.github/actions/push-cache/revision_gate_test.py" "$shell" "$private"
printf 'Cache self-check passed: closures and content-addressed realisations copied into separate caches; private sources and Microsoft inputs protected.\n'
