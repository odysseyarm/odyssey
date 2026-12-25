//! The bulk endpoints both the vision module and the dongle expose, and the reader and writer
//! loops that run over them.

use std::io::{self, ErrorKind};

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

/// A bulk IN endpoint as the reader uses it. Tests play a faulty bus through it.
pub(super) trait BulkIn: Send + 'static {
    /// Appends one transfer, which a short packet ends, to `buffer`. Stops early once `buffer`
    /// exceeds [`MAX_TRANSFER_SIZE`].
    ///
    /// After an error `buffer` holds the part that arrived, and every further call returns the
    /// same error until [`Self::discard_failed`].
    fn read_transfer(
        &mut self,
        buffer: &mut Vec<u8>,
    ) -> impl Future<Output = io::Result<()>> + Send;

    /// Drops the failed transfer, so the next read asks the device again.
    fn discard_failed(&mut self);
}

/// A bulk OUT endpoint as the writer uses it.
pub(super) trait BulkOut: Send + 'static {
    /// Writes one transfer and ends it with a short packet or a zero-length packet.
    fn write_transfer(&mut self, transfer: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
}

/// A bulk IN endpoint of a USB device.
pub(super) struct UsbBulkIn {
    /// Empty only inside `discard_failed`.
    reader: Option<EndpointRead<Bulk>>,
}

impl BulkIn for UsbBulkIn {
    async fn read_transfer(&mut self, buffer: &mut Vec<u8>) -> io::Result<()> {
        let mut transfer = self
            .reader
            .as_mut()
            .expect("discard_failed puts the reader back")
            .until_short_packet();
        (&mut transfer)
            .take((MAX_TRANSFER_SIZE + 1) as u64)
            .read_to_end(buffer)
            .await?;
        if buffer.len() <= MAX_TRANSFER_SIZE {
            transfer.consume_end().map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// `EndpointRead` keeps a failed transfer and has no call to drop it, so this starts a new
    /// one on the same endpoint. No other transfer is pending on it.
    fn discard_failed(&mut self) {
        self.reader = self
            .reader
            .take()
            .map(|reader| reader.into_inner().reader(ENDPOINT_BUFFER_SIZE));
    }
}

impl BulkOut for EndpointWrite<Bulk> {
    async fn write_transfer(&mut self, transfer: &[u8]) -> io::Result<()> {
        self.write_all(transfer).await?;
        self.flush_end_async().await
    }
}

/// The bulk endpoints of a claimed interface.
pub(super) struct BulkEndpoints<I = UsbBulkIn, O = EndpointWrite<Bulk>> {
    pub(super) control_in: I,
    pub(super) data_in: I,
    pub(super) out: O,
}

fn open_bulk_in(iface: &Interface, address: u8) -> Result<UsbBulkIn> {
    let endpoint = iface
        .endpoint::<Bulk, In>(address)
        .map_err(|source| Error::Endpoint { address, source })?;
    Ok(UsbBulkIn {
        reader: Some(endpoint.reader(ENDPOINT_BUFFER_SIZE)),
    })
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
    endpoint: impl BulkIn,
    channel: Channel,
    incoming: mpsc::Sender<Incoming>,
    label: &'static str,
    cancel: CancellationToken,
) {
    let mut reader = TransferReader::new(endpoint, label);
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
    mut endpoint: impl BulkOut,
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
                result = endpoint.write_transfer(&transfer) => result,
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
            // nusb reports a device that is gone as `ConnectionAborted`, and a stalled endpoint
            // as `ConnectionReset`.
            ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset => ReadErrorAction::GiveUp,
            _ if self.consecutive < MAX_CONSECUTIVE_READ_ERRORS => {
                self.consecutive += 1;
                ReadErrorAction::Tolerate
            }
            _ => ReadErrorAction::GiveUp,
        }
    }
}

/// Reads transfers off the bulk IN endpoint. One transfer is ended by a short packet.
struct TransferReader<E> {
    endpoint: E,
    budget: ReadErrorBudget,
    /// A fault cut a transfer short. What the device sends next is the rest of it, which would
    /// decode as another message.
    skip_rest: bool,
    label: &'static str,
}

impl<E: BulkIn> TransferReader<E> {
    fn new(endpoint: E, label: &'static str) -> Self {
        Self {
            endpoint,
            budget: ReadErrorBudget::default(),
            skip_rest: false,
            label,
        }
    }

