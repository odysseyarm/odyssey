use super::*;

#[test]
fn rejects_corrupt_magic_and_out_of_range_banks() {
    for active_slot in 0..=1 {
        for pending_slot in 0..=1 {
            let state = BootState {
                active_slot,
                pending_slot,
                ..BootState::new()
            };
            assert!(state.is_valid());
        }
    }
    for invalid_slot in [2, u8::MAX] {
        let mut state = BootState::new();
        state.active_slot = invalid_slot;
        assert!(!state.is_valid());
        state.active_slot = 0;
        state.pending_slot = invalid_slot;
        assert!(!state.is_valid());
    }
    let mut state = BootState::new();
    state.magic ^= 1;
    assert!(!state.is_valid());
}

#[test]
fn boot_state_bytes_keep_flash_field_order() {
    let state = BootState {
        magic: STATE_MAGIC,
        active_slot: 1,
        pending_slot: 0,
        boot_counter: 3,
        reserved: 0,
    };
    assert_eq!(state.as_bytes(), [0xAD, 0x10, 0x07, 0xB0, 1, 0, 3, 0]);
}

#[test]
fn validates_application_vectors() {
    for (sp, reset, expected) in [
        (0x2008_0000, 0x10001, true),
        (0x2000_0000, 0x1ffff, true),
        (0x1fff_fff8, 0x10001, false),
        (0x2008_0008, 0x10001, false),
        (0x2000_0004, 0x10001, false),
        (0x2008_0000, 0x10000, false),
        (0x2008_0000, 0x0ffff, false),
        (0x2008_0000, 0x20001, false),
        (u32::MAX, u32::MAX, false),
    ] {
        assert_eq!(
            valid_vectors(0x10000..0x20000, sp, reset),
            expected,
            "sp={sp:#x}, reset={reset:#x}"
        );
    }
}
struct OtaFlash {
    bytes: [u8; 4096],
    writes: [u32; 3],
    write_count: usize,
    fail_write: Option<usize>,
}

impl OtaFlash {
    fn new(fail_write: Option<usize>) -> Self {
        Self {
            bytes: [0xff; 4096],
            writes: [0; 3],
            write_count: 0,
            fail_write,
        }
    }
}

impl embedded_storage::nor_flash::ErrorType for OtaFlash {
    type Error = embedded_storage::nor_flash::NorFlashErrorKind;
}

