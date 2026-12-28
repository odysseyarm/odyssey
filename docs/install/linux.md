# Install on Linux

This page installs the Odyssey Desktop AppImage and lets it open your devices over USB. On NixOS, follow [Install on NixOS](nixos.md) instead.

You need:

- a 64-bit x86 computer with glibc 2.39 or newer, for example Ubuntu 24.04, Debian 13 or Fedora 40
- a graphics driver with Vulkan
- a desktop session that systemd manages, as on those distributions

## Install the AppImage

1. Download `Odyssey-<version>-x86_64.AppImage` from the [releases](https://github.com/odysseyarm/odyssey/releases). You must have an internet connection to complete this step.
2. In a terminal, go to the folder with the download and make it executable. Replace `<version>` with the version you downloaded:

   ```sh
   chmod +x Odyssey-<version>-x86_64.AppImage
   ```

3. Start it:

   ```sh
   ./Odyssey-<version>-x86_64.AppImage
   ```

## USB access

Linux lets only the administrator open most USB devices. Until you install the udev rules for Odyssey devices, Odyssey lists a tracker or dongle that you plug in, but can't connect to it. The rules let the person who is logged in at the computer open Odyssey trackers, dongles and marker boards, also while they are in update mode.

The AppImage contains [the rules](../../crates/odyssey-usb/70-odyssey.rules). To install them:

1. Take the file out of the AppImage:

   ```sh
   ./Odyssey-<version>-x86_64.AppImage --appimage-extract usr/share/odyssey/70-odyssey.rules
   ```

2. Copy it to the folder for udev rules. This needs administrator rights. Keep the file's name, because udev reads the files in the order of their numbers:

   ```sh
   sudo install -m 644 squashfs-root/usr/share/odyssey/70-odyssey.rules /etc/udev/rules.d/
   ```

3. Load the rules:

   ```sh
   sudo udevadm control --reload-rules
   ```

4. Afterwards, disconnect and reconnect the device.

To check that it worked, open **Devices** in Odyssey. The device is listed without a message about USB rules.

The rules use `uaccess`, which gives access only to the person at the computer. They don't cover a session over SSH or a service.

## If a device still can't connect

- **Another program is using this device:** Only one program at a time can use a tracker or dongle. Close the other one, for example the Vision Tool or a second copy of Odyssey. The device then connects by itself.
- **The device isn't listed at all:** Try a different USB cable or port. Use a cable that supports data transfer.
