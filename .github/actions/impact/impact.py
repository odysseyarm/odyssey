#!/usr/bin/env python3
"""Decide which CI suites a change can affect, as `suite=true|false` lines, and which jobs Host CI
needs for them.

Pull requests, merge groups and manual runs on a feature branch compare against
their base. A push to the default branch compares against the last commit there
that the same workflow passed on, so a failed or replaced run leaves its changes
to the next one. Every other event runs every suite, as does any failure here: a
selector that guesses wrong must cost time, never coverage.

A suite is affected by the Cargo path-dependency closure of its crates plus the
non-Cargo inputs listed in `build_rules`. Cargo.lock files are listed by hand
because the SDK workspaces carry their own and ignore the root one.

The flow: `load_graph` reads every tracked Cargo.toml into a path-dependency
graph, `build_rules` turns it into one `Rule` per suite, `affected` matches the
changed files against the rules, and `render` prints the flags the workflows
read (`steps.impact.outputs.<suite>`). `select` wraps those steps and falls back
to running everything.
"""

from __future__ import annotations

import json
import os
import posixpath
import subprocess
import sys
import tomllib
from collections.abc import Callable
from dataclasses import dataclass
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Any

SUITES = (
    "host",
    "xtask",
    "protocols",
    "proofs",
    "cache",
    "tracking",
    "ffi",
    "uniffi",
    "format",
    "python",
    "desktop",
    "desktop_build",
)

DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")

# Anything that changes every build: toolchain, Nix source filter, shared Nix
# code, Cargo configuration and this selector.
EVERYWHERE = (
    "rust-toolchain.toml",
    "flake.nix",
    "flake.lock",
    ".cargo",
    ".config/nextest.toml",
    "nix/common.nix",
    "nix/default.nix",
    "nix/firmware-git-hashes.json",
    "nix/pkgs",
    "nix/vendor.nix",
    ".github/actions/setup-nix",
    ".github/actions/impact",
)

# The Nix code behind the host and xtask builds, and behind the firmware builds. A rule needs
# the files its Nix code imports too; test_impact.py follows the imports to check that.
HOST_NIX = (
    "nix/drowse.nix",
    "nix/host-overrides.nix",
    "nix/host.nix",
    "nix/native.nix",
    "nix/nextest.nix",
)
FIRMWARE_NIX = ("nix/firmware.nix", "nix/sysroot.nix")
# The Nix code behind Desktop's Windows program and the one in the AppImage.
DESKTOP_NIX = (
    "nix/appimage",
    "nix/appimage.nix",
    "nix/desktop-deps.nix",
    "nix/desktop-windows.nix",
    "nix/native.nix",
    "nix/sdk.nix",
    "nix/tools.nix",
    "nix/xwin.nix",
)

# Files the host and tracking builds read without a Cargo dependency on them:
# the memory maps embedded by odyssey-hub-server, and helper tools.
HOST_DATA = (
    "firmware/memory",
    "firmware/dongle-fw/memory-dongle.kdl",
    "tools",
)

# Prose no build, test or lint reads: the website docs, the specs, and
# changelogs (release tooling reads them only when cutting a release).
# Rust crates that embed a README keep running, so other Markdown is not listed.
PROSE = ("docs", "spec")


def prose(path: str) -> bool:
    return posixpath.basename(path) == "CHANGELOG.md" or any(
        inside(path, directory) for directory in PROSE
    )


@dataclass
class Rule:
    """What makes one suite run.

    A changed path runs the suite if it is inside any of `paths` (or `EVERYWHERE`)
    and not inside `skip`, or if `match` accepts it.
    """

    paths: list[str]
    skip: tuple[str, ...] = ()
    match: Callable[[str], bool] | None = None


def inside(path: str, prefix: str) -> bool:
    """Whether `path` is `prefix` or lies below it (whole path components only)."""
    prefix = prefix.rstrip("/")
    return path == prefix or path.startswith(prefix + "/")


