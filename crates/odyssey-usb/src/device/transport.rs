//! What a client needs from a link: whole transfers in both directions.
//!
//! A transfer is one USB bulk transfer, one BLE SDU or one relayed buffer, holding messages
//! framed by [`odyssey_protocol::v1::frame`]. The USB, Bluetooth, dongle relay and simulator
//! links all reduce to this, so one client serves them all.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use odyssey_protocol::v1::frame::{Decode, Item, Message, Reader, Writer};
use odyssey_protocol::v1::{Channel, ReportSupport};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use super::session::Updates;
use crate::{Error, Result};

/// Transfers queued towards the peer before `send` waits.
pub(super) const OUTGOING_CAPACITY: usize = 64;
/// Transfers queued from the peer before the reader waits.
pub(super) const INCOMING_CAPACITY: usize = 128;

/// The kind of link a [`Transport`] was built on, set by its constructor and never inferred
/// from a USB product name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinkKind {
    Usb,
    Relayed,
    /// Through a dongle of another protocol version, which relays nothing but updates.
    RelayedUpdates,
    /// The host's own Bluetooth adapter, straight to the unit.
    #[cfg(target_os = "linux")]
    Ble,
    #[cfg(any(test, feature = "sim"))]
    Simulated,
}

impl LinkKind {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Relayed | Self::RelayedUpdates => "a dongle",
            #[cfg(target_os = "linux")]
            Self::Ble => "this computer's Bluetooth",
            #[cfg(any(test, feature = "sim"))]
            Self::Simulated => "a simulated cable",
        }
    }

    /// Whether the unit is reached over a radio, where a peer without this wire format has no
    /// descriptor to tell it apart and can only be recognised by its silence.
    pub(super) const fn is_radio(self) -> bool {
        match self {
            Self::Relayed | Self::RelayedUpdates => true,
            #[cfg(target_os = "linux")]
            Self::Ble => true,
            Self::Usb => false,
            #[cfg(any(test, feature = "sim"))]
            Self::Simulated => false,
        }
    }

    /// How the unit on this link gets new firmware.
    pub(super) const fn updates(self) -> Updates {
        match self {
            Self::RelayedUpdates => Updates::OverLinkOnly,
            _ if self.is_radio() => Updates::OverLink,
            _ => Updates::Dfu,
        }
    }
}

/// Counts the requests of the dongle link that wait for a response on EP0, which has no way
/// for the device to push: the EP0 task polls only while one is outstanding.
#[derive(Debug, Default)]
pub(super) struct Interest {
    waiters: AtomicUsize,
    changed: Notify,
}

impl Interest {
    pub(super) fn hold(self: &Arc<Self>) -> InterestGuard {
        self.waiters.fetch_add(1, Ordering::AcqRel);
        self.changed.notify_one();
        InterestGuard(Arc::clone(self))
    }

    pub(super) fn active(&self) -> bool {
        self.waiters.load(Ordering::Acquire) > 0
    }

    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }
}

#[derive(Debug)]
pub(super) struct InterestGuard(Arc<Interest>);

impl Drop for InterestGuard {
    fn drop(&mut self) {
        self.0.waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One transfer from the peer and the channel it arrived on, which selects its decoder.
pub(super) type Incoming = (Channel, Vec<u8>);

/// A link before a client takes it over.
#[derive(Debug)]
pub(super) struct Transport {
    /// Transfers for the peer's control channel.
    pub(super) writer: mpsc::Sender<Vec<u8>>,
    /// Transfers from the peer's two channels.
    pub(super) incoming: mpsc::Receiver<Incoming>,
    pub(super) cancel: CancellationToken,
    pub(super) kind: LinkKind,
    /// Largest transfer the link carries to the peer, before the peer's own `Hello` limit.
    pub(super) limit: usize,
}

/// The sending half of a [`Transport`], with the size every transfer must respect.
#[derive(Clone, Debug)]
pub(super) struct TransferTx {
    pub(super) writer: mpsc::Sender<Vec<u8>>,
    pub(super) limit: usize,
}

impl TransferTx {
    pub(super) fn encode<M: Message>(&self, message: &M) -> Result<Vec<u8>> {
        encode(message, self.limit)
    }

    pub(super) async fn send<M: Message>(&self, message: &M) -> Result<()> {
        let transfer = self.encode(message)?;
        self.writer
            .send(transfer)
            .await
            .map_err(|_closed| Error::Closed)
    }

    pub(super) fn with_limit(&self, limit: usize) -> Self {
        Self {
            writer: self.writer.clone(),
            limit: self.limit.min(limit),
        }
    }
}

/// One message as a transfer of at most `limit` bytes.
pub(super) fn encode<M: Message>(message: &M, limit: usize) -> Result<Vec<u8>> {
    let mut buffer = vec![0; limit];
    let mut writer = Writer::new(&mut buffer, limit);
    writer.push(message).map_err(Error::MessageTooLarge)?;
    Ok(writer.finish().to_vec())
}

/// Reads the messages of a transfer from `channel` in order, preserving the ID of any reply
/// with an invalid body.
pub(super) fn messages<M: Decode>(
    channel: Channel,
    transfer: &[u8],
    label: &'static str,
    report_support: Option<ReportSupport>,
) -> impl Iterator<Item = std::result::Result<M, u16>> {
    let reader = Reader::<M>::new(channel, transfer);
    let reader = match report_support {
        Some(support) => reader.with_report_support(support),
        None => reader,
    };
    reader.filter_map(move |item| match item {
        Item::Message(message) => Some(Ok(message)),
        Item::Undecodable(id) => Some(Err(id)),
        Item::Unknown(tag) => {
            debug!("{label}: skipping unknown message tag {tag}");
            None
        }
        Item::Malformed(why) => {
            warn!("{label}: skipping malformed message: {why:?}");
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::{HostMsg, Request};

    use super::*;

    #[test]
    fn a_message_beyond_the_limit_is_refused() {
        let message = HostMsg::Request {
            id: 1,
            body: Request::Reboot,
        };
        encode(&message, 64).unwrap();
        assert!(matches!(
            encode(&message, 2),
            Err(Error::MessageTooLarge(_))
        ));
    }
}
