#!/usr/bin/env bash
# Looks up every lock file in the RustSec database. Run it from the root of the repository, with
# cargo-audit in PATH. Arguments go to `cargo audit`.
set -uo pipefail

failed=()
while read -r lock; do
  echo "== $lock"
  # cargo-audit reads its exceptions from .cargo/audit.toml in the current directory.
  if [[ $lock == firmware/* ]]; then
    (cd firmware && cargo-audit audit "$@" --file "${lock#firmware/}")
  else
    cargo-audit audit "$@" --file "$lock"
  fi || failed+=("$lock")
done < <(git ls-files 'Cargo.lock' '**/Cargo.lock')

if ((${#failed[@]})); then
  printf 'Known problems in: %s\n' "${failed[*]}" >&2
  exit 1
fi
