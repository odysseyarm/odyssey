extern crate std;

use embassy_boot::{AlignedBuffer, FirmwareUpdaterConfig};
use embedded_storage::nor_flash::{ErrorType, ReadNorFlash};

use self::std::cell::RefCell;
use self::std::rc::Rc;
use super::*;

#[derive(Clone)]
struct Flash<const N: usize>(Rc<RefCell<[u8; N]>>);

impl<const N: usize> Flash<N> {
    fn erased() -> Self {
        Self(Rc::new(RefCell::new([0xff; N])))
    }
}

impl<const N: usize> ErrorType for Flash<N> {
    type Error = NorFlashErrorKind;
}

impl<const N: usize> ReadNorFlash for Flash<N> {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        let end = start
            .checked_add(bytes.len())
            .ok_or(NorFlashErrorKind::OutOfBounds)?;
        let flash = self.0.borrow();
        bytes.copy_from_slice(
            flash
                .get(start..end)
                .ok_or(NorFlashErrorKind::OutOfBounds)?,
        );
        Ok(())
    }

    fn capacity(&self) -> usize {
        N
    }
}

impl<const N: usize> NorFlash for Flash<N> {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4;

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        if !(offset as usize).is_multiple_of(Self::WRITE_SIZE)
            || !bytes.len().is_multiple_of(Self::WRITE_SIZE)
        {
            return Err(NorFlashErrorKind::NotAligned);
        }
        let start = offset as usize;
        let end = start
            .checked_add(bytes.len())
            .ok_or(NorFlashErrorKind::OutOfBounds)?;
        let mut flash = self.0.borrow_mut();
        let dst = flash
            .get_mut(start..end)
            .ok_or(NorFlashErrorKind::OutOfBounds)?;
        for (old, new) in dst.iter_mut().zip(bytes) {
            if *old & new != *new {
                return Err(NorFlashErrorKind::Other);
            }
            *old &= new;
        }
        Ok(())
    }

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        if !(from as usize).is_multiple_of(Self::ERASE_SIZE)
            || !(to as usize).is_multiple_of(Self::ERASE_SIZE)
        {
            return Err(NorFlashErrorKind::NotAligned);
        }
        self.0
            .borrow_mut()
            .get_mut(from as usize..to as usize)
            .ok_or(NorFlashErrorKind::OutOfBounds)?
            .fill(0xff);
        Ok(())
    }
}

struct NoReset;

impl Reset for NoReset {
    fn sys_reset(&self) {
        panic!("transfer must not reset before manifestation status");
    }
}

type Single<'a> = Control<'a, BlockingFirmwareUpdater<'a, Flash<32>, Flash<256>>, NoReset, 128>;

#[cfg(feature = "integrity")]
fn control(aligned: &mut [u8], capacity: usize) -> (Single<'_>, Flash<32>, Flash<256>) {
    let dfu = Flash::erased();
    let state = Flash::erased();
    let updater = BlockingFirmwareUpdater::new(
        FirmwareUpdaterConfig {
            dfu: dfu.clone(),
            state: state.clone(),
        },
        &mut aligned[..Flash::<256>::WRITE_SIZE],
    );
    let mut handler = Control::new_single_bank(
        updater,
        DfuAttributes::CAN_DOWNLOAD,
        NoReset,
        capacity,
        Component::Lite1SecureApp,
    );
    handler.interface = Some(InterfaceNumber(0));
    (handler, dfu, state)
}

#[cfg(feature = "integrity")]
fn image(payload: &[u8]) -> std::vec::Vec<u8> {
    let mut hash = firmware_image::Sha256::new();
    hash.update(payload);
    let header = firmware_image::dfu_header(
        Component::Lite1SecureApp,
        payload.len() as u32,
        &hash.finalize(),
    );
    let mut image = std::vec::Vec::from(header);
    image.extend_from_slice(payload);
    image
}

fn download(handler: &mut Single<'_>, block: u16, data: &[u8]) {
    let [lo, hi] = block.to_le_bytes();
    let len = u16::try_from(data.len()).expect("test transfer fits USB length");
    let [len_lo, len_hi] = len.to_le_bytes();
    let req = embassy_usb::control::Request::parse(&[
        0x21,
        Request::Dnload as u8,
        lo,
        hi,
        0,
        0,
        len_lo,
        len_hi,
    ]);
    let _ = handler.control_out(req, data);
}

fn status(handler: &mut Single<'_>) {
    let req =
        embassy_usb::control::Request::parse(&[0xa1, Request::GetStatus as u8, 0, 0, 0, 0, 6, 0]);
    let mut reply = [0; 6];
    let _ = handler.control_in(req, &mut reply);
}

