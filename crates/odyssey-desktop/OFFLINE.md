# Odyssey Desktop in offline mode

Offline mode is for computers that must not connect to the internet. When it is on, Odyssey Desktop
opens no connection to the internet: it does not download the camera software, the games list, or
games, and it hides links to the web. Firmware updates come from the firmware installed with
Odyssey, whether offline mode is on or off. Traffic between the app and the hub stays on this
machine (localhost).

## What Odyssey connects to when offline mode is off

| What | Where | When |
| --- | --- | --- |
| Orbbec camera software (online installer only) | `github.com/orbbec/OrbbecSDK_v2/releases/download/` and `raw.githubusercontent.com/orbbec/OrbbecSDK_v2/` | only when you select **Get camera software** |
| Odyssey app update notice | `https://updates.odysseyarm.com/desktop/stable.json` and, for Nightly builds, `https://updates.odysseyarm.com/desktop/nightly.json` | once per launch on Windows, AppImage, and NixOS builds that include the update check |
| Games list | `https://updates.odysseyarm.com/games/games.json` | when you open the **Games** page |
| Results of calibrating with a phone (not in the full installer) | `https://odysseyarm.com/tools/calibrate/drop/` | every two seconds while a calibration with a phone waits for photos or shows its result |
| Game zip files | release downloads under `https://github.com/odysseyarm/`, which GitHub redirects to its download servers | only when you select **Install** or **Update** on the **Games** page |

The full Windows installer and development builds skip the update check. The full installer also
has no games downloader, so it never loads the games list or downloads a game. Links to release
pages open in your browser. Offline mode hides these links.

## Turn on offline mode

Any one of the settings below turns on offline mode, and none of them can turn it off. A stale
policy file cannot undo the registry setting, and the registry cannot undo the policy file. A
policy file that Odyssey cannot read or parse also turns on offline mode, and so does a registry
value of the wrong type. The **Setup** page then says why.

Changes take effect the next time Odyssey starts.

### At install time (Windows)

Run the full installer with `OFFLINE_MODE=1`:

```
msiexec /i Odyssey-<version>-win-x64-full.msi OFFLINE_MODE=1
```

Use the full installer (`...-win-x64-full.msi`). It includes Orbbec's camera software, so
nothing needs to be downloaded, and the app it installs has no downloader. The standard
installer also accepts `OFFLINE_MODE=1`. Without that property, neither installer turns offline
mode on.

The installer writes `HKLM\SOFTWARE\OdysseyArm\Odyssey\OfflineMode`. Installing a newer version
keeps offline mode on, unless you pass `OFFLINE_MODE=0`. Uninstalling Odyssey removes
that value. The separate Group Policy setting isn't removed.

### Registry (Windows, Group Policy or Intune)

Set `OfflineMode` (DWORD) to `1` under either of these keys:

* `HKLM\SOFTWARE\Policies\OdysseyArm\Odyssey`
* `HKLM\SOFTWARE\OdysseyArm\Odyssey`

### Policy file (every platform)

Put a `policy.json` file in the machine-wide folder for the OS. The file may contain comments.

```json
{ "offline": true }
```

| OS | Path |
| --- | --- |
| Windows | `%ProgramData%\OdysseyArm\Odyssey\policy.json` |
| macOS | `/Library/Application Support/OdysseyArm/Odyssey/policy.json` |
| Linux | `/etc/odyssey/policy.json` |

### Environment

Set `ODYSSEY_OFFLINE=1`. The environment variable can only turn offline mode on.

## What the app shows

When offline mode is on, **Settings** > **About** shows that it is on and which firmware pack
folder Odyssey uses. The **Setup** page shows no banner for it. If the firmware pack is missing or
can't be read, the **Devices** page says why, because that is where firmware updates are offered.
A policy file that Odyssey cannot read or parse turns on offline mode, so the **Setup** page still
shows a warning for it.

The **Games** page says that offline mode is on. To add a game, download its zip file on a
computer with internet access, copy it to this computer, then select **Add from file**. The page
shows the address to download from as text. Odyssey can't check the file against the games list,
so it asks you to confirm before it unpacks anything. Installed games start as usual.

To calibrate with a phone, connect it to the same network as this computer and scan the code between
the dots. The code opens a page on this computer, and nothing goes over the internet. That connection
isn't encrypted. Without a network there is no code. Take the photos with the phone's camera app, copy
them to this computer, then select **Choose photos**. When offline mode is off, the code opens
`https://odysseyarm.com/tools/calibrate/` on the phone instead.

A game is a separate program. Offline mode does not restrict what a game connects to.

## The firmware pack

Odyssey installs a **firmware pack** beside the application. The pack holds the firmware built
from the same source commit as the app. Desktop offers the releases in that pack and never
downloads firmware. The pack has this layout:

```
releases.json                                 the manifest
atslite1-v0.1.22/app-a.bin                    an application release carries both slots
atslite1-v0.1.22/app-b.bin
atslite1-netcore-v0.1.0/net-core.bin          net core and bootloader releases a manifest
atslite1-bootloader-v4/stage2-bootloader.bin  entry refers to
dongle-v<app-version>/app.bin                     dongle application update
dongle-bootloader-v<stage-version>/bridge-fanstel.zip
dongle-bootloader-v<stage-version>/bridge-laird.zip
dongle-bootloader-v<stage-version>/bootloader-fanstel.zip
dongle-bootloader-v<stage-version>/bootloader-laird.zip
```

Odyssey offers a firmware release only when every file the release lists is in the folder at
its listed size, including both application slots. Both are needed because an update writes
whichever slot the device is not running. If a file is missing or only partly copied, Odyssey
leaves that release out and logs which file it is, so it never starts an update that cannot
finish. Odyssey also checks each file against its hash when it uses the file.

**Update dongle**, **Set up dongle**, and **Recover dongle** also work offline and use
the same firmware pack. **Set up dongle** installs the Odyssey update stage and
leaves the factory bootloader in place. Desktop detects the dongle's vendor and
selects the matching packages.

If a dongle application update fails or is not confirmed, the dongle stays in
Odyssey DFU and does not return to the previous version. To retry over USB,
select **Recover dongle**. To start over, use the pinhole to return the dongle to
the factory bootloader, then select **Set up dongle** again. Neither recovery
path needs SWD or a command-line DFU tool.

Trackers update from the same pack. A tracker that is running its application
receives the release over USB or Bluetooth. For a tracker in update mode, Odyssey
shows **Recover tracker**, which installs the release over USB. If you close
Odyssey during recovery, reopen it with the same firmware pack and the tracker
connected. When Odyssey finds the tracker in update mode, it restarts the
interrupted image from the beginning.

Odyssey reads the pack from the first of these locations that is set:

1. The `ODYSSEY_FIRMWARE_PACK_DIR` environment variable.
2. The registry value `FirmwarePackDir`.
3. `firmware_pack_dir` in the policy file.
4. The folder installed with the application:

| Package | Installed folder |
| --- | --- |
| Windows installer | `firmware` in the installation folder |
| AppImage and NixOS | `share/odyssey/firmware` beside the `bin` folder |

A pack set this way replaces the installed firmware entirely. You can use one, for example, to
test a firmware build with `cargo xtask firmware <board> local-pack <folder>`. Each release in
such a pack still names the oldest Desktop version it needs in `min_desktop`.
