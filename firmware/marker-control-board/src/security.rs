//! Owner bond storage for the marker board.
//!
//! One owner bond is kept in two alternating flash pages. Each record carries a generation, and
//! the newest one that decodes is the owner.

use embedded_storage_async::nor_flash::NorFlash;

pub const BOND_PAGE_SIZE: u32 = 4096;
const MCB1: [u8; 4] = *b"MCB1";
const MCB2: [u8; 4] = *b"MCB2";
const RECORD_SIZE: usize = 92;

/// Address kind of a BLE owner identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerAddressKind {
    /// Public identity address.
    Public,
    /// Random static identity address.
    Random,
}

/// How the link was secured when the bond was made. The numbers are the ones in flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BondSecurity {
    Encrypted = 1,
    /// Encrypted, and protected against a third party between the two while pairing.
    Authenticated = 2,
}

impl BondSecurity {
    fn from_stored(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Encrypted),
            2 => Some(Self::Authenticated),
            _ => None,
        }
    }
}

#[cfg_attr(
    not(test),
    expect(
        missing_debug_implementations,
        reason = "Debug output would expose persisted BLE keys"
    )
)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OwnerBond {
    pub address: [u8; 6],
    pub address_kind: Option<OwnerAddressKind>,
    pub ltk: [u8; 16],
    pub irk: Option<[u8; 16]>,
    pub security: BondSecurity,
}

// Test assertions need Debug; keys stay out of the output.
#[cfg(test)]
impl core::fmt::Debug for OwnerBond {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OwnerBond")
            .field("address", &self.address)
            .field("address_kind", &self.address_kind)
            .field("security", &self.security)
            .field("has_irk", &self.irk.is_some())
            .finish_non_exhaustive()
    }
}

impl OwnerBond {
    fn matches_address_key_security(&self, other: &Self) -> bool {
        self.address == other.address && self.ltk == other.ltk && self.security == other.security
    }

    /// Compares the peer address, keys and security level, ignoring the address kind, which
    /// `MCB1` records do not store.
    pub fn matches_key_material(&self, other: &Self) -> bool {
        self.matches_address_key_security(other) && self.irk == other.irk
    }

    /// Fills in the address kind this bond lacks, taking it from `candidate`.
    ///
    /// Returns `None` unless this bond has no address kind, the link is `encrypted`, `candidate`
    /// has an address kind, and `candidate` matches this bond's keys or the public
    /// `registered_alias`. The result is `candidate` with this bond's IRK.
    pub fn migrate_address_kind(
        &self,
        candidate: Self,
        encrypted: bool,
        registered_alias: Option<&Self>,
    ) -> Option<Self> {
        if self.address_kind.is_some() {
            return None;
        }
        let public_alias = candidate.address_kind == Some(OwnerAddressKind::Public)
            && candidate.irk.is_none()
            && registered_alias.is_some_and(|alias| {
                alias.address_kind == Some(OwnerAddressKind::Public)
                    && alias.irk.is_none()
                    && self.matches_address_key_security(alias)
                    && candidate.matches_address_key_security(alias)
            });
        (encrypted
            && candidate.address_kind.is_some()
            && (self.matches_key_material(&candidate) || public_alias))
            .then_some(Self {
                irk: self.irk,
                ..candidate
            })
    }
    pub fn permits(&self, encrypted: bool, current: Option<&Self>) -> bool {
        encrypted
            && current.is_some_and(|bond| {
                (self.matches_key_material(bond)
                    && (self.address_kind.is_none() || self.address_kind == bond.address_kind))
                    || (self.address_kind.is_none()
                        && bond.address_kind == Some(OwnerAddressKind::Public)
                        && bond.irk.is_none()
                        && self.matches_address_key_security(bond))
            })
    }
}

/// A bond persistence failure.
#[derive(Debug, PartialEq, Eq)]
pub enum StoreError<E> {
    Flash(E),
    /// Stored data failed integrity or format verification.
    Verification,
    /// Enrollment expired before the replacement bond was committed.
    Expired,
}

#[repr(align(4))]
struct Record([u8; RECORD_SIZE]);

fn encode(bond: OwnerBond, generation: u32) -> Option<Record> {
    let kind_bit = match bond.address_kind? {
        OwnerAddressKind::Public => 0,
        OwnerAddressKind::Random => 0x80,
    };
    let mut bytes = [0xff; RECORD_SIZE];
    bytes[4..8].copy_from_slice(&generation.to_le_bytes());
    bytes[8..14].copy_from_slice(&bond.address);
    bytes[14] = bond.security as u8 | kind_bit;
    bytes[15] = u8::from(bond.irk.is_some());
    bytes[16..32].copy_from_slice(&bond.ltk);
    bytes[32..48].copy_from_slice(&bond.irk.unwrap_or([0; 16]));
    for index in 4..48 {
        bytes[index + 44] = !bytes[index];
    }
    Some(Record(bytes))
}

