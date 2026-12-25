# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Fixed

- The dongle reports an accessory as disconnected only once the Bluetooth link has closed. Before, connecting to the same accessory again right away could fail.
- Pairing a fourth tracker reports that the dongle is full and leaves the three paired ones alone. Before, one of them stopped connecting until the dongle was unplugged.
- Pairing always ends with a result. Before, when the dongle found a tracker but couldn't pair with it, the computer was never told, and the dongle kept trying that tracker until it was unplugged.
- Paired trackers keep their names when many other Bluetooth devices are nearby. Before, those devices filled the few places for names, and a tracker showed an old name or only its address.
- Trackers and accessories that connect at the same moment each wait their turn to pair or unlock. Before, only the first got through, and the others were disconnected and had to try again.
- The dongle finds markers and shot sensors, and pairs new trackers, while two or more of its paired trackers are off. Before, it kept trying to reach the missing trackers and never looked for anything else.
