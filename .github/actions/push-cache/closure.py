"""Resolve build closure paths without one Nix process per generated derivation."""

import subprocess
import sys
from collections.abc import Iterable, Iterator
from itertools import batched


def requisites(paths: Iterable[str]) -> set[str]:
    return {
        path
        for batch in batched(sorted(set(paths)), 256)
        for path in subprocess.check_output(
            ["nix-store", "--query", "--requisites", "--include-outputs", *batch],
            text=True,
        ).split()
    }


def generated_outputs(producers: tuple[str, ...]) -> Iterator[str]:
    result = subprocess.run(
        ["nix", "path-info", "--stdin"],
        input="".join(f"{producer}^out\n" for producer in producers),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        check=False,
    )
    if result.returncode == 0:
        yield from result.stdout.split()
    elif len(producers) > 1:
        # Nix can fail a batch after printing partial results. Retry subsets to retain every valid producer.
        split = len(producers) // 2
        yield from generated_outputs(producers[:split])
        yield from generated_outputs(producers[split:])


def build_closure(derivations: Iterable[str]) -> set[str]:
    """Include generated derivations and their outputs, which --include-outputs omits."""
    paths = requisites(derivations)
    generated = {
        path
        for batch in batched(sorted(p for p in paths if p.endswith(".drv.drv")), 256)
        for path in generated_outputs(batch)
    }
    return paths | requisites(generated)


if __name__ == "__main__":
    print(*sorted(build_closure(sys.stdin.read().split())), sep="\n")
