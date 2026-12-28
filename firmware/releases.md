# Firmware releases

Odyssey Desktop installs the firmware built from its own source commit and offers it to connected devices. Firmware therefore reaches users only through a Desktop release, and has no GitHub release of its own. Each component keeps a version, a changelog and a tag. Each Desktop package carries a firmware pack whose `releases.json` lists one release per device and pins every image by SHA-256 and size. See [the firmware pack](../crates/odyssey-desktop/OFFLINE.md#the-firmware-pack) for its layout and location.

## Firmware version identity

Firmware reports its application version as a build-stamp string in USB string descriptor 4. The dongle reports its application version in `Hello` as `FirmwareVersion`, a compact enum parsed from that stamp. The hub accepts three stamp forms and turns them into its own `FirmwareVersion` (`odyssey-hub-common`), a fixed-size value that crosses the C ABI without a string buffer and orders by SemVer precedence:

| Form | Built from |
|---|---|
| `X.Y.Z` | A Stable Desktop release, which ships each board's package version |
| `X.Y.Z-nightly.YYYYMMDD.tHHMMSS.g<12 lowercase hex>` | Any other clean commit, stamped with the next patch, the commit's UTC committer time, and its hash |
| `X.Y.Z-dev[+g<12 lowercase hex>[.dirty]]` | A tree with uncommitted changes, or a build without source provenance |

[`nix/common.nix`](../nix/common.nix) derives the stamp. The same commit always builds the same version, so a rebuilt image is byte-identical. Commits merged to `master` later carry later committer times, so each Nightly orders above the previous one. Desktop offers a pack release only when it is newer than the version the device reports, so an older Desktop never replaces newer firmware. A device that reports no readable version, or waits in its bootloader, is offered the pack release.

Anything else reads as "no version reported". That includes other build metadata and other pre-release tags.

The stage2 bootloader and net core report the same kinds of identity as complete version stamps, not numbers: the bootloader in USB descriptor 4 and `Hello`, the net core over HCI as text and in `Hello` as `FirmwareVersion`. Invalid or unreadable text becomes `Unknown` in `Hello`. A Stable build reports the component's own Cargo version. A Nightly or dev build stamps the component with its own next patch and the same stamp suffix, for example `0.1.1-nightly.20261210.t103752.gf6829a8826cc`, so a test build never reports a published version. A local pack lists these exact identities in `files.stage2-bootloader.version` and `files.net-core.version`. The pack's stage2 floor check uses SemVer ordering, where a prerelease sorts below its release. A stage2 built from package `0.0.5` reports `0.0.6-dev…` and does not meet the `0.0.6` floor, while a modified `0.0.6` reports `0.0.7-dev…` and does.

## Releasing everything that changed

Three commands cover Desktop, the SDKs, the dongle with its bootloader, the marker board, and both ATS Lites with their net cores and bootloaders:

```
cargo xtask release plan      # what changed since each tag; reads only
cargo xtask release bump      # prepare patch versions for apps, bootloaders, and net cores
cargo xtask release publish   # tag merged master commits and publish
```

A component counts as changed when a file differs between its newest tag and HEAD in its crate, a path dependency it builds with, its lock file, or its memory map. This rule errs toward bumping: a comment in a shared crate counts.

`bump` uses `cargo-release` to patch-bump apps, net cores, and bootloaders. It stops if any selected component has an empty `## Unreleased - ReleaseDate` section in its `CHANGELOG.md`. Otherwise it renames that section to the new version and date and adds an empty Unreleased section.

A raised net core also raises the application that carries it, and a raised firmware application raises Desktop, which installs it. Bootloaders are raised only when named (`cargo xtask release bump atslite1-bootloader`), because a bootloader release reflashes every unit's bootloader. To bump only some components, name them.

Before publishing, merge the bump:

1. Commit the changes on a release branch.
2. Open a pull request and get it reviewed.
3. Pass the required checks, then squash-merge the pull request.

Desktop's release notes come from [`desktop-release-notes.py`](../.github/scripts/desktop-release-notes.py). They list everything since the last Stable: the app's changes, then each device whose firmware changed. Skipped versions are included. The net core and bootloader changelogs are for developers and stay out of those notes, so describe anything a user notices in the changelog of the application that carries them.

A version that is raised but still has its changes under Unreleased can't be published. Run `bump` again to date its section without raising the version.

After the pull request is squash-merged, fetch `master` and run `publish` from its merged SHA. `publish` needs a clean tree and validates its commit against remote `master` through GitHub. Release tags point to merged `master` SHAs, never to pre-squash branch SHAs.

`publish` first checks that every component has a dated changelog section. It then tags the firmware, Desktop, and the SDKs. The Desktop and SDK workflows build and publish from their tags. A firmware tag only marks its commit. To publish only some components, name them. `--dry-run` prints the tags.

## Components and tags

| Component | Tag | Version is |
|---|---|---|
| Application | `<device>-v<semver>` | Cargo version |
| Stage2 bootloader | `<device>-bootloader-v<semver>` | bootloader Cargo version |
| Net core | `<device>-netcore-v<semver>` | net core Cargo version |
| Marker application | `marker-control-board-v<semver>` | Cargo version |
| Dongle application | `dongle-v<semver>` | `firmware/dongle-fw` Cargo version |
| Dongle bootloader | `dongle-bootloader-v<semver>` | `firmware/dongle-bootloader` Cargo version |

Every Desktop release carries the images built from its commit:

- The Desktop packages hold the firmware pack, which updates devices and sets up dongles.
- `Odyssey-<version>-swd.zip` holds a full factory image for ATS Lite1, legacy ATS Lite, and the marker board.

To decode logs or a crash address from a unit, you need the ELF file its firmware came from. A different build's ELF gives wrong text and wrong lines. ELF files name code from the private `odyssey-cv` repository, so do not attach them to a release, an issue, or a workflow run. Check out the commit of the release without local changes, and build the same files:

```sh
ODYSSEY_BUILD_VERSION=<version> nix build --impure .#firmware-lite1-images
llvm-addr2line -e result/app-a.elf -f <address>
```

An ATS Lite has two copies of its application, and an address belongs to one of them. If `app-a.elf` gives no function for it, use `app-b.elf`. **Crash details** in Desktop's USB diagnostics give two addresses: `pc` is where the firmware crashed, and `lr` is usually where that function was called from. A crash right after an update can come from the new version, although the tracker runs the old one again.

`<version>` is the version of the Desktop release, and a Nightly's ends with its commit. Use `firmware-legacy-atslite-images` and `firmware-marker-control-board-images` for the other boards, and `firmware-dongle-fw` and `firmware-dongle-bootloader` for the dongle. With access to the private cache, the files download instead of building.

Do not delete the firmware releases published before Desktop 0.7.6. Desktop 0.7.5 and older download their firmware from them.

`<device>` is the device key in `releases.json`: `atslite1` (board `lite1`) or `legacy-atslite1` (board `legacy-atslite`). Run every command from the repository root.

`marker-control-board` is both the board name and the device key. Its nRF52833 has one application image, no net core, and one USB DFU bootloader. Its pack entry lists only `app`, and `requires_netcore` is `0.0.0`. Its bootloader cannot update itself through DFU.

The dongle pack entry lists five files. The `app` key resolves to `app.bin` under `dongle-v<semver>`. The `bridge-laird`, `bridge-fanstel`, `bootloader-laird`, and `bootloader-fanstel` keys resolve to their vendor ZIPs under `dongle-bootloader-v<semver>`, using the entry's `requires_bootloader` version.

`requires_bootloader` pins the required Odyssey update stage, and `requires_netcore` is `0.0.0`. **Set up dongle** uses the factory bootloader to install the Odyssey stage as a Nordic application. The factory bootloader stays in place. The pinhole button returns the dongle to factory DFU, where setup can run again over USB.

Routine dongle updates use `app.bin`. The host verifies the complete image before requesting buttonless Odyssey DFU, follows the USB device through the update, and checks the reported application version after reconnection. The stage writes a single application slot. If the image fails to install or confirm, the stage waits in Odyssey DFU for **Recover dongle**. It does not return to the previous application version, and USB recovery does not need SWD.

A bootloader's firmware version comes from its Cargo package SemVer and is reported through USB descriptor 4, and `bcdDevice` carries its decimal major version. A published bootloader reports its plain `X.Y.Z`. A test build reports a stamped identity on the next patch, which sorts below that patch's release, so it never equals a published version. Versions `0.0.1` through `0.0.5` are reserved aliases for historical counter releases, which resolve to the existing `-bootloader-v1` through `-bootloader-v5` tags.

Bootloader major versions mark breaking update-interface changes, minor versions add compatible features, and patch versions fix bugs. SemVer alone does not prove flash-layout compatibility, or that a bootloader can install the next release. A pack entry's stage2 bootloader is installed when it is newer than the one a unit reports, so change a bootloader's image only together with its version.

Both ATS Lite stage2 bootloaders validate each bank's initial stack pointer and Thumb reset vector before jumping. A pending bank gets one trial boot. Unless the application confirms it, the next boot uses the other bank again. If neither bank is valid, the bootloader enters USB DFU recovery instead of jumping into invalid flash.

## Release a bootloader

`bump` raises a bootloader only when you name it: `cargo xtask release bump <component>`. That also raises the application that carries it. Merge, then publish as in [Releasing everything that changed](#releasing-everything-that-changed).

## Release a net core

The net core (the nRF5340 BLE controller) has its own version, the `version` in `firmware/<board>-net-core/Cargo.toml`. `cargo xtask release bump` raises it with the application that carries it. A Stable Desktop build reports exactly that plain `X.Y.Z`. Test builds report a stamped identity instead, as described in [Firmware version identity](#firmware-version-identity).

Versions `0.0.1` through `0.0.3` are reserved aliases for the historical counter releases, which resolve to the existing `-netcore-v1` through `-netcore-v3` tags. A net core that answers only the counter command with `N` is version `0.0.N`. Every other version uses its full SemVer in the tag.

The net core reports its version over HCI, and the application relays it in `Hello`, so the host can verify the copy after the application boots. Stage2 cannot report the running net core. A missing or unsupported reading remains unknown.

The net core has no second copy, so nothing rolls it back. When an update installs a new net core and the new application then fails its trial, the unit returns to its previous application with the new net core still installed. Every application release must therefore run with any newer net core. The updater has no way to stop an older application from running with a newer net core, so a net-core change that breaks older applications cannot ship.

## Marker control board

Initial installation requires SWD when the device has no compatible USB DFU loader. For build and flashing commands, memory bounds, and how to keep the owner bond, see [the firmware guide](README.md#marker-control-board).

The factory image is `marker-control-board-merged.hex` in the Desktop release's SWD ZIP. It installs through SWD only.

## Image integrity and OTA compatibility

The [image format](firmware-image/README.md) records image role, payload size, and SHA-256. SHA-256 detects corruption, not publisher identity.

The [firmware guide](README.md#lite1-provisioning-and-image-integrity) describes the physical provisioning boundary of the Lite1 layout change at stage2 `0.0.6` (the `oldest_updatable_bootloader` rule below). When a bootloader's application layout is incompatible with the installed application, do not update the bootloader on its own. Stage1 remains immutable during updates. It swaps a new stage2 in on trial through embassy-boot, records copy progress so a power cut resumes the swap, and reverts if the new stage2 never confirms.

Physical image assembly verifies header roles, bounds, and slot layouts. OTA, over Bluetooth or USB, validates the staged readback before activation. Incompatible OTA versions are rejected before transfer. Neither hashes nor unsigned OTA can install a trusted verifier. The [firmware guide](README.md#update-paths) describes the update paths, including recovery from stage2 USB DFU.

The factory Fanstel and Laird bootloaders require vendor-signed bridge and stage packages. Those packages use vendor compatibility keys, not Odyssey release keys.

## Pack manifest schema

[`odyssey-firmware-manifest`](../crates/odyssey-firmware-manifest/src/lib.rs) defines `releases.json`, schema version 2.

- `requires_bootloader`, `requires_netcore`, and `min_desktop` are required. Hosts reject an incomplete manifest. The pack writer validates before writing and preserves unknown JSON fields.
- `requires_bootloader` is the lowest stage2 SemVer the application runs on, and `0.0.0` means no floor. ATS Lite entries require stage2 `0.0.6` or later, the first stage2 of the integrity-header image format. Marker entries require `1.0.0` or later.
- `requires_netcore` is the lowest net-core SemVer a unit must already run before the entry installs, and `0.0.0` means no floor. Pack entries set `0.0.0` and carry their own net core. In a pack, `files.net-core.version` and `files.stage2-bootloader.version` are the exact identities the images report, so a locally packed test build lists a `-dev` or `-nightly` version.
- `min_desktop` is the oldest Desktop that may install the entry. The pack writer sets it to the Desktop package version, so it matters only for a pack supplied through the `firmware_pack_dir` policy.
- `oldest_updatable_bootloader` (required, per device type) is the oldest bootloader a unit can run and still be updated over USB or Bluetooth. The pack writer takes it from the board table in [`board.rs`](../crates/xtask/src/firmware/board.rs). Only `atslite1` sets one, `0.0.6`: Lite1's flash layout changed there, so a unit on `0.0.5` or older needs a factory update over SWD. Every other device sets `0.0.0`. An entry is installable only when both the unit's reported bootloader (unknown counts as `0.0.0`) and the entry's `requires_bootloader` are at least this version.
- If older hosts must not act on a change, bump the manifest's top-level `version`. A host refuses to read a version it does not support.
