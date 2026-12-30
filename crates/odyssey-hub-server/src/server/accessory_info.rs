//! What the calls of a client do to the saved accessories.

use odyssey_hub_common::accessory::{
    AccessoryAssignment, AccessoryInfo, AccessoryInfoMap, AccessoryRadio, AccessoryType,
    NewAccessory,
};
use odyssey_hub_server_interface as wire;

use crate::accessory_store::AccessoryEditError;

pub(super) fn forget(
    accessories: &mut AccessoryInfoMap,
    address: [u8; 6],
) -> Result<(), AccessoryEditError> {
    let forgotten = accessories.remove(&address);
    forgotten.map(drop).ok_or(AccessoryEditError::NotFound)
}

pub(super) fn assign(
    accessories: &mut AccessoryInfoMap,
    address: [u8; 6],
    assignment: Option<AccessoryAssignment>,
) -> Result<(), AccessoryEditError> {
    let info = accessories
        .get_mut(&address)
        .ok_or(AccessoryEditError::NotFound)?;
    Ok(info.assign(assignment)?)
}

/// Adds an accessory that was just paired. One that was paired before keeps what it belongs to.
#[expect(
    clippy::unnecessary_wraps,
    reason = "it has the form of the other edits"
)]
pub(super) fn pair(
    accessories: &mut AccessoryInfoMap,
    address: [u8; 6],
    new: NewAccessory,
) -> Result<(), AccessoryEditError> {
    let mut info = AccessoryInfo::from(new);
    if let Some(saved) = accessories.remove(&address)
        && saved.ty == info.ty
    {
        info = AccessoryInfo {
            name: info.name,
            radio: info.radio,
            ..saved
        };
    }
    accessories.insert(address, info);
    Ok(())
}

/// Puts the accessories of a client in place of the saved ones.
///
/// A client older than the hub can't send back what it doesn't know, so that stays as it is saved.
pub(super) fn replace(
    accessories: &mut AccessoryInfoMap,
    incoming: wire::AccessoryInfoMap,
) -> Result<(), AccessoryEditError> {
    // Such a client is from before accessories had a radio.
    let without_radio: Vec<_> = incoming
        .accessory_info_map
        .iter()
        .filter(|(_, info)| info.radio.is_none())
        .map(|(key, _)| *key)
        .collect();
    let mut incoming = AccessoryInfoMap::try_from(incoming).map_err(AccessoryEditError::Invalid)?;
    for (address, info) in &mut incoming {
        let saved = accessories.get(address);
        let [a, b, c, d, e, f] = *address;
        if let Some(saved) = saved
            && without_radio.contains(&u64::from_le_bytes([a, b, c, d, e, f, 0, 0]))
        {
            info.radio.clone_from(&saved.radio);
        }
        accept(info, saved).map_err(AccessoryEditError::Invalid)?;
    }
    *accessories = incoming;
    Ok(())
}

