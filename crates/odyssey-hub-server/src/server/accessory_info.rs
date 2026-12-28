use odyssey_hub_common::accessory::{
    AccessoryInfo, AccessoryInfoMap, AccessoryRadio, AccessoryType,
};

/// Checks the settings a client sends for one accessory against the ones the hub has saved.
///
/// A client older than the hub cannot send back a type or radio it does not recognize, so the
/// saved value stays. Clients do not edit features, so an accessory of the same type keeps its
/// saved ones, including any the client did not know. After this returns `Ok`, no field is
/// `Unknown`.
pub(super) fn accept(
    info: &mut AccessoryInfo,
    saved: Option<&AccessoryInfo>,
) -> Result<(), &'static str> {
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

/// Runs [`accept`] on every entry of a replacement map. Entries absent from it stay absent.
pub(super) fn accept_map(
    incoming: &mut AccessoryInfoMap,
    saved: &AccessoryInfoMap,
) -> Result<(), &'static str> {
    incoming
        .iter_mut()
        .try_for_each(|(address, info)| accept(info, saved.get(address)))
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

    #[test]
    fn values_the_client_did_not_recognize_keep_their_saved_value() {
        let magazine = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
        let saved = AccessoryInfoMap::from([
            ([1; 6], dongle_board()),
            ([2; 6], magazine.clone()),
            ([3; 6], magazine.clone()),
        ]);
        let mut incoming = AccessoryInfoMap::from([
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
        accept_map(&mut incoming, &saved).expect("saved values fill the gaps");
        assert_eq!(
            incoming,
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
