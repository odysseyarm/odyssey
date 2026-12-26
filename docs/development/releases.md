# Releases

Odyssey publishes desktop releases and firmware assets from GitHub Actions. Changes to release tooling go through reviewed pull requests. For merge requirements, see the [contributor workflow](../../CONTRIBUTING.md). This page describes what starts each release and what must pass before it is published.

## Desktop channels

[Desktop Release](../../.github/workflows/desktop-release.yml) builds Stable releases from tags named `odyssey-desktop-vX.Y.Z`. The tag version must match `crates/odyssey-desktop/Cargo.toml` and be a plain `X.Y.Z` SemVer version. Pushes to `master` that change paths listed in the workflow publish Nightly; a manual run on `master` can publish one on demand. A new push replaces a Nightly that is still building, so when commits land close together only the last one gets a Nightly. A Nightly that has started to publish finishes first. A manual run with `publish_release=false` builds and checks without publishing. Manual runs from other branches never publish.

Nightly uses one rolling prerelease, `odyssey-desktop-nightly`. Its version is the next patch after the crate version, with the source commit's UTC timestamp and short hash. Runs publish one at a time, and only the newest queued run is kept. Rebuilding the same commit reproduces its version. Stable tags keep the package version unchanged. Windows installers compare only the numeric `X.Y.Z` part for MSI upgrade checks. Firmware compatibility compares the full SemVer version, so a Nightly stays below the version floor of the matching Stable release.

The release job waits for Windows installer bundling and install/uninstall smoke checks, the isolated Windows GUI result, the AppImage build and contract check, the NixOS build and glibc check, and the developer tools. When all of those jobs succeed, it publishes the Windows installers, AppImage, NixOS store-path asset, and tools ZIPs. Stable releases also publish the matching Rust API docs. Publishing a Nightly refreshes the website's downloads. Both Stable and Nightly update the public Nix channels after the GitHub release is published.

