//! NOR flash in RAM with the nRF52 NVMC's geometry, as the marker board's partitions see it.

use embedded_storage_async::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};

pub(crate) struct RamFlash(Vec<u8>);

impl RamFlash {
    pub(crate) fn erased(size: usize) -> Self {
        Self(vec![0xff; size])
    }

    fn range(&mut self, from: usize, to: usize) -> Result<&mut [u8], NorFlashErrorKind> {
        self.0
            .get_mut(from..to)
            .ok_or(NorFlashErrorKind::OutOfBounds)
    }
}

impl ErrorType for RamFlash {
    type Error = NorFlashErrorKind;
}

impl ReadNorFlash for RamFlash {
    const READ_SIZE: usize = 1;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        bytes.copy_from_slice(self.range(start, start + bytes.len())?);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.0.len()
    }
}

impl NorFlash for RamFlash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.range(from as usize, to as usize)?.fill(0xff);
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        // NOR writes only clear bits.
        for (cell, byte) in self
            .range(start, start + bytes.len())?
            .iter_mut()
            .zip(bytes)
        {
            *cell &= byte;
        }
        Ok(())
    }
}
