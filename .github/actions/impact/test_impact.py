"""Tests for impact.py: which suites a set of changed paths selects.

Run with `python3 -m unittest discover -s .github/actions/impact`.
"""

import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import impact

PUSH = {"EVENT": "push", "REF_NAME": "master", "DEFAULT_BRANCH": "master"}

# A miniature workspace: protocol <- protocol-macros, hub-server through
# `workspace = true`, an excluded SDK that reaches protocol through a target
# table, and a second SDK with its own `[workspace]`.
MANIFESTS = {
    "Cargo.toml": """
[workspace]
members = ["crates/*"]
exclude = ["sdk/odyssey-hub-client-ffi", "sdk/odyssey-hub-client-uniffi", "crates/xtask"]
[workspace.dependencies]
odyssey-protocol = { path = "crates/odyssey-protocol" }
""",
    "crates/odyssey-protocol/Cargo.toml": """
[package]
name='p'
[dependencies]
odyssey-protocol-macros = { path = "../odyssey-protocol-macros" }
""",
    "crates/odyssey-protocol-macros/Cargo.toml": "[package]\nname='m'\n",
    "crates/odyssey-version/Cargo.toml": "[package]\nname='v'\n",
    "crates/odyssey-desktop/Cargo.toml": """
[package]
name='d'
[dependencies]
odyssey-hub-server = { path = "../odyssey-hub-server" }
""",
    "crates/odyssey-sim/Cargo.toml": "[package]\nname='s'\n",
    "crates/odyssey-hub-server/Cargo.toml": """
[package]
name='h'
[dependencies]
odyssey-protocol = { workspace = true }
""",
    "crates/xtask/Cargo.toml": "[package]\nname='x'\n",
    "sdk/odyssey-hub-client-ffi/Cargo.toml": """
[package]
name='f'
[target.'cfg(windows)'.dependencies.odyssey-protocol]
path = "../../crates/odyssey-protocol"
""",
    "sdk/odyssey-hub-client-uniffi/Cargo.toml": "[package]\nname='u'\n[workspace]\n",
    "firmware/ble-sim/Cargo.toml": """
[package]
name='b'
[dependencies]
marker-control-board = { path = "../marker-control-board" }
""",
    "firmware/marker-control-board/Cargo.toml": "[package]\nname='c'\n",
}


ROOT = Path(__file__).parents[3]

# `./file` and `${./.}/file`: how the Nix code names a file it imports or reads.
NIX_REFERENCE = re.compile(r"(?:\$\{\./\.\}|(?<![\w.])\.)/([\w./-]+)")

# Nix files that only the desktop packages and developer tools use. Pull requests evaluate those packages, and
# the merge queue builds only some of them, so no suite but `desktop` has to cover these files.
DESKTOP_NIX = {
    "nix/appimage.nix",
    "nix/desktop-deps.nix",
    "nix/desktop-nixos.nix",
    "nix/desktop-windows.nix",
    "nix/tools-linux.nix",
}


def nix_references(path: str) -> set[str]:
    """Repository files that the Nix file `path` imports or reads from its own directory."""
    lines = (ROOT / path).read_text(encoding="utf-8").splitlines()
    code = "\n".join(line for line in lines if not line.lstrip().startswith("#"))
    found = set()
    for name in NIX_REFERENCE.findall(code):
        target = (ROOT / path).parent / name
        if target.is_dir():
            target /= "default.nix"
        # Build scripts inside a Nix file name files of their own build directory.
        if target.is_file():
            found.add(target.relative_to(ROOT).as_posix())
    return found


def nix_import_graph() -> dict[str, set[str]]:
    """Every Nix file that flake.nix reaches, with the files each one references."""
    graph: dict[str, set[str]] = {}
    todo = ["flake.nix"]
    while todo:
        path = todo.pop()
        if path not in graph:
            graph[path] = nix_references(path) if path.endswith(".nix") else set()
            todo.extend(graph[path])
    return graph