Every Stable and Nightly release includes `Odyssey-<version>-swd.zip`. It contains a full SWD HEX image for each of ATS Lite1, legacy ATS Lite, and the marker control board. Flash only the image for the connected board. Full-image flashing replaces the bootloader and can erase settings or bonds. Use Desktop for routine updates on provisioned units. The website's manufacturing page adds a unit's serial number to the Stable image, so keep the ZIP and HEX file names. The ELF files for debugging are not published, because they name code from the private `odyssey-cv` repository. [Build them](../../firmware/releases.md) from the commit of the release. See [board flashing](../../firmware/README.md#board-flashing).

`Odyssey-<version>-tools-win-x64.zip` and `Odyssey-<version>-tools-linux-x86_64.zip` hold the Vision Tool and `odyssey-cli` for developers. [`nix/tools.nix`](../../nix/tools.nix) lists the programs. They must run on a plain Windows, and on a Linux with systemd and glibc 2.39 or later, without anything else installed, and the build checks what they load. Bench tools and tools that only make sense in a checkout stay out.

After GitHub publishes the release, the workflow writes `desktop/stable.json` or `desktop/nightly.json` to the `odyssey-updates` R2 bucket. Each file contains the release `version`, the UTC publication time `released_at`, and the GitHub release `url`. The workflow checks that `https://updates.odysseyarm.com` serves the same file. The Actions secrets `UPDATES_R2_ACCESS_KEY_ID` and `UPDATES_R2_SECRET_ACCESS_KEY` grant object access only to this bucket.

Stable builds check the Stable manifest. Nightly builds check both manifests and offer the highest version above the installed version. Desktop accepts only the GitHub release link for the corresponding tag. A missing or invalid manifest does not prevent Desktop from checking the other channel.

The public `odysseyarm/odyssey-nix` repository holds `stable` and `nightly` channel metadata. A channel update publishes the AppImage at an immutable URL addressed by its digest, verifies the downloaded digest, and then updates `channels.json`. A flake lock pins its selected channel until `nix flake update` advances it. See [NixOS installation](../install/nixos.md).

The full Windows installer includes Orbbec camera software, so you can install and calibrate without an internet connection. For computers that must never connect to the internet, install with `OFFLINE_MODE=1`. See the [offline-mode reference](../../crates/odyssey-desktop/OFFLINE.md). The online installer and AppImage do not bundle that camera software.

Every Desktop package installs the firmware built from its own commit, so a firmware-only change on `master` also publishes a Nightly. Desktop never downloads firmware. See the [firmware release guide](../../firmware/releases.md).

## Push a release tag

Release workflows start when a tag is pushed. Set the tag on the merged release commit, then push it with the same command as a bookmark, so that the same checks run first. This needs `jj` 0.44 or later:

```sh
jj tag set <tag> -r <commit>
jj push --remote origin --tag <tag>
```

## Firmware and bootloader tags

Firmware has tags but no GitHub releases of its own. The Desktop release carries its images and lists its changes. See the [firmware release guide](../../firmware/releases.md).

Firmware images embed their source revision, so build release artifacts from a clean tree at the committed revision that CI should publish. The release workflows check that the tag matches the source version.

## Games

Odyssey Desktop installs games from plain zip files. No installer bundles a game. A game releases on its own schedule: publish its zip files, then change [games.json](../../games/games.json).

### Zip file

The zip file holds the game's files, with `odyssey-game.json` at its root:

```json
{
  "schema": 1,
  "id": "playground",
  "name": "Odyssey Playground",
  "version": "0.1.0",
  "platform": "windows-x86_64",
  "program": "odyssey-playground.exe"
}
```

| Field | Value |
| --- | --- |
| `id` | `[a-z0-9-]+`, at most 64 bytes. It names the installed folder, so it never changes. |
| `version` | A [SemVer](https://semver.org) version. |
| `platform` | `windows-x86_64`, `linux-x86_64`, or another `<os>-<arch>` pair as Rust names them. |
| `program` | The program to start, relative to the root, with `/` separators. Desktop starts it in the game's folder. |

Desktop refuses a zip file that holds an absolute path, `..`, a `:`, a name that ends in a dot or a space, a symbolic link, or the same path twice, or that unpacks to more than 8 GiB or 50,000 files. Entries must be stored or deflated. On Linux and macOS, Desktop keeps each file's executable bit and no other permissions, so build those zip files where the program's executable bit is set.

Installed games are in `%LOCALAPPDATA%\Odyssey.Desktop\games\<id>` on Windows and `$XDG_DATA_HOME/odyssey-desktop/games/<id>` on Linux. An update replaces the whole folder, so a game must keep saves and settings elsewhere.

Build Linux games for common distributions. The NixOS package of Desktop starts them in an environment that has the usual Linux libraries.

### Launch arguments

Desktop starts a game with these arguments. Each value is the argument after its name. Either argument can be absent, and a game ignores arguments it does not know.

| Argument | Value |
| --- | --- |
| `--odyssey-screen <id>` | The calibrated screen to use, from 0 to 5. The game uses only that screen. It is absent when no screen is calibrated. |
| `--odyssey-display <name>` | The operating system's name for the display linked to that screen: the GDI device name on Windows, such as `\\.\DISPLAY2`, or the connector name in a Wayland session, such as `DP-1`. XWayland uses the same connector names. The game opens on the monitor with that name. It is absent on X11 and macOS, and when the display is not attached. |

With more than one calibrated screen, the player chooses the screen on the game's row on the **Games** page, and Desktop remembers the choice for each game. The same game can run twice, on different screens.

### Games list

Desktop reads `https://updates.odysseyarm.com/games/games.json` when the **Games** page opens:

```json
{
  "schema": 1,
  "games": [
    {
      "id": "playground",
      "name": "Odyssey Playground",
      "summary": "Small games for one or more trackers.",
      "page": "https://github.com/odysseyarm/odyssey/releases",
      "version": "0.1.0",
      "builds": {
        "windows-x86_64": {
          "url": "https://github.com/odysseyarm/odyssey/releases/download/playground-v0.1.0/playground-0.1.0-windows-x86_64.zip",
          "size": 123,
          "sha256": "<64 hex digits>"
        }
      }
    }
  ]
}
```

`builds` is keyed by platform. A game without a build for a computer shows as not available there. `size` is in bytes and at most 4 GiB. Each `url` must start with `https://github.com/odysseyarm/`. Desktop skips an entry it cannot use and keeps the others.

### Release a game

1. Build a zip file for each platform. Its `id`, `version`, and `platform` must match the list entry.
2. Publish the zip files as assets of a GitHub release under `odysseyarm`. Do not replace a published asset, because Desktop checks its size and hash.
3. Set the game's `version` and `builds` in `games/games.json`. `sha256sum` and `stat -c %s` print the hash and the size.
4. Check the list:

   ```sh
   python3 .github/scripts/check-games.py games/games.json
   ```

5. Open a pull request. The [games list workflow](../../.github/workflows/games-list.yml) runs the same check. When the change merges to `master`, the workflow uploads the list to the `odyssey-updates` R2 bucket and checks that `https://updates.odysseyarm.com` serves the same file.
