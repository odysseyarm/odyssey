//! Nordic DFU data objects carried inside an OTA image transfer.
//!
//! Serves the control point and packet writes of the optional data endpoint between `Begin`
//! and `Commit`, sends packet receipts, and buffers bytes that do not yet fill a flash word.

use super::{Code, Crc32, MAX_WRITE, Receiver, Slots, WRITE_ALIGNMENT, nrf_dfu};

const INVALID_OPCODE: u8 = 2;
const INVALID_PARAMETER: u8 = 3;
const INVALID_OBJECT: u8 = 5;
const NOT_PERMITTED: u8 = 8;
const OPERATION_FAILED: u8 = 10;

#[derive(Clone, Copy, Debug)]
pub(super) struct NrfDfuTransfer {
    crc: Crc32,
    offset: u32,
    end: Option<u32>,
    packets: u16,
    prn: u16,
    tail: [u8; WRITE_ALIGNMENT],
}

impl NrfDfuTransfer {
    pub(super) const fn new() -> Self {
        Self {
            crc: Crc32::new(),
            offset: 0,
            end: None,
            packets: 0,
            prn: 0,
            tail: [0; WRITE_ALIGNMENT],
        }
    }

    pub(super) fn open(&self) -> bool {
        self.end.is_some()
    }

    pub(super) fn started(&self) -> bool {
        self.open() || self.offset != 0
    }

    fn receipt(&self) -> nrf_dfu::Reply {
        nrf_dfu::checksum(self.offset, self.crc.finish())
    }
}

impl Receiver {
    /// Handles a Nordic data object control point write within an Odyssey image transfer.
    pub fn nrf_dfu_control(&mut self, value: &[u8]) -> nrf_dfu::Reply {
        let Some(&op) = value.first() else {
            return nrf_dfu::response(0, INVALID_PARAMETER);
        };
        let state = &mut self.dfu;
        let result = match value {
            [nrf_dfu::SET_PRN, lo, hi] => {
                state.prn = u16::from_le_bytes([*lo, *hi]);
                state.packets = 0;
                nrf_dfu::SUCCESS
            }
            [nrf_dfu::SELECT, nrf_dfu::DATA] => {
                return nrf_dfu::selected(state.offset, state.crc.finish());
            }
            [nrf_dfu::CREATE, nrf_dfu::DATA, a, b, c, d] => {
                let Some(transfer) = self.transfer else {
                    return nrf_dfu::response(op, NOT_PERMITTED);
                };
                let size = u32::from_le_bytes([*a, *b, *c, *d]);
                if state.open() || transfer.offset != state.offset {
                    NOT_PERMITTED
                } else if size == 0
                    || size > nrf_dfu::OBJECT_SIZE as u32
                    || size > transfer.size - transfer.offset
                    || (size != transfer.size - transfer.offset
                        && !size.is_multiple_of(WRITE_ALIGNMENT as u32))
                {
                    INVALID_PARAMETER
                } else {
                    state.end = Some(transfer.offset + size);
                    state.packets = 0;
                    nrf_dfu::SUCCESS
                }
            }
            _ if value == nrf_dfu::CHECKSUM => {
                if state.started() {
                    return state.receipt();
                }
                OPERATION_FAILED
            }
            _ if value == nrf_dfu::EXECUTE => {
                if state.end == Some(state.offset) {
                    state.end = None;
                    nrf_dfu::SUCCESS
                } else {
                    NOT_PERMITTED
                }
            }
            [nrf_dfu::SELECT | nrf_dfu::CREATE, kind, ..] if *kind != nrf_dfu::DATA => {
                INVALID_OBJECT
            }
            [nrf_dfu::SELECT | nrf_dfu::CREATE | nrf_dfu::SET_PRN, ..] => INVALID_PARAMETER,
            _ => INVALID_OPCODE,
        };
        nrf_dfu::response(op, result)
    }

    /// Accepts a packet write without response. A receipt uses the control point.
    pub async fn nrf_dfu_packet(
        &mut self,
        slots: &mut impl Slots,
        bytes: &[u8],
    ) -> Option<nrf_dfu::Reply> {
        let prn = self.dfu.prn;
        let packets = self.dfu.packets + 1;
        let due = packets == prn;
        let result = self.write_packet(slots, bytes).await;
        if let Err(error) = result {
            self.abort();
            self.error = error;
        } else {
            self.dfu.crc.update(bytes);
            self.dfu.offset += bytes.len() as u32;
        }
        // Even after a failed write, the sender waits on the scheduled packet's ID.
        self.dfu.prn = prn;
        self.dfu.packets = if due || prn == 0 { 0 } else { packets };
        due.then(|| match result {
            Ok(()) => self.dfu.receipt(),
            Err(_) => nrf_dfu::response(nrf_dfu::CHECKSUM[0], OPERATION_FAILED),
        })
    }

    async fn write_packet(&mut self, slots: &mut impl Slots, bytes: &[u8]) -> Result<(), Code> {
        let transfer = self.transfer.ok_or(Code::State)?;
        let end = self.dfu.end.ok_or(Code::State)?;
        if bytes.is_empty() || bytes.len() > (end - self.dfu.offset) as usize {
            return Err(Code::Size);
        }
        // GATT packet boundaries need not coincide with flash words.
        let mut offset = transfer.offset;
        let mut data = bytes;
        let pending = (self.dfu.offset - offset) as usize;
        if pending != 0 {
            let count = data.len().min(WRITE_ALIGNMENT - pending);
            self.dfu.tail[pending..pending + count].copy_from_slice(&data[..count]);
            let length = pending + count;
            if length < WRITE_ALIGNMENT && offset + length as u32 != transfer.size {
                return Ok(());
            }
            let word = self.dfu.tail;
            self.data(slots, offset, &word[..length]).await?;
            offset += length as u32;
            data = &data[count..];
        }
        while !data.is_empty() {
            let mut count = data.len().min(MAX_WRITE);
            if offset + count as u32 != transfer.size {
                count -= count % WRITE_ALIGNMENT;
            }
            if count == 0 {
                self.dfu.tail[..data.len()].copy_from_slice(data);
                break;
            }
            self.data(slots, offset, &data[..count]).await?;
            offset += count as u32;
            data = &data[count..];
        }
        Ok(())
    }
}
