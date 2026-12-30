//! What the calls do to the saved accessories.

use odyssey_hub_common::accessory::{
    AccessoryAssignment, AccessoryInfo, AccessoryInfoMap, NewAccessory,
};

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

#[cfg(test)]
mod tests {
    use odyssey_common::ScreenId;
    use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryType};

    use super::*;

    fn dongle_board() -> AccessoryInfo {
        AccessoryInfo {
            radio: AccessoryRadio::Dongle { id: "A".to_owned() },
            ..AccessoryInfo::with_defaults("board", AccessoryType::MarkerControlBoard)
        }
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
}
