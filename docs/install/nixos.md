# Install on NixOS

The public [odyssey-nix flake](https://github.com/odysseyarm/odyssey-nix) installs prebuilt Odyssey Desktop packages on `x86_64-linux`. Both channels use the native package when the release includes one. You can select `stable-appimage` or `nightly-appimage` to use the AppImage instead.

## Configure the binary cache

Add the Odyssey cache and its signing key to your NixOS configuration:

```nix
nix.settings.substituters = [ "https://cache.odysseyarm.com" ];
nix.settings.trusted-public-keys = [
  "odysseyarm-1:pQObqsDwZYUoo1CsL/NGvRPF+aAfKtDyZALe7CVyuI0="
];
```

Rebuild the system before you add the native package. Nix needs the cache during evaluation. The AppImage packages do not need this step.

## Add a release channel

Add the public flake to your system flake inputs:

```nix
inputs.odyssey.url = "github:odysseyarm/odyssey-nix";
```

To install Odyssey Desktop with its device permissions, add the following to your configuration:

```nix
imports = [ inputs.odyssey.nixosModules.default ];

services.odyssey = {
  enable = true;
  # Use the rolling prerelease instead of the default stable channel:
  # package = inputs.odyssey.packages.${pkgs.system}.nightly;
};
```

To let Desktop open Odyssey trackers, marker boards, and dongles over USB, the
module installs scoped udev rules for them and their USB update modes. The rules
give access to the active local session through `uaccess`. The module also
writes `/etc/odyssey/policy.json`. For a headless service, set
`services.odyssey.headless = true;` and add only its service account to the
`odyssey` group. The `odyssey` group lets its members open devices even
without a local session. The module does not grant access to J-Link probes or
YKUSH hubs.

Run `sudo nixos-rebuild switch` with your usual flake arguments. Afterwards,
disconnect and reconnect your devices. Restart any service whose group
membership changed, so that its group membership is re-evaluated.

### Check USB access

To check that Desktop can open your devices, run `lsusb -d 1915:` from a
terminal in the active desktop session. An ATS Lite reports `1915:5211` in
application mode and `1915:5221` in DFU mode. The legacy model uses `1915:5210`
and `1915:5220`, respectively.

Then check that you can open the device's USB node for reading and writing
without `sudo`. For example, for `Bus 003 Device 097`:

```sh
(exec 3<>/dev/bus/usb/003/097)
```

Use the bus and device numbers from your own output. If the command prints
nothing, the check passed. Repeat the check in DFU mode with the new device
number. `lsusb` can list a device that Desktop still can't open.

### Offline mode

To turn on offline mode, add this line to the same module:

```nix
services.odyssey.offline = true;
```

Offline mode is turned off by default. In both modes, Desktop updates devices
with the firmware that is installed with the package. Set `firmwarePackDir`
only to test a different firmware pack, and give it an absolute path. Policy
changes take effect the next time Desktop starts. For what a firmware pack
contains and which policy settings take precedence, see
[offline deployment](../../crates/odyssey-desktop/OFFLINE.md).

Your flake lock pins the channel you selected. To move to the channel's latest
release, run `nix flake update`, then rebuild the system. To install only the
package, without the policy or device rules, add
`inputs.odyssey.packages.${pkgs.system}.stable` to `environment.systemPackages`.
Without the device rules, Desktop may not be able to open your devices.

## Install a native package without the module

The release asset `odyssey-desktop-nixos-store-path.txt` names the native package. [Configure the binary cache](#configure-the-binary-cache) first. This method does not install the device rules or policy file.

Set `release` to the release you want and run the following commands while connected to the internet:

```sh
release=odyssey-desktop-vX.Y.Z # Or odyssey-desktop-nightly.
store_path=$(curl -fsSL "https://github.com/odysseyarm/odyssey/releases/download/$release/odyssey-desktop-nixos-store-path.txt")
nix copy --from https://cache.odysseyarm.com "$store_path"
nix profile install "$store_path"
```

Use a release that includes `odyssey-desktop-nixos-store-path.txt`. The public cache holds the finished, approved package, but not its private build dependencies. Before a release is published, its build checks the glibc interpreter of the NixOS package. For details, see [release gates](../development/releases.md#desktop-channels) and [`nix/desktop-nixos.nix`](../../nix/desktop-nixos.nix).
