extern crate std;
use core::task::{Context, Poll, Waker};

use embedded_storage_async::nor_flash::{ErrorType, ReadNorFlash};

use super::*;

#[derive(Clone)]
struct Flash {
    bytes: [u8; 8192],
    fail_commit: bool,
}
impl ErrorType for Flash {
    type Error = embedded_storage_async::nor_flash::NorFlashErrorKind;
}
impl ReadNorFlash for Flash {
    const READ_SIZE: usize = 1;
    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        bytes.copy_from_slice(&self.bytes[offset as usize..offset as usize + bytes.len()]);
        Ok(())
    }
    fn capacity(&self) -> usize {
        self.bytes.len()
    }
}
impl NorFlash for Flash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;
    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        if self.fail_commit && bytes.len() == 4 {
            return Err(Self::Error::Other);
        }
        for (dest, value) in self.bytes[offset as usize..].iter_mut().zip(bytes) {
            *dest &= value;
        }
        Ok(())
    }
    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.bytes[from as usize..to as usize].fill(0xff);
        Ok(())
    }
}
fn run<F: Future>(future: F) -> F::Output {
    let mut future = core::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("memory flash unexpectedly pending"),
    }
}
fn bond(key: u8) -> OwnerBond {
    OwnerBond {
        address: [7; 6],
        address_kind: Some(OwnerAddressKind::Random),
        ltk: [key; 16],
        irk: Some([9; 16]),
        security: BondSecurity::Encrypted,
    }
}
fn committed_record(bond: OwnerBond, generation: u32) -> Record {
    let mut record = encode(bond, generation).unwrap();
    record.0[..4].copy_from_slice(&MCB2);
    record
}

#[test]
fn legacy_record_keeps_unknown_address_kind() {
    let mut record = committed_record(bond(1), 4);
    record.0[14] = bond(1).security as u8;
    record.0[58] = !record.0[14];
    record.0[..4].copy_from_slice(&MCB1);
    let mut expected = bond(1);
    expected.address_kind = None;
    assert_eq!(decode(&record.0), Some((expected, 4)));
}

#[test]
fn version_two_preserves_both_address_kinds_and_rejects_unknown_values() {
    for kind in [OwnerAddressKind::Public, OwnerAddressKind::Random] {
        let mut owner = bond(1);
        owner.address_kind = Some(kind);
        let record = committed_record(owner, 5);
        assert_eq!(decode(&record.0), Some((owner, 5)));
    }
    // An unknown flag, and security levels outside 1 and 2.
    for byte in [0x41, 0x80, 0x83] {
        let mut invalid = committed_record(bond(1), 6);
        invalid.0[14] = byte;
        invalid.0[58] = !byte;
        assert_eq!(decode(&invalid.0), None, "{byte:#x}");
    }
    let mut authenticated = bond(1);
    authenticated.security = BondSecurity::Authenticated;
    let record = committed_record(authenticated, 7);
    assert_eq!(record.0[14], 0x82);
    assert_eq!(decode(&record.0), Some((authenticated, 7)));
}

#[test]
fn legacy_owner_migration_requires_encrypted_matching_keys_and_alias() {
    let mut legacy = bond(1);
    legacy.address_kind = None;
    let mut random = bond(1);
    random.address_kind = Some(OwnerAddressKind::Random);
    assert_eq!(legacy.migrate_address_kind(random, false, None), None);
    assert_eq!(
        legacy.migrate_address_kind(random, true, None),
        Some(random)
    );
    assert_eq!(random.migrate_address_kind(random, true, None), None);

    let mut public_alias = bond(1);
    public_alias.address_kind = Some(OwnerAddressKind::Public);
    public_alias.irk = None;
    assert_eq!(
        random.migrate_address_kind(public_alias, true, Some(&public_alias)),
        None
    );
    assert_eq!(legacy.migrate_address_kind(public_alias, true, None), None);
    assert_eq!(
        legacy.migrate_address_kind(public_alias, true, Some(&public_alias)),
        Some(OwnerBond {
            irk: legacy.irk,
            ..public_alias
        })
    );
    assert_eq!(
        legacy.migrate_address_kind(bond(2), true, Some(&public_alias)),
        None
    );
    let mut unregistered = public_alias;
    unregistered.address = [6; 6];
    assert_eq!(
        legacy.migrate_address_kind(public_alias, true, Some(&unregistered)),
        None
    );
}

