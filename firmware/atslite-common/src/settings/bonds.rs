//! The bonds that a tracker stores, and what they look like to the BLE host.

use cfg_noodle::minicbor::{self, CborLen, Decode, Encode};
use defmt::Format;
use odyssey_protocol::control::MAX_BONDS;
use slot_table::Slot;

pub type BleBondSettings = odyssey_protocol::control::BondEntry;

/// No slot can take the bond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Format)]
pub struct BondsFull;

/// Every bond slot. An entry with `is_bonded == false` is free.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub(super) struct BleBonds {
    #[n(0)]
    slots: [BleBondSettings; MAX_BONDS],
    /// Address kinds parallel to `slots`; `None` keeps legacy untyped bonds ambiguous.
    #[n(1)]
    address_kinds: Option<[Option<u8>; MAX_BONDS]>,
}

impl Default for BleBonds {
    fn default() -> Self {
        Self {
            slots: [ble_bond_default(); MAX_BONDS],
            address_kinds: None,
        }
    }
}

impl BleBonds {
    pub(super) fn is_empty(&self) -> bool {
        self.slots.iter().all(|slot| !slot.is_bonded)
    }

    pub(super) fn is_full(&self) -> bool {
        self.slots.iter().all(|slot| slot.is_bonded)
    }

    /// The bonds for the BLE host. One whose address kind is unknown comes once for each kind.
    pub(super) fn infos(
        &self,
    ) -> impl Iterator<Item = trouble_host::prelude::BondInformation> + '_ {
        self.iter()
            .flat_map(|(bond, kind)| ble_bond_to_bond_infos(bond, kind))
    }

    /// Replaces the bond of the same host or fills a free slot. An unknown `address_kind` keeps the
    /// one that is known for this host.
    ///
    /// # Errors
    ///
    /// Returns [`BondsFull`] when `entry` is a new host and every slot is in use. Nothing changes.
    pub(super) fn store(
        &mut self,
        entry: BleBondSettings,
        address_kind: Option<u8>,
    ) -> Result<(), BondsFull> {
        let mut relation = [Slot::Free; MAX_BONDS];
        for (relation, (slot, kind)) in relation.iter_mut().zip(self.iter()) {
            let same = ble_bond_to_bond_infos(&entry, address_kind).any(|new| {
                ble_bond_to_bond_infos(slot, kind)
                    .any(|stored| stored.identity.match_identity(&new.identity))
            });
            if same {
                *relation = Slot::Same;
            } else if slot.is_bonded {
                *relation = Slot::Other;
            }
        }
        let index = slot_table::slot_for(&relation).ok_or(BondsFull)?;
        let known_kind = match relation[index] {
            Slot::Same => self.address_kinds.and_then(|kinds| kinds[index]),
            Slot::Free | Slot::Other => None,
        };
        self.set(index, entry, address_kind.or(known_kind));
        Ok(())
    }

    /// Removes the bond whose identity address is `bd_addr`. Returns whether there was one.
    pub(super) fn remove(&mut self, bd_addr: [u8; 6]) -> bool {
        let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.is_bonded && slot.bd_addr == bd_addr)
        else {
            return false;
        };
        self.set(index, ble_bond_default(), None);
        true
    }

    /// Notes the address kind of a stored bond that the host just used, if it was unknown. Returns
    /// whether it was.
    pub(super) fn learn_address(
        &mut self,
        observed: &trouble_host::prelude::BondInformation,
    ) -> bool {
        let Some(index) = self.untyped_index(observed) else {
            return false;
        };
        let kind = observed.identity.addr.kind.as_raw();
        self.set(index, self.slots[index], Some(kind));
        true
    }

    fn untyped_index(&self, observed: &trouble_host::prelude::BondInformation) -> Option<usize> {
        self.iter().position(|(bond, kind)| {
            kind.is_none()
                && ble_bond_to_bond_infos(bond, None).any(|candidate| candidate == *observed)
        })
    }

    /// Each slot with the address kind of its bond, which is unknown if earlier firmware stored it.
    fn iter(&self) -> impl Iterator<Item = (&BleBondSettings, Option<u8>)> {
        let kinds = self.address_kinds.unwrap_or([None; MAX_BONDS]);
        self.slots.iter().zip(kinds)
    }

    /// Changes a slot with both of its halves, so that no bond gets the address kind of another.
    fn set(&mut self, index: usize, bond: BleBondSettings, address_kind: Option<u8>) {
        self.slots[index] = bond;
        self.address_kinds.get_or_insert([None; MAX_BONDS])[index] = address_kind;
    }
}

