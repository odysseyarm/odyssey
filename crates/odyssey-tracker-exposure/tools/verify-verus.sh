#!/bin/sh
set -eu

command -v verus >/dev/null 2>&1 || {
  printf '%s\n' 'error: verus not found on PATH' >&2
  exit 127
}

grep -Eq '^mod proofs;' src/lib.rs || {
  printf '%s\n' 'error: src/lib.rs has no proofs to verify' >&2
  exit 1
}

exec verus --crate-type=lib --edition=2024 src/lib.rs --no-external-by-default --no-cheating --triggers-mode silent
