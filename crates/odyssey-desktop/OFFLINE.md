# Odyssey Desktop in offline mode

For machines that must not reach the internet. With offline mode on, Odyssey Desktop opens
**no** connection to the internet: firmware comes from a folder on disk, and the camera
software is not downloaded. Its own traffic between the app and the hub is on this machine
(localhost) only.

## What Odyssey connects to when offline mode is off

| What | Where | When |
| --- | --- | --- |
| Firmware manifest | `raw.githubusercontent.com/odysseyarm/odyssey/master/firmware/manifests/` | at start, and again when the firmware channel changes |
| Firmware images | `github.com/odysseyarm/odyssey/releases/download/` | when you update a device |
| Orbbec camera software (online installer only) | `github.com/orbbec/OrbbecSDK_v2/releases/download/` and `raw.githubusercontent.com/orbbec/OrbbecSDK_v2/` | only when you press the download button |

Links in the app (for example to a newer Odyssey) open in your browser and are not shown in
offline mode.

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
  { "offline": true, "firmware_pack_dir": "D:\\odyssey-firmware-pack" }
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

In offline mode Odyssey reads firmware from a **firmware pack**: a folder laid out exactly like
GitHub, so nothing has to be named or placed by hand.

```
releases.stable.json                          the manifest (and releases.nightly.json)
atslite1-v0.1.22/app-a.bin                    an application release carries both slots
atslite1-v0.1.22/app-b.bin
atslite1-netcore-v1/net-core.bin              net core and bootloader releases a manifest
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

Where the folder is, in order: `ODYSSEY_FIRMWARE_PACK_DIR`, the registry value `FirmwarePackDir`,
`firmware_pack_dir` in the policy file, then the default:

| OS | Default folder |
| --- | --- |
| Windows | `%ProgramData%\OdysseyArm\Odyssey\firmware-pack` (installing with `OFFLINE_MODE=1` creates it) |
| macOS | `/Library/Application Support/OdysseyArm/Odyssey/firmware-pack` |
| Linux | `/var/lib/odyssey/firmware-pack` |

Build a pack on a machine with internet access, from the repository root, and carry it over:

```
cargo xtask firmware build-pack D:\odyssey-firmware-pack --channel stable --latest 2
```

It downloads the newest releases of each device, checks every file's size and hash, and writes
`releases.<channel>.json`, `SHA256SUMS`, and a short README. Use `--device` to limit it, and
`--channel stable --channel nightly` for both channels.
