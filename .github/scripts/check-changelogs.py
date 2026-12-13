"""Warn when a pull request changes a released component without its changelog.

Usage: check-changelogs.py BASE HEAD
Each tracked CHANGELOG.md with a `<!-- next-header -->` marker names a released
component in its directory. Warnings use GitHub annotations and never fail.
"""

import subprocess
import sys
from pathlib import Path, PurePosixPath


def git_lines(*args: str) -> list[str]:
    output = subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout
    return [line for line in output.splitlines() if line]


def missing(changed: list[str], components: list[str]) -> list[str]:
    changed_set = set(changed)
    return [
        component
        for component in components
        if any(path.startswith(f"{component}/") for path in changed_set)
        and f"{component}/CHANGELOG.md" not in changed_set
    ]


def main() -> int:
    base, head = sys.argv[1], sys.argv[2]
    # shortcut: shared crates and memory maps are not attributed; derive closures from xtask if they need warnings.
    components = sorted(
        str(PurePosixPath(path).parent)
        for path in git_lines("ls-files", "*/CHANGELOG.md")
        if "<!-- next-header -->" in Path(path).read_text(encoding="utf-8")
    )
    changed = git_lines("diff", "--name-only", f"{base}...{head}")
    for component in missing(changed, components):
        print(
            f"::warning file={component}/CHANGELOG.md::"
            f"{component} changed without an Unreleased changelog entry"
        )
    return 0


if __name__ == "__main__":
    assert missing(["a/src.rs", "b/CHANGELOG.md", "b/src.rs"], ["a", "b", "c"]) == ["a"]
    sys.exit(main())
