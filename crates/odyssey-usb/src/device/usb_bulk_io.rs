//! The bulk endpoints both the vision module and the dongle expose, and the reader and writer
//! loops that run over them.

use std::io::ErrorKind;

use nusb::io::{EndpointRead, EndpointWrite};
use nusb::transfer::{Bulk, In, Out};
use nusb::{DeviceInfo, Interface};
use odyssey_protocol::v1::Channel;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::transport::Incoming;
use crate::{Error, Result};

/// Bulk IN endpoint of the control channel: replies and events.
const CONTROL_IN_ENDPOINT: u8 = 0x81;
/// Bulk IN endpoint of the data channel: reports, and relayed reports on a dongle.
const DATA_IN_ENDPOINT: u8 = 0x82;
/// Bulk OUT endpoint address.
const BULK_OUT_ENDPOINT: u8 = 0x01;
/// Buffering of each endpoint adapter, several full-speed packets deep so a
/// burst of reports does not wait on the scheduler.
const ENDPOINT_BUFFER_SIZE: usize = 4096;
/// USB interface class of the vendor-specific interface that carries the
/// protocol.
const VENDOR_SPECIFIC_CLASS: u8 = 0xFF;
/// Initial capacity of the receive buffer for one transfer.
const READ_SCRATCH_CAPACITY: usize = 256;
/// Peers send transfers of at most `DONGLE_TX` (265) bytes. Refuse an unterminated transfer
/// before it can grow the host's receive buffer without bound.
const MAX_TRANSFER_SIZE: usize = 4096;
/// Unclassified read errors tolerated in a row before the reader gives up.
const MAX_CONSECUTIVE_READ_ERRORS: u8 = 3;

/// The vendor-specific interface (class `0xFF`) of a device: its number and its
/// `bInterfaceProtocol`, which tells the protocol generation before any message is sent.
pub(super) fn find_vendor_interface(info: &DeviceInfo) -> Result<VendorInterface> {
    info.interfaces()
        .find(|iface| iface.class() == VENDOR_SPECIFIC_CLASS)
        .map(|iface| VendorInterface {
            number: iface.interface_number(),
            protocol: iface.protocol(),
        })
        .ok_or(Error::NoVendorInterface)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct VendorInterface {
    pub(super) number: u8,
    pub(super) protocol: u8,
}

/// The bulk endpoints of a claimed interface.
pub(super) struct BulkEndpoints {
    pub(super) control_in: EndpointRead<Bulk>,
    pub(super) data_in: EndpointRead<Bulk>,
    pub(super) out: EndpointWrite<Bulk>,
}

fn open_bulk_in(iface: &Interface, address: u8) -> Result<EndpointRead<Bulk>> {
    Ok(iface
        .endpoint::<Bulk, In>(address)
        .map_err(|source| Error::Endpoint { address, source })?
        .reader(ENDPOINT_BUFFER_SIZE))
}

/// Opens the two bulk IN endpoints and the bulk OUT endpoint of a claimed interface.
pub(super) fn open_bulk_endpoints(iface: &Interface) -> Result<BulkEndpoints> {
    Ok(BulkEndpoints {
        control_in: open_bulk_in(iface, CONTROL_IN_ENDPOINT)?,
        data_in: open_bulk_in(iface, DATA_IN_ENDPOINT)?,
        out: iface
            .endpoint::<Bulk, Out>(BULK_OUT_ENDPOINT)
            .map_err(|source| Error::Endpoint {
                address: BULK_OUT_ENDPOINT,
                source,
            })?
            .writer(ENDPOINT_BUFFER_SIZE),
    })
}

/// Forwards each transfer of one bulk IN endpoint with its `channel`. Ends, and cancels
/// `cancel`, when the endpoint fails, the receiver of `incoming` is gone or `cancel` fires.
pub(super) fn spawn_reader(
    in_ep: EndpointRead<Bulk>,
    channel: Channel,
    incoming: mpsc::Sender<Incoming>,
    label: &'static str,
    cancel: CancellationToken,
) {
    let mut reader = TransferReader::new(in_ep, label);
    tokio::spawn(async move {
        loop {
            let transfer = tokio::select! {
                () = cancel.cancelled() => break,
                () = incoming.closed() => break,
                transfer = reader.next_transfer() => match transfer {
                    Some(transfer) => transfer,
                    None => break,
                },
            };
            tokio::select! {
                () = cancel.cancelled() => break,
                result = incoming.send((channel, transfer)) => if result.is_err() { break; },
            }
        }
        cancel.cancel();
        info!("{label} {channel:?} reader exits");
    });
}

/// Writes each transfer from `outgoing`, ending it with a USB short packet or ZLP.
///
/// A failed write ends the link: its partially written transfer cannot safely precede another.
pub(super) fn spawn_writer(
    mut out_ep: EndpointWrite<Bulk>,
    mut outgoing: mpsc::Receiver<Vec<u8>>,
    label: &'static str,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            let transfer = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                transfer = outgoing.recv() => match transfer {
                    Some(transfer) => transfer,
                    None => break,
                },
            };
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = async {
                    out_ep.write_all(&transfer).await?;
                    out_ep.flush_end_async().await
                } => result,
            };
            if let Err(e) = result {
                error!("{label} bulk write failed: {e}");
                break;
            }
        }
        cancel.cancel();
        info!("{label} writer exits");
    });
}