pub(super) fn ble_bond_default() -> BleBondSettings {
    BleBondSettings {
        bd_addr: [0; 6],
        ltk: [0; 16],
        security_level: 0,
        is_bonded: false,
        irk: None,
    }
}

pub(super) fn ble_bond_from_bond_info(
    info: &trouble_host::prelude::BondInformation,
) -> BleBondSettings {
    let mut bd_addr = [0u8; 6];
    bd_addr.copy_from_slice(info.identity.addr.addr.raw());
    BleBondSettings {
        bd_addr,
        ltk: info.ltk.to_le_bytes(),
        security_level: match info.security_level {
            trouble_host::prelude::SecurityLevel::NoEncryption => 0,
            trouble_host::prelude::SecurityLevel::Encrypted => 1,
            trouble_host::prelude::SecurityLevel::EncryptedAuthenticated => 2,
        },
        is_bonded: info.is_bonded,
        irk: info.identity.irk.map(|irk| irk.to_le_bytes()),
    }
}

fn ble_bond_to_bond_infos(
    b: &BleBondSettings,
    address_kind: Option<u8>,
) -> impl Iterator<Item = trouble_host::prelude::BondInformation> + '_ {
    let stored_irk = b
        .irk
        .and_then(trouble_host::prelude::IdentityResolvingKey::from_le_bytes);
    let invalid_irk = b.irk.is_some() && stored_irk.is_none();
    let address_kinds = match (b.is_bonded, invalid_irk, address_kind) {
        (false, _, _) | (true, true, _) => [(None, false), (None, false)],
        (true, false, Some(kind)) => [(Some(kind), true), (None, false)],
        (true, false, None) => [
            (
                Some(trouble_host::prelude::AddrKind::PUBLIC.as_raw()),
                false,
            ),
            (Some(trouble_host::prelude::AddrKind::RANDOM.as_raw()), true),
        ],
    };
    address_kinds
        .into_iter()
        .filter_map(move |(kind, include_irk)| {
            let kind = kind?;
            Some(trouble_host::prelude::BondInformation {
                identity: trouble_host::prelude::Identity {
                    addr: trouble_host::prelude::Address::new(
                        trouble_host::prelude::AddrKind::new(kind),
                        trouble_host::prelude::BdAddr::new(b.bd_addr),
                    ),
                    irk: if include_irk { stored_irk } else { None },
                },
                security_level: match b.security_level {
                    0 => trouble_host::prelude::SecurityLevel::NoEncryption,
                    1 => trouble_host::prelude::SecurityLevel::Encrypted,
                    2 => trouble_host::prelude::SecurityLevel::EncryptedAuthenticated,
                    _ => trouble_host::prelude::SecurityLevel::NoEncryption,
                },
                is_bonded: b.is_bonded,
                ltk: trouble_host::prelude::LongTermKey::from_le_bytes(b.ltk),
            })
        })
}

#[cfg(test)]
mod tests {
    use trouble_host::prelude::{
        AddrKind, Address, BdAddr, BondInformation, Identity, IdentityResolvingKey, LongTermKey,
        SecurityLevel,
    };

    use super::*;

    fn bond(kind: AddrKind, key: u8) -> BondInformation {
        BondInformation::new(
            Identity {
                addr: Address::new(kind, BdAddr::new([1, 2, 3, 4, 5, 6])),
                irk: Some(IdentityResolvingKey::from_le_bytes([7; 16]).unwrap()),
            },
            LongTermKey::from_le_bytes([key; 16]),
            SecurityLevel::EncryptedAuthenticated,
            true,
        )
    }

    fn same_slots(a: &BleBonds, b: &BleBonds) -> bool {
        a.slots.iter().zip(&b.slots).all(|(a, b)| {
            a.bd_addr == b.bd_addr
                && a.ltk == b.ltk
                && a.security_level == b.security_level
                && a.is_bonded == b.is_bonded
                && a.irk == b.irk
        })
    }

    #[derive(Encode)]
    struct LegacyBleBonds {
        #[n(0)]
        slots: [BleBondSettings; MAX_BONDS],
    }

