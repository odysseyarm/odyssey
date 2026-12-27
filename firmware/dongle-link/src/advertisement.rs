//! What the dongle reads from advertisements and scan responses. Any device in range can send
//! them, so nothing here trusts a length.

use heapless::String;
use odyssey_protocol::accessory::Profile;
use odyssey_protocol::marker_control;

use crate::Name;

// Types of advertisement structures, from the Bluetooth SIG's Assigned Numbers.
const INCOMPLETE_SERVICE_UUIDS_128: u8 = 0x06;
const COMPLETE_SERVICE_UUIDS_128: u8 = 0x07;
const SHORTENED_LOCAL_NAME: u8 = 0x08;
const COMPLETE_LOCAL_NAME: u8 = 0x09;
const SERVICE_DATA_128: u8 = 0x21;
const MANUFACTURER_DATA: u8 = 0xff;

/// The company that a tracker names in pairing mode, Raytac.
const TRACKER_COMPANY: u16 = 0x068a;
/// What follows the company in the data of a tracker.
const TRACKER_PRODUCT: &[u8] = b"ATS";

/// The structures in `advertisement`, each as its type and data. Ends at the first length that is
/// zero or runs past the end.
fn structures(advertisement: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = advertisement;
    core::iter::from_fn(move || {
        let (&len, bytes) = rest.split_first()?;
        let (structure, next) = bytes.split_at_checked(len.into())?;
        let (&kind, data) = structure.split_first()?;
        rest = next;
        Some((kind, data))
    })
}

/// The local name without unprintable characters, or empty if there is none.
#[must_use]
pub fn local_name(advertisement: &[u8]) -> Name {
    let name = structures(advertisement)
        .find(|(kind, _)| matches!(*kind, SHORTENED_LOCAL_NAME | COMPLETE_LOCAL_NAME))
        .map_or(&[][..], |(_, name)| name);
    let mut text = String::new();
    for &byte in name.iter().take(text.capacity()) {
        if matches!(byte, b' '..=b'~') {
            let _ = text.push(byte.into());
        }
    }
    text
}

/// Whether the sender is a tracker in pairing mode.
#[must_use]
pub fn is_pairing_tracker(advertisement: &[u8]) -> bool {
    structures(advertisement)
        .filter(|(kind, _)| *kind == MANUFACTURER_DATA)
        .filter_map(|(_, data)| data.strip_prefix(&TRACKER_COMPANY.to_le_bytes()))
        .any(|product| product.starts_with(TRACKER_PRODUCT))
}

/// The kind of accessory that sent `advertisement`, going by its services or else its name.
#[must_use]
pub fn accessory_profile(advertisement: &[u8]) -> Option<Profile> {
    profile_of_services(advertisement)
        .or_else(|| profile_of_name(local_name(advertisement).as_bytes()))
}

fn profile_of_services(advertisement: &[u8]) -> Option<Profile> {
    structures(advertisement)
        .filter_map(|(kind, data)| match kind {
            INCOMPLETE_SERVICE_UUIDS_128 | COMPLETE_SERVICE_UUIDS_128 => Some(data),
            SERVICE_DATA_128 => data.get(..16),
            _ => None,
        })
        .flat_map(|data| data.as_chunks().0)
        .find_map(|service: &[u8; 16]| {
            [
                Profile::MarkerControlBoard,
                Profile::DryFireMag,
                Profile::MantisX,
            ]
            .into_iter()
            .find(|profile| *service == reversed(profile.service_uuid()))
        })
}

fn profile_of_name(name: &[u8]) -> Option<Profile> {
    let starts_with_mantis = name
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case(b"mantis"));
    if starts_with_mantis {
        Some(Profile::MantisX)
    } else if name
        .windows(10)
        .any(|part| part.eq_ignore_ascii_case(b"dryfiremag"))
    {
        Some(Profile::DryFireMag)
    } else if name.starts_with(b"Odyssey Marker") {
        Some(Profile::MarkerControlBoard)
    } else {
        None
    }
}

/// The seconds left in the pairing window that a marker board advertises.
#[must_use]
pub fn pairing_window(advertisement: &[u8]) -> Option<u8> {
    let service = reversed(marker_control::SERVICE_UUID);
    let state = structures(advertisement)
        .filter(|(kind, _)| *kind == SERVICE_DATA_128)
        .find_map(|(_, data)| data.strip_prefix(&service))?;
    marker_control::parse_pairing_state(state)
}