/// What a failed read means for the reader loop.
#[derive(Debug, PartialEq, Eq)]
enum ReadErrorAction {
    /// Nothing arrived in time. Poll again.
    Idle,
    /// A glitch within budget. Log it and poll again.
    Tolerate,
    /// The link is gone, or the glitches did not stop.
    GiveUp,
}

/// Counts consecutive unclassified read errors against
/// [`MAX_CONSECUTIVE_READ_ERRORS`].
#[derive(Debug, Default)]
struct ReadErrorBudget {
    consecutive: u8,
}

impl ReadErrorBudget {
    fn on_success(&mut self) {
        self.consecutive = 0;
    }

    fn on_error(&mut self, kind: ErrorKind) -> ReadErrorAction {
        match kind {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                self.consecutive = 0;
                ReadErrorAction::Idle
            }
            ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset => {
                ReadErrorAction::GiveUp
            }
            _ if self.consecutive < MAX_CONSECUTIVE_READ_ERRORS => {
                self.consecutive += 1;
                ReadErrorAction::Tolerate
            }
            _ => ReadErrorAction::GiveUp,
        }
    }
}

/// Reads transfers off the bulk IN endpoint. One transfer is ended by a short packet.
pub(super) struct TransferReader {
    in_ep: EndpointRead<Bulk>,
    budget: ReadErrorBudget,
    label: &'static str,
}

impl TransferReader {
    pub(super) fn new(in_ep: EndpointRead<Bulk>, label: &'static str) -> Self {
        Self {
            in_ep,
            budget: ReadErrorBudget::default(),
            label,
        }
    }

    /// The next transfer, or `None` once the link has failed.
    pub(super) async fn next_transfer(&mut self) -> Option<Vec<u8>> {
        let label = self.label;
        loop {
            let mut buffer = Vec::with_capacity(READ_SCRATCH_CAPACITY);
            let mut reader = self.in_ep.until_short_packet();
            match (&mut reader)
                .take((MAX_TRANSFER_SIZE + 1) as u64)
                .read_to_end(&mut buffer)
                .await
            {
                Ok(_) => self.budget.on_success(),
                Err(e) => match self.budget.on_error(e.kind()) {
                    ReadErrorAction::Idle => continue,
                    ReadErrorAction::Tolerate => {
                        warn!("{label} read error (ignored): {e}");
                        continue;
                    }
                    ReadErrorAction::GiveUp => {
                        error!("{label} read error: {e:?} (kind: {:?})", e.kind());
                        return None;
                    }
                },
            }
            if buffer.len() > MAX_TRANSFER_SIZE {
                error!("{label} transfer exceeds {MAX_TRANSFER_SIZE} bytes");
                return None;
            }
            if let Err(e) = reader.consume_end() {
                warn!("{label} consume_end failed: {e:?}");
                continue;
            }
            if buffer.is_empty() {
                continue;
            }
            return Some(buffer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_are_idle_and_reset_the_error_count() {
        let mut budget = ReadErrorBudget::default();
        assert_eq!(budget.on_error(ErrorKind::Other), ReadErrorAction::Tolerate);
        assert_eq!(budget.on_error(ErrorKind::TimedOut), ReadErrorAction::Idle);
        assert_eq!(budget.consecutive, 0);
    }

    #[test]
    fn a_vanished_device_ends_the_reader_at_once() {
        for kind in [
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
            ErrorKind::ConnectionReset,
        ] {
            assert_eq!(
                ReadErrorBudget::default().on_error(kind),
                ReadErrorAction::GiveUp
            );
        }
    }

    #[test]
    fn other_errors_are_tolerated_three_times_then_fatal() {
        let mut budget = ReadErrorBudget::default();
        for _ in 0..MAX_CONSECUTIVE_READ_ERRORS {
            assert_eq!(budget.on_error(ErrorKind::Other), ReadErrorAction::Tolerate);
        }
        assert_eq!(budget.on_error(ErrorKind::Other), ReadErrorAction::GiveUp);
    }

    #[test]
    fn a_good_read_clears_the_error_streak() {
        let mut budget = ReadErrorBudget::default();
        for _ in 0..MAX_CONSECUTIVE_READ_ERRORS {
            budget.on_error(ErrorKind::Other);
        }
        budget.on_success();
        assert_eq!(budget.on_error(ErrorKind::Other), ReadErrorAction::Tolerate);
    }
}