def dependency_paths(
    directory: str, data: dict[str, Any], shared: dict[str, str]
) -> set[str]:
    """Directories a manifest depends on by path, directly or through `workspace = true`."""
    tables = [data.get(key, {}) for key in DEPENDENCY_TABLES]
    for target in data.get("target", {}).values():
        tables.extend(target.get(key, {}) for key in DEPENDENCY_TABLES)
    tables.extend(data.get("patch", {}).values())
    found = set()
    for table in tables:
        for name, dependency in table.items():
            if not isinstance(dependency, dict):
                continue
            if "path" in dependency:
                found.add(
                    posixpath.normpath(posixpath.join(directory, dependency["path"]))
                )
            elif dependency.get("workspace") and name in shared:
                found.add(posixpath.normpath(shared[name]))
    return found


def load_graph(
    root: Path, manifests: list[str]
) -> tuple[dict[str, set[str]], dict[str, Any]]:
    """Path-dependency graph of the manifests, keyed by crate directory.

    Edges to directories that are not in `manifests` are dropped. Also returns the
    root manifest's `[workspace]` table. The root manifest itself is not a node.
    """
    parsed = {
        posixpath.dirname(manifest) or ".": tomllib.loads(
            (root / manifest).read_text(encoding="utf-8-sig")
        )
        for manifest in manifests
    }
    workspace = parsed.get(".", {}).get("workspace", {})
    shared = {
        name: dependency["path"]
        for name, dependency in workspace.get("dependencies", {}).items()
        if isinstance(dependency, dict) and "path" in dependency
    }
    graph = {
        directory: dependency_paths(directory, data, shared)
        for directory, data in parsed.items()
        if directory != "."
    }
    return {
        d: {e for e in edges if e in graph} for d, edges in graph.items()
    }, workspace


def closure(graph: dict[str, set[str]], roots: list[str]) -> list[str]:
    """The roots plus everything they depend on, sorted.

    Raises LookupError for a root with no manifest, so a renamed crate fails the
    selector (which then runs everything) instead of silently dropping a suite's inputs.
    """
    missing = [root for root in roots if root not in graph]
    if missing:
        raise LookupError(f"no Cargo manifest in {missing}")
    seen: set[str] = set()
    todo = list(roots)
    while todo:
        directory = todo.pop()
        if directory not in seen:
            seen.add(directory)
            todo.extend(graph[directory])
    return sorted(seen)