def select(*changed: str) -> set[str]:
    """Suites that `changed` would run against the MANIFESTS workspace."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for name, text in MANIFESTS.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        graph, workspace = impact.load_graph(root, list(MANIFESTS))
        result = impact.affected(list(changed), impact.build_rules(graph, workspace))
    return {suite for suite, reason in result.items() if reason}


def playground_paths() -> list[str]:
    """What runs the Playground's workflow. It has no suite here, so it lists its paths by hand."""
    workflow = (ROOT / ".github/workflows/playground.yml").read_text()
    return [
        path.removesuffix("/**")
        for path in re.findall(r"^      - (\S+)$", workflow, re.M)
    ]


class SelectionTests(unittest.TestCase):
    def test_documentation_affects_nothing(self) -> None:
        self.assertEqual(select("docs/index.md", "README.md"), set())

    def test_changelogs_and_specs_affect_nothing(self) -> None:
        for path in (
            "crates/odyssey-desktop/CHANGELOG.md",
            "firmware/lite1/CHANGELOG.md",
            "sdk/odyssey-hub-client-ffi/CHANGELOG.md",
            "sdk/odyssey-hub-client-uniffi/CHANGELOG.md",
            "docs/development/protocol.md",
            "spec/roadmap.md",
        ):
            with self.subTest(path=path):
                self.assertEqual(select(path), set())

    def test_prose_does_not_hide_a_code_change_in_the_same_diff(self) -> None:
        self.assertIn("host", select("docs/a.md", "crates/odyssey-sim/src/model.rs"))

    def test_other_markdown_and_docs_lookalikes_still_run(self) -> None:
        self.assertIn("host", select("crates/odyssey-sim/README.md"))
        self.assertIn("host", select("crates/odyssey-sim/docs/a.rs"))
        self.assertIn("xtask", select("firmware/better-dfu/README.md"))

    def test_desktop_evaluation_runs_for_lock_nix_and_crate_changes(self) -> None:
        for path in (
            "Cargo.lock",
            "Cargo.toml",
            "firmware/lite1/Cargo.lock",
            "nix/firmware-git-hashes.json",
            "nix/desktop-nixos.nix",
            "crates/odyssey-desktop/src/main.rs",
            "flake.lock",
            ".github/workflows/desktop-eval.yml",
        ):
            with self.subTest(path=path):
                self.assertIn("desktop", select(path))

    def test_desktop_evaluation_skips_unrelated_changes(self) -> None:
        for path in (
            "docs/a.md",
            "crates/odyssey-desktop/CHANGELOG.md",
            "sdk/odyssey-hub-client-ffi/src/lib.rs",
            "firmware/x/src/main.rs",
        ):
            with self.subTest(path=path):
                self.assertNotIn("desktop", select(path))

    def test_desktop_is_built_for_changes_to_its_dependencies_and_build(self) -> None:
        for path in (
            "Cargo.lock",
            "Cargo.toml",
            "crates/odyssey-desktop/Cargo.toml",
            "crates/odyssey-desktop/build.rs",
            "crates/odyssey-protocol/Cargo.toml",
            "nix/appimage.nix",
            "nix/desktop-windows.nix",
            "nix/sdk.nix",
            "flake.lock",
            ".github/workflows/desktop-eval.yml",
        ):
            with self.subTest(path=path):
                self.assertIn("desktop_build", select(path))

    def test_desktop_is_not_built_for_other_changes(self) -> None:
        for path in (
            "crates/odyssey-desktop/src/main.rs",
            "crates/odyssey-protocol/src/lib.rs",
            "crates/xtask/Cargo.toml",
            "firmware/lite1/Cargo.lock",
            "sdk/odyssey-hub-client-ffi/Cargo.toml",
            "nix/desktop-nixos.nix",
        ):
            with self.subTest(path=path):
                self.assertNotIn("desktop_build", select(path))

    def test_a_shared_crate_reaches_the_sdk_that_depends_on_it(self) -> None:
        affected = select("crates/odyssey-protocol/src/lib.txt")
        self.assertTrue({"host", "ffi", "protocols", "proofs", "tracking"} <= affected)
        self.assertFalse({"uniffi", "xtask"} & affected)

    def test_crates_proved_with_verus_run_the_proofs(self) -> None:
        for path in (
            "crates/odyssey-tracker-exposure/src/proofs.rs",
            "firmware/slot-table/src/lib.rs",
        ):
            with self.subTest(path=path):
                self.assertIn("proofs", select(path))

    def test_protocol_sources_dependencies_and_fixtures_run_compatibility(self) -> None:
        for path in (
            "crates/odyssey-protocol/src/packet.rs",
            "crates/odyssey-protocol-macros/src/lib.rs",
            "crates/odyssey-protocol/tests/fixtures/postcard-compatibility.json",
            "Cargo.lock",
            "nix/host.nix",
            ".github/workflows/host-ci.yml",
        ):
            with self.subTest(path=path):
                self.assertIn("protocols", select(path))

    def test_nix_files_reach_every_suite_that_imports_them(self) -> None:
        graph = nix_import_graph()
        # Guards the scan itself: one reference in each form it has to recognize.
        self.assertIn("nix/default.nix", graph["flake.nix"])
        self.assertIn("nix/vendor.nix", graph["nix/common.nix"])
        self.assertIn("nix/firmware-git-hashes.json", graph["nix/common.nix"])
        self.assertIn("nix/nextest.nix", graph["nix/drowse.nix"])
        self.assertIn("nix/appimage/bundle.py", graph["nix/appimage.nix"])
        self.assertLessEqual(DESKTOP_NIX, graph["nix/default.nix"])
        for importer, files in graph.items():
            for path in files:
                with self.subTest(importer=importer, path=path):
                    if importer == "flake.nix":
                        self.assertTrue(select(path))
                    elif importer != "nix/default.nix":
                        self.assertLessEqual(select(importer), select(path))
                    # default.nix only puts the parts together, so each part has suites of
                    # its own. `format` and `desktop` build nothing.
                    elif path not in DESKTOP_NIX:
                        if path not in playground_paths():
                            self.assertTrue(select(path) - {"desktop", "format"})

    def test_the_host_crate_graph_reaches_everything_built_from_it(self) -> None:
        for path in ("nix/drowse.nix", "nix/host-overrides.nix", "nix/native.nix"):
            with self.subTest(path=path):
                self.assertLessEqual({"host", "tracking", "xtask"}, select(path))

    def test_firmware_nix_and_memory_maps_reach_the_suites_that_build_firmware(
        self,
    ) -> None:
        self.assertLessEqual({"protocols", "xtask"}, select("nix/firmware.nix"))
        self.assertLessEqual(
            {"protocols", "xtask"},
            select("firmware/memory/memory-marker-control-board.kdl"),
        )

    def test_unrelated_host_sources_skip_protocol_compatibility(self) -> None:
        affected = select("crates/odyssey-sim/src/model.rs")
        self.assertIn("host", affected)
        self.assertNotIn("protocols", affected)

    def test_ota_receiver_changes_run_protocol_checks(self) -> None:
        self.assertIn("protocols", select("firmware/better-ota/src/receiver.rs"))

    def test_marker_board_changes_build_the_pairing_simulator(self) -> None:
        self.assertIn("protocols", select("firmware/marker-control-board/src/link.rs"))

    def test_an_sdk_change_stays_inside_that_sdk(self) -> None:
        self.assertEqual(
            select("sdk/odyssey-hub-client-uniffi/uniffi.toml"), {"uniffi"}
        )

    def test_a_changed_call_in_one_sdk_runs_the_comparison_with_the_other(self) -> None:
        affected = select("sdk/odyssey-hub-client-uniffi/src/client.rs")
        self.assertLessEqual({"ffi", "uniffi"}, affected)

    def test_samples_run_the_suite_that_builds_them(self) -> None:
        self.assertEqual(select("sdk/odyssey-hub-client-ffi/samples/a.c"), {"ffi"})

    def test_the_quickstart_runs_the_suite_that_runs_its_program(self) -> None:
        self.assertEqual(select("docs/sdk/quickstart.md"), {"uniffi"})
        self.assertEqual(select("docs/sdk/shots.md"), set())

    def test_the_playground_workflow_lists_every_crate_it_builds(self) -> None:
        listed = playground_paths()
        manifests = [
            path.relative_to(ROOT).as_posix()
            for folder in ("crates", "games")
            for path in (ROOT / folder).glob("*/Cargo.toml")
        ]
        graph, _ = impact.load_graph(ROOT, ["Cargo.toml", *manifests])
        for crate in impact.closure(graph, ["games/playground"]):
            with self.subTest(crate=crate):
                self.assertTrue(any(impact.inside(crate, path) for path in listed))

    def test_a_change_to_a_tested_firmware_crate_runs_its_tests(self) -> None:
        built = impact.host_jobs(dict.fromkeys(impact.SUITES, True))
        builds = " ".join(job["builds"] for job in built).split()
        firmware = (ROOT / "nix/firmware.nix").read_text()
        tested = {
            name: directory
            for name, directory in re.findall(
                r'^    ([\w-]+-tests) = testArgs \{\n      dir = "([\w/-]+)";',
                firmware,
                re.M,
            )
            if f".#checks.x86_64-linux.{name}" in builds
        }
        self.assertIn("tracker-link-tests", tested)
        manifests = [
            path.relative_to(ROOT).as_posix()
            for folder in ("crates", "firmware", "sdk")
            for path in (ROOT / folder).glob("*/Cargo.toml")
        ]
        graph, workspace = impact.load_graph(ROOT, ["Cargo.toml", *manifests])
        rules = impact.build_rules(graph, workspace)
        for name, directory in tested.items():
            for crate in impact.closure(graph, [directory]):
                with self.subTest(check=name, crate=crate):
                    changed = f"{crate}/src/lib.rs"
                    self.assertTrue(impact.affected([changed], rules)["protocols"])

    def host_jobs(self, *selected: str) -> dict[str, dict[str, str]]:
        flags = {suite: suite in selected for suite in impact.SUITES}
        return {job["job"]: job for job in impact.host_jobs(flags)}

    def test_host_ci_starts_no_job_without_a_selected_suite(self) -> None:
        self.assertEqual(self.host_jobs(), {})
        self.assertEqual(self.host_jobs("ffi", "format"), {})
        self.assertEqual(set(self.host_jobs("host")), {"programs", "tests", "lint"})

    def test_a_shared_host_ci_job_builds_only_the_selected_suites(self) -> None:
        proofs = self.host_jobs("proofs")["repository"]
        self.assertEqual((proofs["suites"], proofs["builds"]), ("proofs", ""))
        both = self.host_jobs("proofs", "xtask")["repository"]
        self.assertEqual(both["suites"], "xtask proofs")
        self.assertEqual(both["proofs"], proofs["proofs"])
        self.assertIn(".#xtask ", both["builds"])

    def test_every_suite_of_host_ci_has_a_job(self) -> None:
        for suite in ("host", "xtask", "protocols", "proofs", "cache"):
            self.assertTrue(self.host_jobs(suite), suite)

    def test_a_manifest_with_a_byte_order_mark_is_read(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "Cargo.toml").write_bytes(b"\xef\xbb\xbf[workspace]\n")
            graph, workspace = impact.load_graph(Path(directory), ["Cargo.toml"])
        self.assertEqual((graph, workspace), ({}, {}))

    def test_the_sdk_ignores_the_root_lock_file(self) -> None:
        affected = select("Cargo.lock")
        self.assertTrue(
            {"host", "tracking", "protocols", "proofs", "xtask"} <= affected
        )
        self.assertFalse({"ffi", "uniffi"} & affected)

    def test_rust_sources_are_always_formatted(self) -> None:
        self.assertEqual(select("firmware/x/src/main.rs"), {"format", "xtask"})

    def test_every_formatted_language_runs_the_format_suite(self) -> None:
        for path in ("nix/sdk.nix", "tools/tracking_scene/x.py", "nix/update.sh"):
            self.assertIn("format", select(path))
        self.assertEqual(select("treefmt.nix"), {"format"})
        self.assertNotIn("format", select("docs/README.md"))

    def test_python_sources_run_the_type_check(self) -> None:
        self.assertEqual(select("mypy.ini"), {"python"})
        self.assertIn("python", select("tools/tracking_scene/x.py"))
        self.assertNotIn("python", select("firmware/x/src/main.rs"))

    def test_every_suite_is_a_declared_action_output(self) -> None:
        declared = set(
            re.findall(
                r"^  (\w+):\n    description:",
                (Path(__file__).parent / "action.yml").read_text(),
                re.M,
            )
        )
        self.assertLessEqual(set(impact.SUITES), declared)

    def test_the_toolchain_reaches_every_suite(self) -> None:
        self.assertEqual(select("rust-toolchain.toml"), set(impact.SUITES))

    def test_nextest_config_reaches_every_suite(self) -> None:
        self.assertEqual(select(".config/nextest.toml"), set(impact.SUITES))

    def test_clippy_config_reaches_linted_workspaces_without_tracking(self) -> None:
        self.assertEqual(
            select("clippy.toml"), {"host", "xtask", "protocols", "ffi", "uniffi"}
        )

    def test_a_workflow_runs_only_its_own_suite(self) -> None:
        self.assertEqual(select(".github/workflows/fmt.yml"), {"format"})

    def test_a_malformed_manifest_fails_selection(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "Cargo.toml").write_text("[workspace\n")
            with self.assertRaises(Exception):
                impact.load_graph(Path(directory), ["Cargo.toml"])

    def test_events_without_a_base_run_everything(self) -> None:
        for event in ("schedule", "workflow_dispatch"):
            environment = {
                "EVENT": event,
                "REF_NAME": "master",
                "DEFAULT_BRANCH": "master",
            }
            self.assertIsNone(impact.comparison(environment), event)
        branch = {
            "EVENT": "workflow_dispatch",
            "REF_NAME": "topic",
            "DEFAULT_BRANCH": "master",
        }
        self.assertEqual(impact.comparison(branch), ("origin/master", "HEAD"))

    def test_a_push_compares_with_the_newest_passed_commit_it_contains(self) -> None:
        with (
            mock.patch.object(impact, "passed_commits", return_value=["c", "b", "a"]),
            mock.patch.object(impact, "is_ancestor", side_effect=lambda c: c != "c"),
        ):
            self.assertEqual(impact.comparison(PUSH), ("b", "HEAD"))

    def test_a_push_without_a_passed_commit_runs_everything(self) -> None:
        with mock.patch.object(impact, "passed_commits", return_value=[]):
            self.assert_runs_everything(PUSH)

    def test_a_push_runs_everything_when_the_runs_cannot_be_read(self) -> None:
        failure = subprocess.CalledProcessError(1, "gh")
        with mock.patch.object(impact, "passed_commits", side_effect=failure):
            self.assert_runs_everything(PUSH)

    def test_a_push_elsewhere_than_the_default_branch_runs_everything(self) -> None:
        self.assert_runs_everything({**PUSH, "REF_NAME": "main"})

    def assert_runs_everything(self, environment: dict[str, str]) -> None:
        result, _ = impact.select(environment)
        self.assertEqual([s for s in impact.SUITES if result[s] is None], [])

    def test_the_passed_commits_are_those_of_the_calling_workflow(self) -> None:
        runs = json.dumps({"workflow_runs": [{"head_sha": "b"}, {"head_sha": "a"}]})
        environment = {
            **PUSH,
            "GITHUB_REPOSITORY": "owner/repo",
            "GITHUB_WORKFLOW_REF": "owner/repo/.github/workflows/fmt.yml@refs/heads/master",
        }
        with mock.patch.object(
            subprocess, "run", return_value=mock.Mock(stdout=runs)
        ) as run:
            self.assertEqual(impact.passed_commits(environment), ["b", "a"])
        self.assertIn(
            "repos/owner/repo/actions/workflows/fmt.yml/runs?branch=master&event=push&status=success",
            run.call_args.args[0][2],
        )

    def test_every_workflow_that_selects_suites_may_read_its_runs(self) -> None:
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            text = path.read_text()
            if "./.github/actions/impact" in text:
                with self.subTest(workflow=path.name):
                    self.assertIn("\npermissions:\n  actions: read\n", text)


if __name__ == "__main__":
    unittest.main()
