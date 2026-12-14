# Releases

Odyssey publishes desktop releases and firmware assets from GitHub Actions. Changes to release tooling go through reviewed pull requests; see the [contributor workflow](../../CONTRIBUTING.md) for merge requirements. This page records publication triggers and gates.

## Desktop channels

[Desktop Release](../../.github/workflows/desktop-release.yml) builds Stable releases from tags named `odyssey-desktop-vX.Y.Z`. The tag must match `crates/odyssey-desktop/Cargo.toml` and use clean `X.Y.Z` SemVer. Pushes to `master` that change paths listed in the workflow publish Nightly; a manual run on `master` can publish one on demand. A manual run with `publish_release=false` builds and checks without publishing. Runs dispatched from other branches never publish.

Nightly uses one rolling prerelease, `odyssey-desktop-nightly`. Its version is the next patch after the crate version, with the source commit's UTC timestamp and short hash. Publication serializes runs and retains only the newest queued run. Rebuilding the same commit reproduces its version. Stable tags keep the package version unchanged. Windows installers use the numeric `X.Y.Z` portion for MSI upgrade checks; firmware compatibility uses full SemVer, so a Nightly remains below the corresponding Stable version floor.

The release job waits for Windows installer bundling and install/uninstall smoke checks, the isolated Windows GUI result, the AppImage build and contract check, and the NixOS build and glibc check. Only after those jobs succeed does it publish the Windows installers, AppImage, and NixOS store-path asset. Stable releases also publish the matching Rust API docs. Nightly publication refreshes website downloads; stable and nightly both update public Nix channels after GitHub release publication.

The rolling Nightly release includes `Odyssey-<version>-swd.zip`. It contains a full SWD HEX image for each of ATS Lite1, legacy ATS Lite, and the marker control board. Flash only the image for the connected board. Full-image flashing replaces the bootloader and can erase settings or bonds. Use Desktop for routine updates on provisioned units and the versioned firmware releases for factory images. See [board flashing](../../firmware/README.md#board-flashing).

After GitHub publishes the release, the workflow writes `desktop/stable.json` or `desktop/nightly.json` to the `odyssey-updates` R2 bucket. Each file contains the release `version`, the UTC publication time `released_at`, and the GitHub release `url`. The workflow checks that `https://updates.odysseyarm.com` serves the same file. The Actions secrets `UPDATES_R2_ACCESS_KEY_ID` and `UPDATES_R2_SECRET_ACCESS_KEY` grant object access only to this bucket.

Stable builds check the Stable manifest. Nightly builds check both manifests and offer the highest version above the installed version. Desktop accepts only the GitHub release link for the corresponding tag. A missing or invalid manifest does not prevent Desktop from checking the other channel.

The public `odysseyarm/odyssey-nix` repository holds `stable` and `nightly` channel metadata. Channel updates publish the AppImage under a digest-addressed immutable URL, verify the downloaded digest, then update `channels.json`. A flake lock pins its selected channel until `nix flake update` advances it. See [NixOS installation](../install/nixos.md).

The full Windows installer includes Orbbec camera software and supports installation and camera calibration without internet access. For computers that must never connect to the internet, use `OFFLINE_MODE=1`; see the [offline-mode reference](../../crates/odyssey-desktop/OFFLINE.md). The online installer and AppImage do not bundle that camera software.

Every Desktop package installs the firmware built from its own commit, so a firmware-only change on `master` also publishes a Nightly. Desktop never downloads firmware. See the [firmware release guide](../../firmware/releases.md).

## Firmware and bootloader tags

The [dongle release workflow](../../.github/workflows/dongle-release.yml) builds on `dongle-vX.Y.Z` tags. The tag version must match `firmware/dongle-fw/Cargo.toml`. A manual workflow run builds and uploads artifacts but does not publish a release. The tag workflow leaves an existing GitHub release untouched.

The [bootloader release workflow](../../.github/workflows/bootloader-release.yml) builds tags named `<device>-bootloader-v<version>` for supported bootloader devices. The version must match the relevant firmware bootloader crate. A manual run takes a tag string and builds artifacts without publishing. A tag push skips publication if a release with that tag already exists, protecting assets that a factory image may already contain. Factory images are assembled from published bootloader assets, so they must not be deleted.

Firmware images embed their source revision; build release artifacts from the clean committed revision that CI should publish. The release workflows validate their relevant inputs and versions.