def build_rules(
    graph: dict[str, set[str]], workspace: dict[str, Any]
) -> dict[str, Rule]:
    members = [
        directory
        for directory in graph
        if any(
            fnmatchcase(directory, pattern) for pattern in workspace.get("members", [])
        )
        and not any(
            inside(directory, excluded) for excluded in workspace.get("exclude", [])
        )
    ]
    if not members:
        raise LookupError("the root workspace lists no members")
    workflow = ".github/workflows/"

    def sdk(name: str) -> Rule:
        directory = f"sdk/{name}"
        return Rule(
            closure(graph, [directory])
            + [
                "Cargo.toml",
                "clippy.toml",
                "LICENSE",
                "nix/sdk.nix",
                "nix/xwin.nix",
                ".github/actions/push-cache",
            ],
            skip=(f"{directory}/Cross.toml",),
        )

    ffi, uniffi = sdk("odyssey-hub-client-ffi"), sdk("odyssey-hub-client-uniffi")
    ffi.paths += [
        f"{workflow}ffi-build.yml",
        f"{workflow}ffi-ci.yml",
        # Its tests compare the calls of both SDKs.
        "sdk/odyssey-hub-client-uniffi/src",
    ]
    uniffi.paths += [
        f"{workflow}uniffi-build.yml",
        f"{workflow}uniffi-ci.yml",
        "docs/sdk/quickstart.md",
    ]

    def cargo_file(path: str) -> bool:
        return posixpath.basename(path) in ("Cargo.toml", "Cargo.lock")

    def formatted(path: str) -> bool:
        # The languages treefmt.nix formats; keep in step with that file.
        return path.endswith((".rs", ".nix", ".py", ".pyi", ".sh", ".bash", ".envrc"))

    return {
        "host": Rule(
            closure(graph, members)
            + [
                *HOST_DATA,
                *HOST_NIX,
                "Cargo.toml",
                "Cargo.lock",
                "clippy.toml",
                f"{workflow}host-ci.yml",
            ]
        ),
        "protocols": Rule(
            closure(graph, ["crates/odyssey-protocol", "firmware/ble-sim"])
            + [
                *HOST_NIX,
                *FIRMWARE_NIX,
                "firmware/better-ota",
                "firmware/ota-channel",
                "firmware/dongle-link",
                "firmware/donger-common",
                "firmware/hci-commands",
                "firmware/paj7025",
                "firmware/pag7665qn",
                "firmware/report-queue",
                "firmware/firmware-image",
                "firmware/lite1-boot",
                # The marker board's build script reads its memory map.
                "firmware/memory",
                "Cargo.toml",
                "Cargo.lock",
                "clippy.toml",
                f"{workflow}host-ci.yml",
            ]
        ),
        "tracking": Rule(
            closure(graph, ["crates/odyssey-hub-server", "crates/odyssey-sim"])
            + [
                *HOST_DATA,
                *HOST_NIX,
                "Cargo.toml",
                "Cargo.lock",
                f"{workflow}tracking-regression.yml",
            ]
        ),
        # The repository tests read firmware and SDK manifests directly, so any
        # Cargo manifest or lock file counts.
        "xtask": Rule(
            closure(graph, ["crates/xtask"])
            + [
                # The suite also builds the legacy VM images, which come from FIRMWARE_NIX.
                *HOST_NIX,
                *FIRMWARE_NIX,
                "firmware",
                "crates/odyssey-autocalib",
                "crates/odyssey-desktop/orbbec-sdk.json",
                "clippy.toml",
                f"{workflow}host-ci.yml",
            ],
            match=cargo_file,
        ),
        "proofs": Rule(
            closure(graph, ["crates/odyssey-protocol", "crates/odyssey-version"])
            + [
                "Cargo.toml",
                "Cargo.lock",
                "crates/xtask/Cargo.toml",
                "crates/xtask/Cargo.lock",
                "crates/xtask/src/main.rs",
                "crates/odyssey-firmware-manifest",
                "crates/odyssey-tracker-exposure",
                "crates/odyssey-usb-power",
                "firmware/firmware-image",
                "firmware/slot-table",
                f"{workflow}host-ci.yml",
            ]
        ),
        "cache": Rule([".github/actions/push-cache", f"{workflow}host-ci.yml"]),
        "format": Rule(
            ["rustfmt.toml", "treefmt.nix", f"{workflow}fmt.yml"], match=formatted
        ),
        "python": Rule(
            ["mypy.ini", f"{workflow}python-types.yml"],
            match=lambda path: path.endswith(".py"),
        ),
        # `nix eval` of the release targets, which PR CI never builds: a stale
        # firmware hash or lock file fails only after merge otherwise.
        "desktop": Rule(
            [
                "crates",
                "nix",
                "Cargo.toml",
                "Cargo.lock",
                f"{workflow}desktop-eval.yml",
            ],
            match=lambda path: posixpath.basename(path) == "Cargo.lock",
        ),
        # Release builds of Desktop, for changes to what it is built from and how. Changes to
        # its sources are left to `host`, since these builds take much longer.
        "desktop_build": Rule(
            [
                f"{directory}/{file}"
                for directory in closure(graph, ["crates/odyssey-desktop"])
                for file in ("Cargo.toml", "build.rs")
            ]
            + [
                *DESKTOP_NIX,
                "Cargo.toml",
                "Cargo.lock",
                ".github/actions/push-cache",
                f"{workflow}desktop-deps.yml",
                f"{workflow}desktop-eval.yml",
            ]
        ),
        "ffi": ffi,
        "uniffi": uniffi,
    }


def affected(changed: list[str], rules: dict[str, Rule]) -> dict[str, str | None]:
    result: dict[str, str | None] = {}
    for suite, rule in rules.items():
        result[suite] = None
        for path in changed:
            # A rule that lists a document by name tests the programs in it.
            if prose(path) and path not in rule.paths:
                continue
            if any(inside(path, skipped) for skipped in rule.skip):
                continue
            listed = any(inside(path, prefix) for prefix in (*rule.paths, *EVERYWHERE))
            if listed or (rule.match is not None and rule.match(path)):
                result[suite] = path
                break
    return result


def git(*arguments: str) -> str:
    return subprocess.run(
        ["git", *arguments], check=True, capture_output=True, text=True
    ).stdout