impl embedded_storage::nor_flash::ReadNorFlash for OtaFlash {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset
            .checked_sub(0x1000)
            .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?
            as usize;
        let end = start
            .checked_add(bytes.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?;
        bytes.copy_from_slice(&self.bytes[start..end]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.bytes.len()
    }
}

impl NorFlash for OtaFlash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        if from != 0x1000 || to != 0x2000 {
            return Err(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds);
        }
        self.bytes.fill(0xff);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let call = self.write_count;
        if bytes.as_ptr() as usize % 4 != 0 {
            return Err(embedded_storage::nor_flash::NorFlashErrorKind::NotAligned);
        }
        self.write_count += 1;
        self.writes[call] = offset;
        if self.fail_write == Some(call) {
            return Err(embedded_storage::nor_flash::NorFlashErrorKind::Other);
        }
        let start = offset
            .checked_sub(0x1000)
            .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?
            as usize;
        let end = start
            .checked_add(bytes.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?;
        self.bytes[start..end].copy_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn ota_state_page_handoff_commits_netd_before_activation_magic() {
    use embedded_storage::nor_flash::NorFlashErrorKind;

    let state = BootState {
        active_slot: 1,
        pending_slot: 0,
        boot_counter: 7,
        ..BootState::new()
    };
    let mut flash = OtaFlash::new(None);
    assert!(
        write_ota_state_page(
            0x1000,
            &mut flash,
            state,
            Some(0),
            Some((0x0100_f000, 0x1234)),
            4096,
        )
        .is_ok()
    );
    assert_eq!(flash.writes, [0x1004, 0x100c, 0x1000]);
    assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
    let mut expected_state = [0; 8];
    expected_state[..4].copy_from_slice(&STATE_MAGIC.to_le_bytes());
    expected_state[4..].copy_from_slice(&[1, 0, 0, 0]);
    assert_eq!(&flash.bytes[4..12], &expected_state);
    let mut expected_netcore = [0; 12];
    expected_netcore[..4].copy_from_slice(&0x4e45_5444_u32.to_le_bytes());
    expected_netcore[4..8].copy_from_slice(&0x0100_f000_u32.to_le_bytes());
    expected_netcore[8..].copy_from_slice(&0x1234_u32.to_le_bytes());
    assert_eq!(&flash.bytes[12..24], &expected_netcore);

    let mut flash = OtaFlash::new(None);
    assert!(write_ota_state_page(0x1000, &mut flash, state, None, None, 4096).is_ok());
    assert_eq!(flash.writes, [0x1004, 0x1000, 0]);
    assert_eq!(flash.bytes[9], 1);
    assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());

    let mut flash = OtaFlash::new(Some(2));
    assert_eq!(
        write_ota_state_page(
            0x1000,
            &mut flash,
            state,
            Some(0),
            Some((0x0100_f000, 0x1234)),
            4096,
        ),
        Err(NorFlashErrorKind::Other)
    );
    assert_eq!(&flash.bytes[..4], &[0xff; 4]);
    assert_eq!(flash.writes[2], 0x1000);
}

#[test]
fn netcore_version_survives_state_page_rewrites_and_store_keeps_the_rest() {
    let mut flash = OtaFlash::new(None);
    flash.bytes[4..12].copy_from_slice(&[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
    let record = NetcoreVersionRecord::new("0.1.2+gabc").expect("fits");
    assert_eq!(
        store_netcore_version(0x1000, &mut flash, &record, 4096),
        Ok(true)
    );
    assert_eq!(&flash.bytes[..4], &[0xff; 4]);
    assert_eq!(&flash.bytes[4..12], &[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
    let stored = NetcoreVersionRecord::load(&mut flash, 0x1000).expect("reads");
    assert_eq!(stored.version(), Some("0.1.2+gabc"));
    flash.write_count = 0;
    assert_eq!(
        store_netcore_version(0x1000, &mut flash, &record, 4096),
        Ok(false)
    );
    assert_eq!(flash.write_count, 0);

    assert!(write_ota_state_page(0x1000, &mut flash, BootState::new(), None, None, 4096).is_ok());
    let kept = NetcoreVersionRecord::load(&mut flash, 0x1000).expect("reads");
    assert_eq!(kept.version(), Some("0.1.2+gabc"));
    assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
}

#[test]
fn netcore_version_record_rejects_unstorable_text_and_reads_erased_as_unknown() {
    assert!(NetcoreVersionRecord::new("").is_none());
    assert!(NetcoreVersionRecord::new(&"x".repeat(53)).is_none());
    assert!(NetcoreVersionRecord::new("é").is_none());
    assert_eq!(NetcoreVersionRecord::unknown().version(), None);
    let longest = "y".repeat(52);
    let record = NetcoreVersionRecord::new(&longest).expect("fits");
    assert_eq!(record.version(), Some(longest.as_str()));
}

/// Stage1 state page at 0x1000, stage2 state page at 0x2000.
struct TwoPages {
    bytes: [u8; 8192],
    erases: usize,
    /// Erasing the stage1 page changes a word of the stage2 page, as seen on nRF5340.
    disturbs: bool,
}

impl TwoPages {
    fn new() -> Self {
        Self {
            bytes: [0xff; 8192],
            erases: 0,
            disturbs: false,
        }
    }

    fn put(&mut self, addr: usize, data: &[u8]) {
        self.bytes[addr - 0x1000..addr - 0x1000 + data.len()].copy_from_slice(data);
    }
}

impl embedded_storage::nor_flash::ErrorType for TwoPages {
    type Error = embedded_storage::nor_flash::NorFlashErrorKind;
}

impl embedded_storage::nor_flash::ReadNorFlash for TwoPages {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset as usize - 0x1000;
        bytes.copy_from_slice(&self.bytes[start..start + bytes.len()]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.bytes.len()
    }
}

impl NorFlash for TwoPages {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.erases += 1;
        self.bytes[from as usize - 0x1000..to as usize - 0x1000].fill(0xff);
        if self.disturbs && from == 0x1000 {
            self.bytes[0x1004] = 0;
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.put(offset as usize, bytes);
        Ok(())
    }
}

#[test]
fn stage1_state_writes_keep_the_stage2_page() {
    let mut flash = TwoPages::new();
    flash.put(0x1000, &0xC0C0_C0C0_u32.to_le_bytes());
    flash.put(0x2000, &SWAP_MAGIC.to_le_bytes());
    flash.put(0x2004, &[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
    let record = NetcoreVersionRecord::new("1.2.3").expect("fits");
    let mut stored = TwoPages::new();
    record.restore(&mut stored, 0x2000).expect("restores");
    flash.put(0x2020, &stored.bytes[0x1020..0x1020 + NETCORE_VERSION_LEN]);
    let before = flash.bytes[0x1000..].to_vec();

    assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
    assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
    assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
    assert_eq!(flash.bytes[4096..], before[..]);

    flash.disturbs = true;
    assert_eq!(
        request_stage1_swap(0x1000, 0x2000, &mut flash, 4096),
        Ok(())
    );
    assert_eq!(&flash.bytes[..4], &SWAP_MAGIC.to_le_bytes());
    assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
    assert_eq!(flash.bytes[4096..], before[..]);
}

#[test]
fn confirm_stage1_leaves_confirmed_and_erased_pages_alone() {
    for word in [BOOT_MAGIC, u32::MAX] {
        let mut flash = TwoPages::new();
        flash.put(0x1000, &word.to_le_bytes());
        assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(false));
        assert_eq!(flash.erases, 0);
    }
}

#[test]
fn stage1_confirmed_only_for_boot_magic_or_erased() {
    assert!(stage1_confirmed(BOOT_MAGIC));
    assert!(stage1_confirmed(u32::MAX));
    assert!(!stage1_confirmed(SWAP_MAGIC));
    assert!(!stage1_confirmed(0xC0C0_C0C0));
    assert!(!stage1_confirmed(0));
}

#[test]
fn dfu_region_writes_follow_stage1_state_walk() {
    let mut flash = TwoPages::new();
    // Erased stage1 state: nothing pending.
    assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
    for unconfirmed in [SWAP_MAGIC, 0xC0C0_C0C0, 0x1234_5678] {
        flash.put(0x1000, &unconfirmed.to_le_bytes());
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
    }
    // Stage1 leaves SWAP_MAGIC with its swap progress words until the new stage2 confirms.
    flash.put(0x1000, &SWAP_MAGIC.to_le_bytes());
    flash.put(0x1004, &[0; 16]);
    assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
    assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
    assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
    assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
    assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
    // A swap in progress or reverted is confirmed by the app's helper, then writes pass.
    flash.put(0x1000, &[0; 4]);
    assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
    assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
    assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
}