    #[test]
    fn old_cbor_without_address_kinds_decodes_as_unknown() {
        let mut output = [0; 256];
        let remaining = {
            let mut encoder = minicbor::Encoder::new(&mut output[..]);
            encoder
                .encode(LegacyBleBonds {
                    slots: [ble_bond_default(); MAX_BONDS],
                })
                .unwrap();
            encoder.into_writer().len()
        };
        let encoded = &output[..output.len() - remaining];
        let decoded: BleBonds = minicbor::decode(encoded).unwrap();
        assert_eq!(decoded.address_kinds, None);
    }

    #[test]
    fn untyped_bonds_expand_to_both_address_kinds_at_full_capacity() {
        let entry = ble_bond_from_bond_info(&bond(AddrKind::PUBLIC, 1));
        let bonds = BleBonds {
            slots: [entry; MAX_BONDS],
            address_kinds: None,
        };
        let mut candidates = ble_bond_to_bond_infos(&entry, None);
        let public_alias = candidates.next().unwrap();
        let random_alias = candidates.next().unwrap();
        assert_eq!(public_alias.identity.irk, None);
        assert_eq!(
            random_alias.identity.irk,
            entry.irk.and_then(IdentityResolvingKey::from_le_bytes)
        );
        assert_eq!(ble_bond_to_bond_infos(&entry, None).count(), 2);
        assert_eq!(
            ble_bond_to_bond_infos(&entry, Some(AddrKind::PUBLIC.as_raw())).count(),
            1
        );
        assert_eq!(bonds.infos().count(), 2 * MAX_BONDS);
    }

    #[test]
    fn address_learning_requires_exact_candidate_and_preserves_entry() {
        let observed = bond(AddrKind::RANDOM, 1);
        let entry = ble_bond_from_bond_info(&observed);
        let mut untyped = BleBonds::default();
        untyped.slots[0] = entry;
        let wrong_key = bond(AddrKind::RANDOM, 2);
        assert_eq!(untyped.untyped_index(&wrong_key), None);
        let wrong_security = BondInformation {
            security_level: SecurityLevel::Encrypted,
            ..observed.clone()
        };
        assert_eq!(untyped.untyped_index(&wrong_security), None);

        for candidate in ble_bond_to_bond_infos(&entry, None) {
            assert_eq!(untyped.untyped_index(&candidate), Some(0));
            let mut learned = untyped.clone();
            assert!(learned.learn_address(&candidate));
            assert!(same_slots(&learned, &untyped));
            assert_eq!(
                learned.address_kinds.unwrap()[0],
                Some(candidate.identity.addr.kind.as_raw())
            );
            assert!(!learned.learn_address(&candidate));
            let typed_candidate =
                ble_bond_to_bond_infos(&learned.slots[0], learned.address_kinds.unwrap()[0])
                    .next()
                    .unwrap();
            assert_eq!(typed_candidate.identity.irk, observed.identity.irk);
        }

        let typed = BleBonds {
            slots: [entry; MAX_BONDS],
            address_kinds: Some([Some(AddrKind::RANDOM.as_raw()); MAX_BONDS]),
        };
        assert_eq!(typed.untyped_index(&observed), None);
    }

    #[test]
    fn invalid_persisted_irk_does_not_downgrade_to_unresolved_bond() {
        let mut entry = ble_bond_default();
        entry.is_bonded = true;
        entry.irk = Some([0; 16]);
        assert_eq!(ble_bond_to_bond_infos(&entry, None).count(), 0);
    }

    #[test]
    fn a_reused_slot_does_not_keep_the_address_kind_of_the_old_bond() {
        let old = bond(AddrKind::RANDOM, 1);
        let entry = ble_bond_from_bond_info(&old);
        let kind = Some(AddrKind::RANDOM.as_raw());
        let mut bonds = BleBonds::default();
        bonds.store(entry, kind).unwrap();
        assert_eq!(bonds.iter().next().unwrap().1, kind);
        // The same host again, this time from a request that doesn't say the kind.
        bonds.store(entry, None).unwrap();
        assert_eq!(bonds.iter().next().unwrap().1, kind);

        assert!(bonds.remove(entry.bd_addr));
        assert!(bonds.is_empty());
        let other = BleBondSettings {
            bd_addr: [9; 6],
            irk: None,
            ..entry
        };
        bonds.store(other, None).unwrap();
        let (stored, kind) = bonds.iter().next().unwrap();
        assert_eq!((stored.bd_addr, kind), (other.bd_addr, None));
    }
}
