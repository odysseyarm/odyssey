//! Names and text pictures of the USB products the `devices` console recognizes.

const LITE1: &str = "           ▄▄▄▄▄▄▄▄▄▄▄▄▄▄
        ▄██░░░░░░░░░░░░░░██▄
       ██░░╭────╮  ╭────╮░░██
       ██░░│ ◉  │  │  ◉ │░░██
       ██░░╰────╯  ╰────╯░░██
       ██░░░░  ODYSSEY  ░░░██
       ╰██░░░░ LITE 1 ░░░░██╯
         ▀████████████████▀
              ║ USB ║
              ╚═════╝";

const LEGACY_LITE: &str = "        ╭────────────────────╮
       ╱░░░░░░░░░░░░░░░░░░░░╱│
      ╭────────────────────╮░│
      │  ╭─────╮ ╭─────╮   │░│
      │  │  ◉  │ │  ◉  │   │░│
      │  ╰─────╯ ╰─────╯   │░│
      │     ATS LITE       │░╯
      ╰────────┬───┬───────╯
               │USB│
               ╰───╯";

const VM: &str = "       ╭──────────────────────╮
      ╱▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒╱│
     ╭──────────────────────╮▒│
     │  ╭─────╮  ╭─────╮    │▒│
     │  │  ◉  │  │  ◉  │    │▒│
     │  ╰─────╯  ╰─────╯    │▒│
     │      ATS VM          │▒│
     │  ▪ ▪ ▪ ▪ ▪ ▪ ▪ ▪     │▒╯
     ╰─────────┬────┬───────╯
               ╰────╯";

const DONGLE: &str = "                ╭──────╮
                │ ▪  ▪ │
                │ USB  │
          ╭─────┴──────┴─────╮
          │░░░░░░░░░░░░░░░░░│
          │░░  ODYSSEY   ░░░│
          │░░   DONGLE   ░░░│
          │░░░░░░░░░░░░░░ ● │
          ╰─────────────────╯
                ╲ ╲ ╲";

const MARKER: &str = "      ╔══╦══╦══╦══╦══╦══╦══╗
      ║● ║● ║● ║● ║● ║● ║● ║
      ╠══╩══╩══╩══╩══╩══╩══╣
      ║░░░░ MARKER CONTROL ░║
      ║░░░ ╭──────────╮ ░░░║
      ║░░░ ┤  nRF52   ├ ░░░║
      ║░░░ ╰──────────╯ ░░░║
      ║░ ● LED      USB ░░░║
      ╚════════════╤═══╤═══╝
                   ╰───╯";

const DK: &str = "      ╔══╤════╤══════════════╗
      ║░ │USB │ ░╭───────╮░░║
      ║░ ╰────╯ ░│J-LINK │░░║
      ║░░░░░░░░░ ╰───────╯░░║
      ╠▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪▪╣
      ║▪░░ ┌┬┬┬┬┬┬┐ ░░░░░▪║
      ║▪░░ ├ nRF  ┤ ░░░░░▪║
      ║▪░░ └┴┴┴┴┴┴┘ ░░░░░▪║
      ║░ ● ● ● ●   ◯ ◯ ░░░║
      ╚═════════════════════╝";

const JLINK: &str = "              ┌┬┬┬┬┬┬┬┬┐
              │ DEBUG  │
        ╭─────┴────────┴─────╮
       ╱▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒╱│
      ╭─────────────────────╮▒│
      │    SEGGER           │▒│
      │        J-LINK       │▒│
      │                 ●   │▒╯
      ╰─────────┬───┬───────╯
                ╰USB╯";

pub(super) fn supported(vid: u16, pid: u16) -> bool {
    vid == 0x1366
        || (vid == 0x1915 && matches!(pid, 0x520f | 0x5210..=0x5213 | 0x5220 | 0x5221 | 0x5223))
}

pub(super) fn describe(vid: u16, pid: u16, product: &str) -> (&'static str, &'static str) {
    if vid == 0x1915 {
        return match pid {
            0x5211 => ("ATS Lite1", LITE1),
            0x5210 => ("Legacy ATS Lite", LEGACY_LITE),
            0x520f => ("Legacy ATS VM", VM),
            0x5212 => ("Odyssey Dongle", DONGLE),
            0x5213 => ("Marker Control Board", MARKER),
            0x5220 => ("Legacy ATS Lite bootloader", LEGACY_LITE),
            0x5221 => ("ATS Lite1 bootloader", LITE1),
            0x5223 => ("Marker Control Board bootloader", MARKER),
            _ => ("Unknown Nordic USB device", DK),
        };
    }
    if vid == 0x1366 {
        let target = ["nrf52840", "nrf52833", "nrf5340", "nrf54l15", "nrf54h20"]
            .into_iter()
            .find(|target| {
                product
                    .as_bytes()
                    .windows(target.len())
                    .any(|window| window.eq_ignore_ascii_case(target.as_bytes()))
            });
        return match target {
            Some("nrf52840") => ("Nordic nRF52840 DK", DK),
            Some("nrf52833") => ("Nordic nRF52833 DK", DK),
            Some("nrf5340") => ("Nordic nRF5340 DK", DK),
            Some("nrf54l15") => ("Nordic nRF54L15 DK", DK),
            Some("nrf54h20") => ("Nordic nRF54H20 DK", DK),
            _ => ("SEGGER J-Link probe", JLINK),
        };
    }
    ("Unknown USB device", "")
}

#[cfg(test)]
mod tests {
    use super::{describe, supported};

    #[test]
    fn inventory_accepts_products_bootloaders_and_probes_not_unrelated_usb() {
        for pid in [
            0x520f, 0x5210, 0x5211, 0x5212, 0x5213, 0x5220, 0x5221, 0x5223,
        ] {
            assert!(supported(0x1915, pid), "Odyssey PID {pid:04x}");
        }
        assert!(supported(0x1366, 0x1051));
        assert!(
            !supported(0x1915, 0xffff),
            "Nordic VID alone is not Odyssey"
        );
        assert!(!supported(0x046d, 0xc31c), "keyboard");
        assert!(!supported(0x2109, 0x2817), "hub stays in power view only");
        assert!(!supported(0x1234, 0x5211), "PID without Odyssey VID");
    }

    #[test]
    fn classifies_odyssey_ids_without_confusing_lite1_enum_name() {
        assert_eq!(describe(0x1915, 0x5211, "AtsPro").0, "ATS Lite1");
        assert_eq!(describe(0x1915, 0x5210, "").0, "Legacy ATS Lite");
        assert_eq!(describe(0x1915, 0x520f, "").0, "Legacy ATS VM");
        assert_eq!(describe(0x1915, 0x5221, "").0, "ATS Lite1 bootloader");
    }

    #[test]
    fn jlink_pid_never_implies_dk_target() {
        assert_eq!(describe(0x1366, 0x0105, "J-Link").0, "SEGGER J-Link probe");
        assert_eq!(
            describe(0x1366, 0x0105, "Nordic nRF5340 DK").0,
            "Nordic nRF5340 DK"
        );
    }
}
