//! Encoding of simulated device messages into `v1` transfers, directly or relayed by a dongle.

use odyssey_protocol::List;
use odyssey_protocol::v1::frame::{Message, Writer, pack_queued};
use odyssey_protocol::v1::{
    Channel, DONGLE_TX, DongleToHost, MAX_RELAYED_TRANSFER, UNIT_USB_RX, UnitMsg,
};
use tokio::sync::mpsc;

use super::model::send;
use super::{SimError, Uuid};

/// Bound for a simulated unit's USB transfers. Every message the simulator sends is far smaller.
pub(crate) const USB_TRANSFER: usize = UNIT_USB_RX;

/// One transfer for the host and the channel it travels on: the bulk IN endpoint on USB.
pub(crate) type ToHost = (Channel, Vec<u8>);

/// The channel a unit sends `message` on: reports on data, everything else on control.
pub(crate) const fn unit_channel(message: &UnitMsg) -> Channel {
    if message.is_report() {
        Channel::Data
    } else {
        Channel::Control
    }
}

/// One message as a transfer of at most `limit` bytes.
pub(crate) fn encode<M: Message>(message: &M, limit: usize) -> Result<Vec<u8>, SimError> {
    let mut buffer = [0; USB_TRANSFER];
    let mut writer = Writer::new(&mut buffer, limit);
    writer
        .push(message)
        .map_err(|_unwritable| SimError::InvalidInput("message does not fit its transfer"))?;
    Ok(writer.finish().to_vec())
}

/// Packs `reports` into transfers as the firmware does, in order and with as many in each as fit.
pub(crate) fn pack(reports: Vec<UnitMsg>) -> Result<Vec<Vec<u8>>, SimError> {
    let mut transfers = Vec::new();
    let mut reports = reports.into_iter();
    let mut held = None;
    while let Some(first) = held.take().or_else(|| reports.next()) {
        let mut buffer = [0; MAX_RELAYED_TRANSFER];
        let (used, unsent) =
            pack_queued(first, || reports.next(), &mut buffer, MAX_RELAYED_TRANSFER)
                .map_err(|_unwritable| SimError::InvalidInput("report does not fit a transfer"))?;
        transfers.push(buffer[..used].to_vec());
        held = unsent;
    }
    Ok(transfers)
}

/// Wraps a unit's `transfer` on `channel` in a `Relay` and sends it to the host through the
/// dongle's endpoint.
pub(crate) fn relay(
    unit: Uuid,
    (channel, transfer): ToHost,
    mux: Option<&mpsc::Sender<ToHost>>,
) -> Result<(), SimError> {
    if mux.is_none() {
        return Ok(());
    }
    let mut bytes = List::default();
    bytes
        .0
        .extend_from_slice(&transfer)
        .map_err(|_overflow| SimError::InvalidInput("relayed transfer exceeds the dongle limit"))?;
    let relayed = DongleToHost::Relay {
        unit,
        channel,
        bytes,
    };
    send(mux, (channel, encode(&relayed, DONGLE_TX)?))
}

/// A host request as one USB transfer.
#[cfg(test)]
pub(crate) fn encode_request(id: u16, body: odyssey_protocol::v1::Request) -> Vec<u8> {
    let message = odyssey_protocol::v1::HostMsg::Request { id, body };
    encode(&message, USB_TRANSFER).expect("a test request fits a transfer")
}

/// Every message of `transfer`; a transfer with anything unreadable fails the test.
#[cfg(test)]
pub(crate) fn read_all<M>((channel, transfer): &ToHost) -> Vec<M>
where
    M: odyssey_protocol::v1::frame::Decode + std::fmt::Debug,
{
    use odyssey_protocol::v1::frame::{Item, Reader};

    Reader::<M>::new(*channel, transfer)
        .map(|item| match item {
            Item::Message(message) => message,
            other => panic!("unreadable message in a transfer: {other:?}"),
        })
        .collect()
}
