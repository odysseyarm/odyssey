# Install on NixOS

Odyssey Desktop is available as a prebuilt NixOS package and as an AppImage-backed channel package. Both avoid access to private source repositories. The public [odyssey-nix flake](https://github.com/odysseyarm/odyssey-nix) currently supports `x86_64-linux` and marks its AppImage packages unfree.

## Add a release channel

Add the public flake to your system flake inputs:

```nix
inputs.odyssey.url = "github:odysseyarm/odyssey-nix";
```

Import the NixOS module to install Desktop with its device permissions:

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

For an offline deployment, add the machine policy to the same module:

```nix
services.odyssey.offline = true;
```

Offline mode defaults to `false`. Desktop updates devices from the firmware
installed with the package in either mode. Set `firmwarePackDir` only to test
another firmware pack; the configured path must be absolute. Changing the
policy takes effect when Desktop restarts. See
[offline deployment](../../crates/odyssey-desktop/OFFLINE.md) for pack contents
and policy precedence.

The flake lock pins the selected channel. Run `nix flake update` to advance the
input and then rebuild the system. To install only the package without policy or
device rules, use `inputs.odyssey.packages.${pkgs.system}.stable` in
`environment.systemPackages`.

## Install the native NixOS store output

Desktop releases attach `odyssey-desktop-nixos-store-path.txt`, which names the prebuilt native NixOS output. Add the public cache and signing key to NixOS configuration:

```nix
nix.settings.substituters = [ "https://cache.odysseyarm.com" ];
nix.settings.trusted-public-keys = [
  "odysseyarm-1:pQObqsDwZYUoo1CsL/NGvRPF+aAfKtDyZALe7CVyuI0="
];
```

Rebuild the system so the Nix daemon trusts the cache, then fetch and install the output named by a release asset:

```sh
release=odyssey-desktop-vX.Y.Z # Or odyssey-desktop-nightly.
store_path=$(curl -fsSL "https://github.com/odysseyarm/odyssey/releases/download/$release/odyssey-desktop-nixos-store-path.txt")
nix copy --from https://cache.odysseyarm.com "$store_path"
nix profile install "$store_path"
```

Use a release that includes the store-path asset. The output is cached as an approved finished package; its private build dependencies are not published in the public cache. Desktop release builds verify the NixOS package's glibc interpreter before publication. See [release gates](../development/releases.md#desktop-channels) and [`nix/desktop-nixos.nix`](../../nix/desktop-nixos.nix).