def comparison(environment: dict[str, str]) -> tuple[str, str] | None:
    event = environment.get("EVENT", "")
    if event in ("pull_request", "merge_group"):
        return environment["BASE"], environment["HEAD"]
    default = environment.get("DEFAULT_BRANCH", "")
    if event == "push" and default and environment.get("REF_NAME") == default:
        return last_passed(environment), "HEAD"
    if (
        event == "workflow_dispatch"
        and default
        and environment.get("REF_NAME") != default
    ):
        return f"origin/{default}", "HEAD"
    return None


def is_ancestor(commit: str) -> bool:
    """Whether HEAD contains `commit`. A commit that the checkout doesn't have isn't one."""
    return (
        subprocess.run(
            ["git", "merge-base", "--is-ancestor", commit, "HEAD"],
            check=False,
            capture_output=True,
        ).returncode
        == 0
    )


def passed_commits(environment: dict[str, str]) -> list[str]:
    """Commits of the default branch that this workflow passed on, newest first."""
    repository = environment["GITHUB_REPOSITORY"]
    # "owner/repo/.github/workflows/host-ci.yml@refs/heads/master"
    workflow = posixpath.basename(environment["GITHUB_WORKFLOW_REF"].split("@")[0])
    runs = subprocess.run(
        [
            "gh",
            "api",
            f"repos/{repository}/actions/workflows/{workflow}/runs"
            f"?branch={environment['DEFAULT_BRANCH']}&event=push&status=success&per_page=50",
        ],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return [run["head_sha"] for run in json.loads(runs)["workflow_runs"]]


def last_passed(environment: dict[str, str]) -> str:
    for commit in passed_commits(environment):
        if is_ancestor(commit):
            return commit
    raise LookupError("no earlier commit passed this workflow")


def changed_files(base: str, head: str) -> list[str]:
    listing = git("diff", "--name-only", "--no-renames", "-z", f"{base}...{head}")
    return [path for path in listing.split("\0") if path]


def select(environment: dict[str, str]) -> tuple[dict[str, str | None], str]:
    everything: dict[str, str | None] = {suite: "run everything" for suite in SUITES}
    try:
        compared = comparison(environment)
        if compared is None:
            return everything, f"{environment.get('EVENT', 'unknown')} runs every suite"
        manifests = [
            p for p in git("ls-files", "-z", "--", "*Cargo.toml").split("\0") if p
        ]
        graph, workspace = load_graph(Path("."), manifests)
        changed = changed_files(*compared)
        return affected(
            changed, build_rules(graph, workspace)
        ), f"{len(changed)} changed files since {compared[0][:12]}"
    except Exception as error:  # noqa: BLE001 - a selector failure must never skip tests
        return (
            everything,
            f"selection failed ({type(error).__name__}: {error}); running every suite",
        )


def render(result: dict[str, str | None]) -> dict[str, bool]:
    """Whether each suite runs."""
    return {suite: result[suite] is not None for suite in SUITES}


def host_jobs(flags: dict[str, bool]) -> list[dict[str, str]]:
    """The matrix of Host CI: the jobs of `host_jobs.toml` with what the selected suites build."""
    parts = tomllib.loads((Path(__file__).parent / "host_jobs.toml").read_text())
    jobs: dict[str, dict[str, list[str]]] = {}
    for part in parts["part"]:
        if flags[part["suite"]]:
            job = jobs.setdefault(
                part["job"],
                {"suites": [], "first": [], "builds": [], "proofs": [], "cache": []},
            )
            job["suites"].append(part["suite"])
            for kind in ("first", "builds", "proofs", "cache"):
                job[kind] += [f".#{output}" for output in part.get(kind, [])]
    return [
        {"job": name, **{kind: " ".join(values) for kind, values in job.items()}}
        for name, job in jobs.items()
    ]


def main() -> None:
    result, note = select(dict(os.environ))
    flags = render(result)
    for name, value in flags.items():
        print(f"{name}={'true' if value else 'false'}")
    print(f"host_jobs={json.dumps(host_jobs(flags))}")
    lines = [f"Suite selection: {note}"]
    lines += [f"- {suite}: {result[suite] or 'skipped'}" for suite in SUITES]
    print("\n".join(lines), file=sys.stderr)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