fn decode(bytes: &[u8; RECORD_SIZE]) -> Option<(OwnerBond, u32)> {
    let address_kind = if bytes[..4] == MCB1 {
        None
    } else if bytes[..4] == MCB2 {
        Some(if bytes[14] & 0x80 == 0 {
            OwnerAddressKind::Public
        } else {
            OwnerAddressKind::Random
        })
    } else {
        return None;
    };
    let security = if address_kind.is_some() {
        if bytes[14] & 0x7c != 0 {
            return None;
        }
        bytes[14] & 0x7f
    } else {
        bytes[14]
    };
    if bytes[15] > 1 || (4..48).any(|index| bytes[index + 44] != !bytes[index]) {
        return None;
    }
    Some((
        OwnerBond {
            address: bytes[8..14].try_into().ok()?,
            address_kind,
            ltk: bytes[16..32].try_into().ok()?,
            irk: (bytes[15] == 1).then(|| bytes[32..48].try_into().unwrap()),
            security: BondSecurity::from_stored(security)?,
        },
        u32::from_le_bytes(bytes[4..8].try_into().ok()?),
    ))
}

#[expect(
    missing_debug_implementations,
    reason = "Debug formatting would expose flash and bond storage state"
)]
pub struct BondStore<F> {
    flash: F,
    start: u32,
    owner: Option<OwnerBond>,
    slot: usize,
    generation: u32,
}

impl<F: NorFlash> BondStore<F> {
    /// Loads the newest valid owner bond from the two bond pages at `start`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Flash`] if reading either bond page fails.
    pub async fn load(flash: F, start: u32) -> Result<Self, StoreError<F::Error>> {
        let mut store = Self {
            flash,
            start,
            owner: None,
            slot: 1,
            generation: 0,
        };
        for slot in 0..2 {
            let mut record = Record([0; RECORD_SIZE]);
            store
                .flash
                .read(start + slot as u32 * BOND_PAGE_SIZE, &mut record.0)
                .await
                .map_err(StoreError::Flash)?;
            if let Some((bond, generation)) = decode(&record.0)
                && (store.owner.is_none() || (generation.wrapping_sub(store.generation) as i32) > 0)
            {
                store.owner = Some(bond);
                store.slot = slot;
                store.generation = generation;
            }
        }
        Ok(store)
    }

    pub fn owner(&self) -> Option<OwnerBond> {
        self.owner
    }

    /// Writes `bond` to the older bond page and makes it the owner.
    ///
    /// `allowed` is checked after the record is written and before it is committed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Flash`] if a flash operation fails, [`StoreError::Verification`] if
    /// the bond cannot be encoded or does not read back, or [`StoreError::Expired`] if `allowed`
    /// returns `false`.
    pub async fn persist(
        &mut self,
        bond: OwnerBond,
        allowed: impl Fn() -> bool,
    ) -> Result<(), StoreError<F::Error>> {
        let slot = 1 - self.slot;
        let address = self.start + slot as u32 * BOND_PAGE_SIZE;
        let generation = self.generation.wrapping_add(1);
        let mut record = encode(bond, generation).ok_or(StoreError::Verification)?;
        self.flash
            .erase(address, address + BOND_PAGE_SIZE)
            .await
            .map_err(StoreError::Flash)?;
        self.flash
            .write(address + 4, &record.0[4..])
            .await
            .map_err(StoreError::Flash)?;
        let mut verified = Record([0; RECORD_SIZE]);
        self.flash
            .read(address, &mut verified.0)
            .await
            .map_err(StoreError::Flash)?;
        if record.0 != verified.0 {
            return Err(StoreError::Verification);
        }
        if !allowed() {
            return Err(StoreError::Expired);
        }
        // The tag is written last, so an interrupted write keeps the previous owner and never
        // leaves a partly written replacement.
        record.0[..4].copy_from_slice(&MCB2);
        self.flash
            .write(address, &record.0[..4])
            .await
            .map_err(StoreError::Flash)?;
        self.flash
            .read(address, &mut verified.0)
            .await
            .map_err(StoreError::Flash)?;
        if decode(&verified.0) != Some((bond, generation)) {
            return Err(StoreError::Verification);
        }
        self.owner = Some(bond);
        self.slot = slot;
        self.generation = generation;
        Ok(())
    }

    /// Erases both bond pages so no owner survives a reload.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Flash`] if a flash operation fails, or
    /// [`StoreError::Verification`] if a page still decodes after its erase.
    pub async fn clear(&mut self) -> Result<(), StoreError<F::Error>> {
        // Stale page first: an interrupted clear then leaves the current owner, never an older one.
        for slot in [1 - self.slot, self.slot] {
            let address = self.start + slot as u32 * BOND_PAGE_SIZE;
            self.flash
                .erase(address, address + BOND_PAGE_SIZE)
                .await
                .map_err(StoreError::Flash)?;
            let mut record = Record([0; RECORD_SIZE]);
            self.flash
                .read(address, &mut record.0)
                .await
                .map_err(StoreError::Flash)?;
            if decode(&record.0).is_some() {
                return Err(StoreError::Verification);
            }
        }
        self.owner = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