    /// The next transfer, or `None` once the link has failed.
    async fn next_transfer(&mut self) -> Option<Vec<u8>> {
        let label = self.label;
        loop {
            let mut buffer = Vec::with_capacity(READ_SCRATCH_CAPACITY);
            if let Err(e) = self.endpoint.read_transfer(&mut buffer).await {
                match self.budget.on_error(e.kind()) {
                    ReadErrorAction::Idle => {}
                    ReadErrorAction::Tolerate => warn!("{label} read error (ignored): {e}"),
                    ReadErrorAction::GiveUp => {
                        error!("{label} read error: {e:?} (kind: {:?})", e.kind());
                        return None;
                    }
                }
                self.skip_rest |= !buffer.is_empty();
                self.endpoint.discard_failed();
                continue;
            }
            self.budget.on_success();
            if buffer.len() > MAX_TRANSFER_SIZE {
                error!("{label} transfer exceeds {MAX_TRANSFER_SIZE} bytes");
                return None;
            }
            if std::mem::take(&mut self.skip_rest) || buffer.is_empty() {
                continue;
            }
            return Some(buffer);
        }
    }
}

#[cfg(test)]
pub(super) mod test_bus {
    use super::*;

    /// How a read on [`FakeIn`] ends, with the bytes that arrived before.
    pub(in crate::device) type Read = (Vec<u8>, Result<(), ErrorKind>);

    /// A bulk IN endpoint that ends its reads as told, and waits once nothing is left to tell.
    /// Like nusb, it repeats an error until the failed transfer is discarded.
    pub(in crate::device) struct FakeIn {
        reads: mpsc::UnboundedReceiver<Read>,
        failed: Option<ErrorKind>,
    }

    pub(in crate::device) fn fake_in() -> (mpsc::UnboundedSender<Read>, FakeIn) {
        let (sender, reads) = mpsc::unbounded_channel();
        (
            sender,
            FakeIn {
                reads,
                failed: None,
            },
        )
    }

    impl BulkIn for FakeIn {
        async fn read_transfer(&mut self, buffer: &mut Vec<u8>) -> io::Result<()> {
            if let Some(kind) = self.failed {
                return Err(kind.into());
            }
            let Some((bytes, end)) = self.reads.recv().await else {
                return std::future::pending().await;
            };
            buffer.extend(bytes);
            self.failed = end.err();
            end.map_err(Into::into)
        }

        fn discard_failed(&mut self) {
            self.failed = None;
        }
    }

    /// A bulk OUT endpoint that accepts transfers until told to fail.
    pub(in crate::device) struct FakeOut(pub(in crate::device) Option<ErrorKind>);

    impl BulkOut for FakeOut {
        fn write_transfer(&mut self, _transfer: &[u8]) -> impl Future<Output = io::Result<()>> {
            std::future::ready(self.0.map_or(Ok(()), |kind| Err(kind.into())))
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
        let gone = io::Error::from(nusb::transfer::TransferError::Disconnected);
        for kind in [
            gone.kind(),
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

    /// What the reader makes of `reads`, until it gives up or waits for more.
    async fn transfers(reads: Vec<test_bus::Read>) -> (Vec<Vec<u8>>, bool) {
        let (bus, endpoint) = test_bus::fake_in();
        for read in reads {
            bus.send(read).unwrap();
        }
        let mut reader = TransferReader::new(endpoint, "test");
        let mut transfers = Vec::new();
        loop {
            let next = std::time::Duration::from_secs(1);
            match tokio::time::timeout(next, reader.next_transfer()).await {
                Ok(Some(transfer)) => transfers.push(transfer),
                Ok(None) => return (transfers, false),
                Err(_waiting) => return (transfers, true),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_reader_goes_on_after_a_fault_on_the_bus() {
        let fault = || (Vec::new(), Err(ErrorKind::Other));
        let reads = vec![
            (vec![1], Ok(())),
            fault(),
            (vec![2], Ok(())),
            fault(),
            fault(),
            fault(),
            (vec![3], Ok(())),
        ];
        assert_eq!(
            transfers(reads).await,
            (vec![vec![1], vec![2], vec![3]], true)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_transfer_cut_by_a_fault_is_dropped_with_its_rest() {
        let reads = vec![
            (vec![1, 2], Err(ErrorKind::Other)),
            (Vec::new(), Err(ErrorKind::Other)),
            (vec![3], Ok(())),
            (vec![4], Ok(())),
        ];
        assert_eq!(transfers(reads).await, (vec![vec![4]], true));
    }

    #[tokio::test(start_paused = true)]
    async fn the_reader_ends_when_the_faults_do_not_stop() {
        let reads = vec![(Vec::new(), Err(ErrorKind::Other)); 4];
        assert_eq!(transfers(reads).await, (Vec::new(), false));
    }
}
