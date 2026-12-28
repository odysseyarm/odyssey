# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Data from the tracker takes less radio time, and accessories rarely take turns away from it. The dongle and the tracker both need this version or later for the shorter radio time.
- The dongle transmits at +3 dBm, as the trackers now do, for more range.
- A dongle works with one tracker and up to three accessories. Pairing another tracker replaces the one it has. If that pairing fails, the dongle goes back to the tracker it had. The dongle keeps its pairing in this update. If it had several trackers, it keeps one of them.
- When Odyssey is closed or the computer goes to sleep, the tracker stops sending within 10 seconds, so a tracker that you forget can turn itself off.
- The dongle and its tracker talk every 2.5 ms instead of every 7.5 ms, so the aim follows sooner. The dongle and the tracker both need this version or later. While a tracker is connected, updating a marker board through the dongle takes longer.

### Fixed

- The dongle reports an accessory as disconnected only once the Bluetooth link has closed. Before, connecting to the same accessory again right away could fail.
- Pairing always ends with a result. Before, when the dongle found a tracker but couldn't pair with it, the computer was never told, and the dongle kept trying that tracker until it was unplugged.
- Paired trackers keep their names when many other Bluetooth devices are nearby. Before, those devices filled the few places for names, and a tracker showed an old name or only its address.
- Trackers and accessories that connect at the same moment each wait their turn to pair or unlock. Before, only the first got through, and the others were disconnected and had to try again.
- The dongle finds markers and shot sensors, and pairs new trackers, while its tracker or accessories are off. Before, it could keep trying to reach missing devices and never look for anything else.
- The dongle can drop its pairing with a single marker board. It has six places, and without this a seventh board could never pair. The desktop app drops a board you no longer use when it needs the place.
- The computer always learns when a tracker connects or leaves. Before, the dongle could drop that message when many accessories were nearby, and the list stayed wrong until the next change.
- The dongle takes all requests that the computer may have open at once. Before, a few more while it saved something ended the connection to the computer.
- Only a program that asked for them gets messages about trackers that connect or leave. Before, the dongle kept sending them when the computer restarted without cutting its power.
- The dongle no longer connects an accessory for a computer that has just disconnected. Before, the accessory could stay busy until it was switched off.
- When the dongle can't save a tracker's new name or the removal of its pairing, it tells the computer. Before, it restarted and dropped every connection.
- The dongle keeps answering the computer when its tracker switches off or goes out of range. Before, if the computer was just sending a lot to the tracker, the dongle could stop answering until the tracker was back.
- A marker board pairs again with a dongle that still knows it. Before, the dongle reported an error every time, until the pairings on the board were cleared.
