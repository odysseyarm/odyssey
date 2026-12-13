"""Print one version's section of a Keep a Changelog file.

Usage: release-notes.py CHANGELOG.md VERSION
VERSION "Unreleased" prints the pending section and may be empty; a released
version must have a nonempty section, so a release cannot ship without notes.
"""

import sys
from pathlib import Path


def section(text: str, version: str) -> str | None:
    lines = text.splitlines()
    for start, line in enumerate(lines):
        if line.startswith("## ") and line[3:].split(" - ")[0].strip() == version:
            end = next(
                (i for i in range(start + 1, len(lines)) if lines[i].startswith("## ")),
                len(lines),
            )
            return "\n".join(lines[start + 1 : end]).strip()
    return None


def main() -> int:
    path, version = sys.argv[1], sys.argv[2]
    body = section(Path(path).read_text(encoding="utf-8"), version)
    if body is None:
        print(f"{path} has no section for {version}", file=sys.stderr)
        return 1
    if not body and version != "Unreleased":
        print(f"{path} section {version} is empty", file=sys.stderr)
        return 1
    print(body)
    return 0


if __name__ == "__main__":
    assert (
        section("## Unreleased - ReleaseDate\n\n## 1.0.0 - 2026-01-01\n- a\n", "1.0.0")
        == "- a"
    )
    assert (
        section("## Unreleased - ReleaseDate\n- b\n## 1.0.0\n", "Unreleased") == "- b"
    )
    assert section("## 1.0.1\n", "1.0.0") is None
    sys.exit(main())