/// UUIDs are sent with the last byte first.
fn reversed(mut uuid: [u8; 16]) -> [u8; 16] {
    uuid.reverse();
    uuid
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// One structure: its length, type and data.
    fn structure(kind: u8, data: &[u8]) -> Vec<u8> {
        let len = u8::try_from(data.len() + 1).expect("a structure fits its length byte");
        [&[len, kind], data].concat()
    }

    #[test]
    fn structures_end_at_a_bad_length() {
        let list = |bytes: &[u8]| {
            structures(bytes)
                .map(|(kind, data)| (kind, data.to_vec()))
                .collect::<Vec<_>>()
        };
        assert_eq!(list(&[]), []);
        assert_eq!(list(&[0]), []);
        assert_eq!(list(&[1]), []);
        assert_eq!(list(&[1, 9]), [(9, vec![])]);
        let two = [2, 1, 6, 3, 9, b'a', b'b'];
        assert_eq!(list(&two), [(1, vec![6]), (9, b"ab".to_vec())]);
        // Cut short, the second one is not reported at all.
        assert_eq!(list(&two[..6]), [(1, vec![6])]);
        // A zero length ends the list, as in padded advertisements.
        assert_eq!(list(&[2, 1, 6, 0, 2, 1, 6]), [(1, vec![6])]);
        assert_eq!(list(&[255, 1, 6]), []);
    }

    #[test]
    fn local_name_keeps_printable_characters() {
        assert_eq!(local_name(b"\x02\x01\x06\x04\x09Ody"), "Ody");
        assert_eq!(local_name(b"\x04\x08Ody"), "Ody");
        assert_eq!(local_name(b"\x06\x09O\x00d\xffy"), "Ody");
        assert_eq!(local_name(b"\x02\x01\x06"), "");
        assert_eq!(local_name(b"\x05\x09Ody"), "");
        assert_eq!(local_name(&structure(9, &[b'x'; 40])), *"x".repeat(32));
    }

    #[test]
    fn a_pairing_tracker_names_company_and_product() {
        for product in [
            &b"\x8a\x06ATS"[..],
            b"\x8a\x06ATS-LEG",
            b"\x8a\x06ATS\x01\x02",
        ] {
            assert!(is_pairing_tracker(&structure(0xff, product)));
        }
        for other in [
            &b""[..],
            b"\x8a",
            b"\x8a\x06",
            b"\x8a\x06AT",
            b"\x06\x8aATS",
        ] {
            assert!(!is_pairing_tracker(&structure(0xff, other)), "{other:?}");
        }
        // The same bytes in another structure don't count, and a later one does.
        let mut data = structure(0x16, b"\x8a\x06ATS");
        assert!(!is_pairing_tracker(&data));
        data.extend(structure(0xff, b"\x4c\x00ATS"));
        assert!(!is_pairing_tracker(&data));
        data.extend(structure(0xff, b"\x8a\x06ATS"));
        assert!(is_pairing_tracker(&data));
        assert!(!is_pairing_tracker(&data[..data.len() - 1]));
    }

    #[test]
    fn accessories_are_known_by_name() {
        let profile = |name| accessory_profile(&structure(9, name));
        assert_eq!(profile(b"mAnTiSx"), Some(Profile::MantisX));
        assert_eq!(profile(b"DryFireMag"), Some(Profile::DryFireMag));
        assert_eq!(profile(b"My dryfiremag 2"), Some(Profile::DryFireMag));
        assert_eq!(
            profile(b"Odyssey Markers"),
            Some(Profile::MarkerControlBoard)
        );
        assert_eq!(profile(b"not-a-peer"), None);
        assert_eq!(profile(b"Manti"), None);
    }

    #[test]
    fn accessories_are_known_by_whole_service_uuids() {
        for profile in [
            Profile::MarkerControlBoard,
            Profile::DryFireMag,
            Profile::MantisX,
        ] {
            let service = reversed(profile.service_uuid());
            for kind in [6, 7, 0x21] {
                let mut data = structure(kind, &service);
                assert_eq!(accessory_profile(&data), Some(profile));
                assert_eq!(accessory_profile(&data[..17]), None);
                data[0] = 255;
                assert_eq!(accessory_profile(&data), None);
            }
            // Second in a list of services, but not in the data of another service.
            let second = [[0x55; 16], service].concat();
            assert_eq!(accessory_profile(&structure(7, &second)), Some(profile));
            assert_eq!(accessory_profile(&structure(0x21, &second)), None);
        }
    }

    #[test]
    fn pairing_window_needs_the_marker_service_and_a_valid_state() {
        let service = reversed(marker_control::SERVICE_UUID);
        let revision = odyssey_protocol::MARKER_PAIRING_STATE_REVISION;
        let state = |bytes: &[u8]| structure(0x21, &[&service, bytes].concat());

        let open = state(&[revision, marker_control::ENROLLMENT_SECONDS]);
        assert_eq!(pairing_window(&open), Some(180));
        assert_eq!(accessory_profile(&open), Some(Profile::MarkerControlBoard));
        assert_eq!(pairing_window(&state(&[revision, 0])), Some(0));
        for invalid in [
            &[][..],
            &[revision],
            &[revision, 181],
            &[revision + 1, 1],
            &[revision, 1, 0],
        ] {
            assert_eq!(pairing_window(&state(invalid)), None, "{invalid:?}");
        }
        for end in 0..open.len() {
            assert_eq!(pairing_window(&open[..end]), None);
        }
        let mut other = open.clone();
        other[2] ^= 1;
        assert_eq!(pairing_window(&other), None);
        let mut list = open;
        list[1] = 7;
        assert_eq!(pairing_window(&list), None);
        assert_eq!(pairing_window(&structure(9, b"Odyssey Marker")), None);
    }
}