#[test]
fn encrypted_legacy_owner_migration_persists_recovered_address_kind_and_irk() {
    let flash = Flash {
        bytes: [0xff; 8192],
        fail_commit: false,
    };
    let mut store = run(BondStore::load(flash, 0)).unwrap();
    run(store.persist(bond(1), || true)).unwrap();
    store.flash.bytes[14] = bond(1).security as u8;
    store.flash.bytes[58] = !store.flash.bytes[14];
    store.flash.bytes[..4].copy_from_slice(&MCB1);
    let mut store = run(BondStore::load(store.flash, 0)).unwrap();
    let legacy = store.owner().unwrap();
    assert_eq!(legacy.address_kind, None);
    let mut public_alias = bond(1);
    public_alias.address_kind = Some(OwnerAddressKind::Public);
    public_alias.irk = None;
    let migrated = legacy
        .migrate_address_kind(public_alias, true, Some(&public_alias))
        .unwrap();
    assert_eq!(migrated.irk, legacy.irk);
    run(store.persist(migrated, || true)).unwrap();
    let expected = OwnerBond {
        irk: legacy.irk,
        ..public_alias
    };
    assert_eq!(
        run(BondStore::load(store.flash, 0)).unwrap().owner(),
        Some(expected)
    );
}

#[test]
fn encryption_and_address_without_owner_key_never_authorize() {
    assert!(!bond(1).permits(false, Some(&bond(1))));
    assert!(!bond(1).permits(true, None));
    assert!(!bond(1).permits(true, Some(&bond(2))));
    assert!(bond(1).permits(true, Some(&bond(1))));

    let mut legacy = bond(1);
    legacy.address_kind = None;
    let mut public_alias = bond(1);
    public_alias.address_kind = Some(OwnerAddressKind::Public);
    public_alias.irk = None;
    assert!(legacy.permits(true, Some(&public_alias)));
    assert!(!legacy.permits(false, Some(&public_alias)));
    let mut impostor = public_alias;
    impostor.ltk = [2; 16];
    assert!(!legacy.permits(true, Some(&impostor)));
}
#[test]
fn persisted_owner_reloads_and_failed_replacement_keeps_old_owner() {
    let flash = Flash {
        bytes: [0xff; 8192],
        fail_commit: false,
    };
    let mut store = run(BondStore::load(flash, 0)).unwrap();
    run(store.persist(bond(1), || true)).unwrap();
    let mut store = run(BondStore::load(store.flash, 0)).unwrap();
    assert!(store.owner() == Some(bond(1)));
    store.flash.fail_commit = true;
    assert!(run(store.persist(bond(2), || true)).is_err());
    assert!(store.owner() == Some(bond(1)));
    let mut store = run(BondStore::load(store.flash, 0)).unwrap();
    assert!(store.owner() == Some(bond(1)));
    store.flash.fail_commit = false;
    assert_eq!(
        run(store.persist(bond(2), || false)),
        Err(StoreError::Expired)
    );
    assert!(run(BondStore::load(store.flash, 0)).unwrap().owner() == Some(bond(1)));
}
#[test]
fn committed_reenrollment_revokes_old_key_after_reboot() {
    let flash = Flash {
        bytes: [0xff; 8192],
        fail_commit: false,
    };
    let mut store = run(BondStore::load(flash, 0)).unwrap();
    run(store.persist(bond(1), || true)).unwrap();
    run(store.persist(bond(2), || true)).unwrap();
    let store = run(BondStore::load(store.flash, 0)).unwrap();
    let owner = store.owner().unwrap();
    assert!(owner.permits(true, Some(&bond(2))));
    assert!(!owner.permits(true, Some(&bond(1))));
}
#[test]
fn clear_removes_owner_across_reload_and_allows_new_enrollment() {
    let flash = Flash {
        bytes: [0xff; 8192],
        fail_commit: false,
    };
    let mut store = run(BondStore::load(flash, 0)).unwrap();
    run(store.persist(bond(1), || true)).unwrap();
    run(store.persist(bond(2), || true)).unwrap();
    run(store.clear()).unwrap();
    assert!(store.owner().is_none());
    let mut store = run(BondStore::load(store.flash, 0)).unwrap();
    assert!(store.owner().is_none());
    run(store.persist(bond(3), || true)).unwrap();
    let store = run(BondStore::load(store.flash, 0)).unwrap();
    assert!(store.owner() == Some(bond(3)));
}
#[test]
fn every_interrupted_record_prefix_rejects_new_owner() {
    let mut record = encode(bond(2), 2).unwrap();
    for count in 0..RECORD_SIZE - 4 {
        let mut torn = [0xff; RECORD_SIZE];
        torn[4..4 + count].copy_from_slice(&record.0[4..4 + count]);
        assert!(decode(&torn).is_none());
    }
    record.0[..4].copy_from_slice(&MCB2);
    assert!(decode(&record.0).is_some());
    record.0[16] ^= 1;
    assert!(decode(&record.0).is_none());
}
