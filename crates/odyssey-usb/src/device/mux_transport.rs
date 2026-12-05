//! The link to a dongle, and the table that routes the transfers of the units behind it.
//!
//! USB carries two channels to the dongle. EP0 carries requests and their responses only. Bulk
//! carries relayed unit transfers both ways and everything unsolicited: device-list changes,
//! pairing results and accessory events. The bulk reader therefore runs before any request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use nusb::Interface;
use odyssey_protocol::v1::{DONGLE_RX, EP0_TRANSFER};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::info;

use super::control_transfer::spawn_ep0;
use super::transport::{INCOMING_CAPACITY, Interest, OUTGOING_CAPACITY};
use super::usb_bulk_io::{TransferReader, open_bulk_endpoints, spawn_writer};
use crate::Result;

/// Both halves of a unit route have one owner. Replacing its incoming channel also cancels the
/// old outgoing task, including any queued stream cleanup.
#[derive(Debug)]
pub(super) struct UnitRoute {
    pub(super) sender: mpsc::Sender<Vec<u8>>,
    pub(super) cancel: CancellationToken,
}

pub(super) type UnitRoutes = Mutex<HashMap<[u8; 6], UnitRoute>>;

/// The routing table is a plain map that is never left half-updated, so a panic elsewhere while
/// it was held does not invalidate it.
pub(super) fn lock_routes(routes: &UnitRoutes) -> MutexGuard<'_, HashMap<[u8; 6], UnitRoute>> {
    routes.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn register_route(routes: &UnitRoutes, address: [u8; 6], route: UnitRoute) {
    let mut routes = lock_routes(routes);
    if let Some(previous) = routes.insert(address, route) {
        previous.cancel.cancel();
    }
}

pub(super) fn unregister_route(
    routes: &UnitRoutes,
    address: [u8; 6],
    registered: &mpsc::WeakSender<Vec<u8>>,
) {
    let mut routes = lock_routes(routes);
    if let Some(registered) = registered.upgrade()
        && routes
            .get(&address)
            .is_some_and(|route| route.sender.same_channel(&registered))
    {
        routes.remove(&address);
    }
}

/// A dongle link before a [`MuxDevice`](super::MuxDevice) takes it over.
#[derive(Debug)]
pub(super) struct MuxTransport {
    /// Transfers that carry requests to the dongle.
    pub(super) control: mpsc::Sender<Vec<u8>>,
    pub(super) control_limit: usize,
    /// Transfers that carry relayed unit transfers to the dongle.
    pub(super) bulk: mpsc::Sender<Vec<u8>>,
    pub(super) bulk_limit: usize,
    /// Transfers from the dongle, from either channel.
    pub(super) incoming: mpsc::Receiver<Vec<u8>>,
    pub(super) interest: Option<Arc<Interest>>,
    pub(super) cancel: CancellationToken,
}

impl MuxTransport {
    /// Starts the EP0 task, the bulk writer and the bulk reader of a claimed dongle interface.
    ///
    /// # Errors
    /// Returns the endpoint error when the interface lacks the bulk endpoints.
    pub(super) fn usb(iface: Interface) -> Result<Self> {
        let (in_ep, out_ep) = open_bulk_endpoints(&iface)?;
        let (control, control_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (bulk, bulk_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();
        let interest = Arc::new(Interest::default());
        spawn_ep0(
            iface,
            control_rx,
            incoming_tx.clone(),
            Arc::clone(&interest),
            cancel.clone(),
        );
        spawn_writer(out_ep, bulk_rx, "mux usb", cancel.clone());
        let mut reader = TransferReader::new(in_ep, "mux usb");
        let reader_cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                let transfer = tokio::select! {
                    () = reader_cancel.cancelled() => break,
                    () = incoming_tx.closed() => break,
                    transfer = reader.next_transfer() => match transfer {
                        Some(transfer) => transfer,
                        None => break,
                    },
                };
                tokio::select! {
                    () = reader_cancel.cancelled() => break,
                    result = incoming_tx.send(transfer) => if result.is_err() { break; },
                }
            }
            reader_cancel.cancel();
            info!("mux usb reader exits");
        });
        Ok(Self {
            control,
            control_limit: EP0_TRANSFER,
            bulk,
            bulk_limit: DONGLE_RX,
            incoming,
            interest: Some(interest),
            cancel,
        })
    }

    /// A dongle link over in-process channels: `outgoing` receives every transfer the host
    /// sends, `incoming` supplies what the dongle sends.
    #[cfg(any(test, feature = "sim"))]
    pub(super) fn from_channels(
        outgoing: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<Vec<u8>>,
    ) -> Self {
        Self {
            control: outgoing.clone(),
            control_limit: DONGLE_RX,
            bulk: outgoing,
            bulk_limit: DONGLE_RX,
            incoming,
            interest: None,
            cancel: CancellationToken::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replacing_route_closes_old_link_and_stale_cleanup_keeps_new_link() {
        let routes = UnitRoutes::default();
        let address = [1, 2, 3, 4, 5, 6];
        let (old_sender, mut old_receiver) = mpsc::channel(1);
        let old_registration = old_sender.downgrade();
        let old_cancel = CancellationToken::new();
        register_route(
            &routes,
            address,
            UnitRoute {
                sender: old_sender,
                cancel: old_cancel.clone(),
            },
        );
        let (new_sender, mut new_receiver) = mpsc::channel(1);
        let new_cancel = CancellationToken::new();
        register_route(
            &routes,
            address,
            UnitRoute {
                sender: new_sender,
                cancel: new_cancel.clone(),
            },
        );
        assert!(old_cancel.is_cancelled());
        assert!(old_receiver.recv().await.is_none());
        unregister_route(&routes, address, &old_registration);
        lock_routes(&routes)
            .get(&address)
            .unwrap()
            .sender
            .try_send(vec![17])
            .unwrap();
        assert_eq!(new_receiver.recv().await, Some(vec![17]));
        assert!(!new_cancel.is_cancelled());
    }
}