#[cfg(feature = "integrity")]
#[test]
fn single_bank_pads_last_word_and_commits_only_after_verified_payload() {
    let payload = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    let image = image(&payload);
    let mut aligned = AlignedBuffer([0; 128]);
    let (mut handler, dfu, state) = control(aligned.as_mut(), 12);
    let first = DFU_HEADER_LEN + 8;
    download(&mut handler, 0, &image[..first]);
    status(&mut handler);
    download(&mut handler, 1, &image[first..]);
    assert_eq!(&state.0.borrow()[..4], &[0xff; 4]);
    status(&mut handler);
    download(&mut handler, 2, &[]);
    assert_eq!(
        &dfu.0.borrow()[..12],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 0xff, 0xff, 0xff]
    );
    assert!(matches!(
        handler.writer.get_state(),
        Ok(embassy_boot::State::Swap)
    ));
    assert!(matches!(handler.state, State::ManifestSync));
    assert_eq!(&dfu.0.borrow()[12..], &[0xff; 20]);
}

#[cfg(feature = "integrity")]
#[test]
fn single_bank_rejects_malformed_truncated_corrupt_extra_and_oversized_images() {
    let payload = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    let good = image(&payload);
    for case in 0..6 {
        let mut aligned = AlignedBuffer([0; 128]);
        let capacity = if case == 5 { 8 } else { 12 };
        let (mut handler, _, state) = control(aligned.as_mut(), capacity);
        match case {
            0 => {
                let mut malformed = good.clone();
                malformed[0] ^= 1;
                download(&mut handler, 0, &malformed);
            }
            1 => download(&mut handler, 0, &good[..DFU_HEADER_LEN - 1]),
            2 => {
                download(&mut handler, 0, &good[..DFU_HEADER_LEN + 8]);
                status(&mut handler);
                download(&mut handler, 1, &[]);
            }
            3 => {
                let mut corrupted = good.clone();
                *corrupted.last_mut().unwrap() ^= 1;
                download(&mut handler, 0, &corrupted);
                status(&mut handler);
                download(&mut handler, 1, &[]);
            }
            4 => {
                let short = image(&payload[..8]);
                download(&mut handler, 0, &short);
                status(&mut handler);
                download(&mut handler, 1, &[9]);
            }
            _ => download(&mut handler, 0, &good),
        }
        assert!(matches!(handler.state, State::Error), "case {case}");
        assert_eq!(&state.0.borrow()[..4], &[0xff; 4], "case {case}");
    }
}

#[cfg(feature = "integrity")]
#[test]
fn single_bank_cannot_select_network_or_bootloader_targets() {
    let mut aligned = AlignedBuffer([0; 128]);
    let (mut handler, _, _) = control(aligned.as_mut(), 12);
    let app_target = handler.target();
    handler.set_alternate_setting(InterfaceNumber(0), 1);
    assert_eq!(handler.target(), app_target);
    handler.set_alternate_setting(InterfaceNumber(0), 2);
    assert_eq!(handler.target(), app_target);
}

#[cfg(feature = "integrity")]
#[test]
fn a_download_after_an_aborted_one_erases_the_first_sector() {
    let first = image(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let second = image(&[8, 9, 10, 11, 12, 13, 14, 15]);
    let mut aligned = AlignedBuffer([0; 128]);
    let (mut handler, dfu, _) = control(aligned.as_mut(), 12);

    download(&mut handler, 0, &first[..DFU_HEADER_LEN + 4]);
    status(&mut handler);
    assert_eq!(&dfu.0.borrow()[..4], &[0, 1, 2, 3]);
    handler.reset_state();

    download(&mut handler, 0, &second);
    status(&mut handler);
    assert!(matches!(handler.state, State::Download));
    assert_eq!(&dfu.0.borrow()[..8], &[8, 9, 10, 11, 12, 13, 14, 15]);
}

#[test]
fn writer_without_component_accepts_raw_image() {
    let payload = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    let mut aligned = AlignedBuffer([0; 128]);
    let dfu = Flash::<32>::erased();
    let updater = BlockingFirmwareUpdater::new(
        FirmwareUpdaterConfig {
            dfu: dfu.clone(),
            state: Flash::<256>::erased(),
        },
        &mut aligned.as_mut()[..Flash::<256>::WRITE_SIZE],
    );
    let mut handler: Single<'_> =
        Control::new(updater, DfuAttributes::CAN_DOWNLOAD, NoReset, false);
    handler.interface = Some(InterfaceNumber(0));
    download(&mut handler, 0, &payload);
    status(&mut handler);
    download(&mut handler, 1, &[]);
    assert!(matches!(handler.state, State::ManifestSync));
    assert_eq!(
        &dfu.0.borrow()[..12],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 0xff, 0xff, 0xff]
    );
}