/// Checks the settings a client sends for one accessory against the ones the hub has saved.
///
/// The type and radio stay as they are saved if the client doesn't recognize them. Clients do not
/// edit features, so an accessory of the same type keeps its saved ones, including any the client did
/// not know. After this returns `Ok`, no field is `Unknown`.
fn accept(info: &mut AccessoryInfo, saved: Option<&AccessoryInfo>) -> Result<(), &'static str> {
    if info.screen_id.is_some_and(|id| !id.is_tracked()) {
        return Err("screen id out of range");
    }
    if info.ty == AccessoryType::Unknown {
        info.ty = saved.ok_or("unknown accessory type")?.ty;
    }
    if info.radio == AccessoryRadio::Unknown {
        info.radio
            .clone_from(&saved.ok_or("unknown accessory radio kind")?.radio);
    }
    if let Some(saved) = saved.filter(|saved| saved.ty == info.ty) {
        info.features.clone_from(&saved.features);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use odyssey_common::ScreenId;

    use super::*;

    fn dongle_board() -> AccessoryInfo {
        AccessoryInfo {
            radio: AccessoryRadio::Dongle { id: "A".to_owned() },
            ..AccessoryInfo::with_defaults("board", AccessoryType::MarkerControlBoard)
        }
    }

    fn replaced(mut saved: AccessoryInfoMap, incoming: wire::AccessoryInfoMap) -> AccessoryInfoMap {
        replace(&mut saved, incoming).expect("saved values fill the gaps");
        saved
    }

    /// SDK 0.3.0 doesn't know the radio of an accessory.
    #[test]
    fn a_client_from_before_radios_leaves_the_radio() {
        let mut magazine = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
        magazine.radio = AccessoryRadio::Dongle {
            id: "A1".to_owned(),
        };
        let new = AccessoryInfo::with_defaults("new", AccessoryType::MantisX);
        let saved = AccessoryInfoMap::from([([1; 6], magazine.clone())]);
        let expected = AccessoryInfoMap::from([([1; 6], magazine), ([2; 6], new)]);
        let mut incoming = wire::AccessoryInfoMap::from(expected.clone());
        for info in incoming.accessory_info_map.values_mut() {
            info.radio = None;
        }
        assert_eq!(replaced(saved, incoming), expected);
    }

    #[test]
    fn an_accessory_that_is_paired_again_keeps_what_it_belongs_to() {
        let board = AccessoryInfo {
            screen_id: Some(ScreenId::new(2)),
            ..dongle_board()
        };
        let mut accessories = AccessoryInfoMap::from([([1; 6], board.clone())]);
        let mut new = NewAccessory {
            name: "renamed".to_owned(),
            ty: AccessoryType::MarkerControlBoard,
            radio: AccessoryRadio::System,
        };
        pair(&mut accessories, [1; 6], new.clone()).unwrap();
        let expected = AccessoryInfo {
            name: "renamed".to_owned(),
            radio: AccessoryRadio::System,
            ..board
        };
        assert_eq!(accessories[&[1; 6]], expected);

        new.ty = AccessoryType::DryFireMag;
        pair(&mut accessories, [1; 6], new.clone()).unwrap();
        assert_eq!(accessories[&[1; 6]], new.into(), "it is something else");
    }

    #[test]
    fn a_change_leaves_the_other_accessories_alone() {
        let other = AccessoryInfo::with_defaults("other", AccessoryType::MantisX);
        let mut accessories =
            AccessoryInfoMap::from([([1; 6], dongle_board()), ([2; 6], other.clone())]);
        let screen = AccessoryAssignment::Screen(ScreenId::new(2));
        assign(&mut accessories, [1; 6], Some(screen)).unwrap();
        assert_eq!(accessories[&[1; 6]].screen_id, Some(ScreenId::new(2)));
        assert_eq!(accessories[&[2; 6]], other);
        forget(&mut accessories, [1; 6]).unwrap();
        assert_eq!(accessories, AccessoryInfoMap::from([([2; 6], other)]));

        for missing in [
            assign(&mut accessories, [1; 6], None),
            forget(&mut accessories, [1; 6]),
        ] {
            assert!(matches!(missing, Err(AccessoryEditError::NotFound)));
        }
    }

    #[test]
    fn values_the_client_did_not_recognize_keep_their_saved_value() {
        let magazine = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
        let saved = AccessoryInfoMap::from([
            ([1; 6], dongle_board()),
            ([2; 6], magazine.clone()),
            ([3; 6], magazine.clone()),
        ]);
        let incoming = AccessoryInfoMap::from([
            (
                [1; 6],
                AccessoryInfo {
                    name: "renamed".to_owned(),
                    ty: AccessoryType::Unknown,
                    radio: AccessoryRadio::Unknown,
                    ..dongle_board()
                },
            ),
            (
                [2; 6],
                AccessoryInfo {
                    features: std::collections::HashSet::new(),
                    ..magazine.clone()
                },
            ),
        ]);
        assert_eq!(
            replaced(saved, incoming.into()),
            AccessoryInfoMap::from([
                (
                    [1; 6],
                    AccessoryInfo {
                        name: "renamed".to_owned(),
                        ..dongle_board()
                    },
                ),
                ([2; 6], magazine),
            ])
        );
    }

    #[test]
    fn known_edits_replace_the_saved_values() {
        let mut edited = AccessoryInfo::with_defaults("mantis", AccessoryType::MantisX);
        let expected = edited.clone();
        accept(&mut edited, Some(&dongle_board())).expect("known values are accepted");
        assert_eq!(edited, expected);
    }

    #[test]
    fn unknown_values_without_a_saved_accessory_are_refused() {
        for mut info in [
            AccessoryInfo {
                ty: AccessoryType::Unknown,
                ..dongle_board()
            },
            AccessoryInfo {
                radio: AccessoryRadio::Unknown,
                ..dongle_board()
            },
        ] {
            accept(&mut info, None).expect_err("there is no saved value to keep");
        }
    }

    #[test]
    fn screens_past_the_last_one_are_refused() {
        for (screen_id, accepted) in [
            (odyssey_common::MAX_SCREEN_ID, true),
            (odyssey_common::MAX_SCREEN_ID + 1, false),
            (u8::MAX, false),
        ] {
            let mut info = AccessoryInfo {
                screen_id: Some(ScreenId::new(screen_id)),
                ..dongle_board()
            };
            assert_eq!(accept(&mut info, None).is_ok(), accepted, "{screen_id}");
        }
    }
}
