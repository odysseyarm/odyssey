import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "desktop_release_notes", Path(__file__).with_name("desktop-release-notes.py")
)
assert spec is not None and spec.loader is not None
notes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notes)

CURRENT = """# Changelog

<!-- next-header -->
## Unreleased - ReleaseDate

### Fixed

- pending

## 0.1.25 - 2027-02-01

### Changed

- c25

### Fixed

- f25

## 0.1.24 - 2027-01-01

### Fixed

- f24

## 0.1.23 - 2026-11-01

- old
"""
STABLE = "## Unreleased - ReleaseDate\n\n## 0.1.23 - 2026-11-01\n\n- old\n"


class DesktopReleaseNotes(unittest.TestCase):
    def test_stable_merges_every_version_since_the_last_one(self) -> None:
        self.assertEqual(
            notes.new_entries(CURRENT, STABLE, nightly=False),
            "### Changed\n\n- c25\n\n### Fixed\n\n- f25\n- f24",
        )

    def test_nightly_adds_pending_entries(self) -> None:
        self.assertIn(
            "- pending\n- f25\n- f24", notes.new_entries(CURRENT, STABLE, nightly=True)
        )

    def test_unchanged_firmware_has_no_entries(self) -> None:
        self.assertEqual(notes.new_entries(CURRENT, CURRENT, nightly=False), "")

    def test_a_changelog_newer_than_the_last_stable_is_all_new(self) -> None:
        self.assertIn("- old", notes.new_entries(CURRENT, "", nightly=False))

    def test_the_last_stable_is_older_than_the_release(self) -> None:
        tags = [
            "odyssey-desktop-v0.7.5",
            "odyssey-desktop-v0.7.10",
            "odyssey-desktop-nightly",
        ]
        self.assertEqual(notes.last_stable(tags, "0.7.10"), "odyssey-desktop-v0.7.5")
        self.assertEqual(
            notes.last_stable(tags, "0.7.11-nightly.20270101.t000000.gabcdef012345"),
            "odyssey-desktop-v0.7.10",
        )
        self.assertIsNone(notes.last_stable(tags, "0.7.5"))


if __name__ == "__main__":
    unittest.main()
