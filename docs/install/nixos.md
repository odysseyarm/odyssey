# Install on NixOS

You can install Odyssey Desktop on NixOS from a release channel, which uses an AppImage-backed package, or as a prebuilt native NixOS package. Neither way needs access to private source repositories. The public [odyssey-nix flake](https://github.com/odysseyarm/odyssey-nix) supports `x86_64-linux` and marks its AppImage packages unfree.

## Add a release channel

Add the public flake to your system flake inputs:

```nix
inputs.odyssey.url = "github:odysseyarm/odyssey-nix";
```

To install Desktop with its device permissions, import the NixOS module and enable it:

```nix
imports = [ inputs.odyssey.nixosModules.default ];

services.odyssey = {
  enable = true;
  # Use the rolling prerelease instead of the default stable channel:
  # package = inputs.odyssey.packages.${pkgs.system}.nightly;
};
```

The module writes `/etc/odyssey/policy.json` and installs scoped udev rules for
Odyssey trackers, marker boards, dongles, and their USB update modes. Access is
granted to the active local session through `uaccess`. For a headless service,
set `services.odyssey.headless = true;` and add only its service account to the
`odyssey` group. Group members can open devices even without a local session.
The module does not grant access to J-Link probes or YKUSH hubs.

Run `sudo nixos-rebuild switch` with your usual flake arguments, then unplug
and reconnect the devices. Restart any service whose group membership changed.

### Check USB access

Run `lsusb -d 1915:` from a terminal in the active desktop session. An ATS Lite
reports `1915:5211` in application mode and `1915:5221` in DFU mode. The legacy
model uses `1915:5210` and `1915:5220`, respectively.

For `Bus 003 Device 097`, check that you can open the USB node for reading and
writing without `sudo`:

```sh
(exec 3<>/dev/bus/usb/003/097)
```

Use the bus and device numbers from your own output. A successful open exits
silently. Repeat the check in DFU mode with the new device number. Listing a
device alone does not prove that Desktop can open it.

### Offline mode

For an offline deployment, turn on offline mode in the machine policy. Add this line to the same module:

```nix
services.odyssey.offline = true;
```

Offline mode is `false` by default. In both modes, Desktop updates devices with
the firmware that is installed with the package. Set `firmwarePackDir` only to
test a different firmware pack, and give it an absolute path. Policy changes
take effect the next time Desktop starts. For what a firmware pack contains and
which policy settings take precedence, see
[offline deployment](../../crates/odyssey-desktop/OFFLINE.md).

Your flake lock pins the channel you selected. To move to the channel's latest
release, run `nix flake update`, then rebuild the system. To install only the
package, without the policy or device rules, add
`inputs.odyssey.packages.${pkgs.system}.stable` to `environment.systemPackages`.

## Install the prebuilt native package

Desktop releases include `odyssey-desktop-nixos-store-path.txt`, a file that names the store path of the prebuilt native NixOS package. Before you install it, add the public cache and its signing key to your NixOS configuration:

```nix
nix.settings.substituters = [ "https://cache.odysseyarm.com" ];
nix.settings.trusted-public-keys = [
  "odysseyarm-1:pQObqsDwZYUoo1CsL/NGvRPF+aAfKtDyZALe7CVyuI0="
];
```

Rebuild the system so the Nix daemon trusts the cache. To download and install the package that a release names, set `release` to the release you want and run the following commands. You must have an internet connection to complete this step:

```sh
release=odyssey-desktop-vX.Y.Z # Or odyssey-desktop-nightly.
store_path=$(curl -fsSL "https://github.com/odysseyarm/odyssey/releases/download/$release/odyssey-desktop-nixos-store-path.txt")
nix copy --from https://cache.odysseyarm.com "$store_path"
nix profile install "$store_path"
```

Use a release that includes `odyssey-desktop-nixos-store-path.txt`. The public cache holds the finished, approved package, but not its private build dependencies. Before a release is published, its build checks the glibc interpreter of the NixOS package. For details, see [release gates](../development/releases.md#desktop-channels) and [`nix/desktop-nixos.nix`](../../nix/desktop-nixos.nix).
