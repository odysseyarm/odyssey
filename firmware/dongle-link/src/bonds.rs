/// Every place for a bond is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Puts `bond` after the older ones, in place of the one before it with the `same` peer.
///
/// # Errors
///
/// [`Full`] if other peers hold every place.
pub fn store<B>(slots: &mut [Option<B>], bond: B, same: impl Fn(&B) -> bool) -> Result<(), Full> {
    remove(slots, same);
    *slots.iter_mut().find(|slot| slot.is_none()).ok_or(Full)? = Some(bond);
    Ok(())
}

/// Removes the bond with the `same` peer and closes the gap, so that the bonds stay in the order
/// they were made. Returns whether there was one.
pub fn remove<B>(slots: &mut [Option<B>], same: impl Fn(&B) -> bool) -> bool {
    let Some(index) = slots
        .iter()
        .position(|slot| slot.as_ref().is_some_and(&same))
    else {
        return false;
    };
    slots[index] = None;
    slots[index..].rotate_left(1);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peer and its key.
    type Bond = (u8, u8);

    fn add(slots: &mut [Option<Bond>], bond: Bond) -> Result<(), Full> {
        store(slots, bond, |known| known.0 == bond.0)
    }

    #[test]
    fn a_removed_bond_makes_room_for_another() {
        let mut slots = [None; 3];
        for peer in 1..=3 {
            add(&mut slots, (peer, 0)).unwrap();
        }
        assert_eq!(add(&mut slots, (4, 0)), Err(Full));
        assert_eq!(slots, [Some((1, 0)), Some((2, 0)), Some((3, 0))]);

        assert!(!remove(&mut slots, |bond| bond.0 == 4));
        assert!(remove(&mut slots, |bond| bond.0 == 1));
        assert_eq!(slots, [Some((2, 0)), Some((3, 0)), None]);
        add(&mut slots, (4, 0)).unwrap();
        assert_eq!(slots, [Some((2, 0)), Some((3, 0)), Some((4, 0))]);
    }

    #[test]
    fn pairing_again_replaces_the_key_even_when_full() {
        let mut slots = [Some((1, 0)), Some((2, 0)), Some((3, 0))];
        add(&mut slots, (2, 9)).unwrap();
        assert_eq!(slots, [Some((1, 0)), Some((3, 0)), Some((2, 9))]);
    }
}
