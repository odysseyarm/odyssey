//! DFU writer for the dongle's single application slot: writes the download, checks its
//! integrity header and vectors, and marks the slot valid.

use better_boot::single_slot::{self, Word};
use better_dfu::consts::Status;
use better_dfu::{DfuTarget, FirmwareWriter};
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embedded_storage::nor_flash::NorFlash;
use firmware_image::{Component, DFU_HEADER_LEN, DfuVerifier};

use crate::{APP_END, APP_START, RAM_END, RAM_START, STATE_START, valid_vectors};

pub(crate) struct AppWriter(pub(crate) Nvmc<'static>);

impl AppWriter {
    pub(crate) const COMPONENT: Component = Component::DongleApp;
}

impl FirmwareWriter for AppWriter {
    const WRITE_SIZE: usize = Nvmc::WRITE_SIZE;
    type Error = Status;

    fn write_for_target(&mut self, _: DfuTarget, offset: usize, data: &[u8]) -> Result<(), Status> {
        let end = offset.checked_add(data.len()).ok_or(Status::ErrAddress)?;
        if end > (APP_END - APP_START) as usize {
            return Err(Status::ErrAddress);
        }
        let start = APP_START + offset as u32;
        let end = APP_START + end as u32;
        if offset == 0 {
            single_slot::prepare_download(&mut self.0, STATE_START)
                .map_err(|_| Status::ErrVerify)?;
        }
        // A write may start inside a page that already holds payload, so only untouched pages
        // are erased.
        let erase_start = start.next_multiple_of(PAGE_SIZE as u32);
        if erase_start < end {
            self.0
                .erase(erase_start, end.next_multiple_of(PAGE_SIZE as u32))
                .map_err(|_| Status::ErrErase)?;
        }
        self.0.write(start, data).map_err(|_| Status::ErrWrite)
    }

    fn component_for_target(&self, _: DfuTarget) -> Option<Component> {
        Some(Self::COMPONENT)
    }

    fn write_integrity_header(
        &mut self,
        _: DfuTarget,
        header: &[u8; DFU_HEADER_LEN],
    ) -> Result<(), Status> {
        let mut verifier =
            DfuVerifier::new(Self::COMPONENT, header).map_err(|_| Status::ErrVerify)?;
        let size = verifier.image_size();
        if size > APP_END - APP_START {
            return Err(Status::ErrAddress);
        }
        // SAFETY: The checked image range is mapped flash, and this writer owns NVMC.
        let image = unsafe { core::slice::from_raw_parts(APP_START as *const u8, size as usize) };
        verifier.update(image).map_err(|_| Status::ErrVerify)?;
        verifier.finish().map_err(|_| Status::ErrVerify)?;
        if !valid_vectors(APP_START, APP_START + size, RAM_START, RAM_END) {
            return Err(Status::ErrFirmware);
        }
        Ok(())
    }

    fn mark_updated_for_target(&mut self, _: DfuTarget) -> Result<(), Status> {
        self.0
            .write(
                STATE_START + single_slot::VALID_OFFSET,
                Word::new(single_slot::VALID).bytes(),
            )
            .map_err(|_| Status::ErrProg)
    }
}
