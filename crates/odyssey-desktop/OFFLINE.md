# Odyssey Desktop in offline mode

For machines that must not reach the internet. With offline mode on, Odyssey Desktop opens
**no** connection to the internet: the camera software is not downloaded, and links to the web
are hidden. Firmware updates come from the firmware installed with Odyssey whether offline
mode is on or off. Its own traffic between the app and the hub is on this machine (localhost)
only.

## What Odyssey connects to when offline mode is off

| What | Where | When |
| --- | --- | --- |
| Orbbec camera software (online installer only) | `github.com/orbbec/OrbbecSDK_v2/releases/download/` and `raw.githubusercontent.com/orbbec/OrbbecSDK_v2/` | only when you press the download button |
| Odyssey app update notice | `https://updates.odysseyarm.com/desktop/stable.json` and, for Nightly builds, `https://updates.odysseyarm.com/desktop/nightly.json` | once per launch on Windows, AppImage, and NixOS builds that include the update check |

The full Windows installer and development builds skip the update check. Links to release
pages open in your browser. Offline mode hides these links.

## Turning offline mode on

Any one of these turns it on, and **nothing turns it off**: a stale file cannot undo a registry
setting, and the other way round. A policy file that cannot be read or understood also turns it
on (and the home screen says why).

* **At install time (Windows).** `msiexec /i Odyssey-<version>-win-x64-full.msi OFFLINE_MODE=1`.
  Use the full installer (`...-win-x64-full.msi`): it carries Orbbec's camera software, so nothing
  needs downloading, and its app has no downloader at all. The standard installer accepts
  `OFFLINE_MODE=1` too. Neither turns offline mode on without it.
  MSI writes `HKLM\SOFTWARE\OdysseyArm\Odyssey\OfflineMode`; uninstall removes that
  installer-owned value, not the separate Group Policy setting.
* **Registry (Windows; Group Policy or Intune).** `HKLM\SOFTWARE\Policies\OdysseyArm\Odyssey`
  or `HKLM\SOFTWARE\OdysseyArm\Odyssey`: `OfflineMode` (DWORD) = `1`.
* **Policy file (every platform).** `policy.json` in the machine-wide folder; it may contain
  comments:

  ```json
  { "offline": true }
  ```

  | OS | Path |
  | --- | --- |
  | Windows | `%ProgramData%\OdysseyArm\Odyssey\policy.json` |
  | macOS | `/Library/Application Support/OdysseyArm/Odyssey/policy.json` |
  | Linux | `/etc/odyssey/policy.json` |

* **Environment.** `ODYSSEY_OFFLINE=1`. The environment can only turn offline mode on.

Changes take effect the next time Odyssey starts.

Offline mode appears as a quiet status in **Settings → About**. It does not add a
banner to the setup screen. Missing or unreadable firmware packs are explained on
**Devices**, where firmware updates are offered. A policy file that cannot be read
or understood still shows a warning on the setup screen because it forces offline
mode.

## The firmware pack

Odyssey installs the firmware built from its own source commit in a **firmware pack** beside
the application. Desktop offers the releases in that pack and never downloads firmware.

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

Odyssey offers a firmware release only when **every file it lists is in the folder at its listed
size, both application slots included** (an update writes whichever slot the device is not
running). A missing or half-copied file means that release is left out, and the log says which
file; it never starts an update that cannot finish. Each file is also checked against its
hash when it is used.

**Update dongle**, **Set up dongle**, and **Recover dongle** work offline with
the same firmware pack. Setup installs the Odyssey update stage without
replacing the factory bootloader. Desktop detects the vendor and selects its
packages.

If an application update fails or does not confirm, the dongle stays in Odyssey
DFU. Select **Recover dongle** to retry over USB. The dongle does not return to
the previous version. The pinhole returns the dongle to the factory
bootloader; select **Set up dongle** again from there. Neither recovery path
requires SWD or a command-line DFU tool.

Trackers update from the same pack. A tracker that runs its application takes
the release over USB or Bluetooth. A tracker in update mode shows **Recover
tracker** and installs the release over USB. If you close Odyssey during
recovery, reopen it with the same firmware pack and the tracker connected.
Odyssey restarts the interrupted image from the beginning when it finds the
tracker in update mode.

Odyssey reads the pack from the first of these that is set: `ODYSSEY_FIRMWARE_PACK_DIR`, the
registry value `FirmwarePackDir`, `firmware_pack_dir` in the policy file, then the folder
installed with the application:

| Package | Installed folder |
| --- | --- |
| Windows installer | `firmware` in the installation folder |
| AppImage and NixOS | `share/odyssey/firmware` beside the `bin` folder |

A different pack replaces the installed firmware entirely, for example to test a firmware build
with `cargo xtask firmware <board> local-pack <folder>`. Each release in such a pack still names
the oldest Desktop it needs in `min_desktop`.
