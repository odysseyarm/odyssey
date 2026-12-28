//! The ways to build a [`Transport`].

use nusb::Interface;
use odyssey_protocol::v1::{Channel, UNIT_USB_RX};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument as _, debug, error, trace};

use super::hex_address::HexAddress;
use super::mux_device::MuxDevice;
use super::mux_transport::{UnitRoute, register_route, unregister_route};
use super::transport::{INCOMING_CAPACITY, Incoming, LinkKind, OUTGOING_CAPACITY, Transport};
use super::usb_bulk_io::{
    BulkEndpoints, BulkIn, BulkOut, open_bulk_endpoints, spawn_reader, spawn_writer,
};
use crate::Result;

impl Transport {
    /// A unit over USB. Every transfer goes out on the vendor interface's bulk OUT endpoint.
    /// Responses and events come in on the control bulk IN endpoint, reports on the data one.
    ///
    /// # Errors
    /// Returns the endpoint error when the interface lacks one of the bulk endpoints.
    pub(super) fn usb(iface: &Interface) -> Result<Self> {
        Ok(Self::bulk(open_bulk_endpoints(iface)?))
    }

    /// A unit on opened bulk endpoints. A fault that ends any of the three closes the link.
    pub(super) fn bulk<I: BulkIn, O: BulkOut>(endpoints: BulkEndpoints<I, O>) -> Self {
        let (writer, writer_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();
        // Each transfer ends with a short packet or a zero-length packet, so firmware that
        // reads by transfer sees its boundary.
        spawn_writer(endpoints.out, writer_rx, "usb", cancel.clone());
        // When either reader ends, the dispatcher sees the stream close and fails its requests.
        spawn_reader(
            endpoints.control_in,
            Channel::Control,
            incoming_tx.clone(),
            "usb",
            cancel.clone(),
        );
        spawn_reader(
            endpoints.data_in,
            Channel::Data,
            incoming_tx,
            "usb",
            cancel.clone(),
        );
        Self {
            writer,
            incoming,
            cancel,
            kind: LinkKind::Usb,
            limit: UNIT_USB_RX,
        }
    }

    /// A unit over in-process channels of whole transfers.
    ///
    /// What the host sends comes out of the receiver paired with `writer`, and what is put into
    /// the sender paired with `incoming` arrives as if from the unit. Dropping that sender
    /// closes the link.
    #[cfg(any(test, feature = "sim"))]
    pub(super) fn from_channels(
        writer: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<Incoming>,
    ) -> Self {
        Self {
            writer,
            incoming,
            cancel: CancellationToken::new(),
            kind: LinkKind::Simulated,
            limit: UNIT_USB_RX,
        }
    }

    /// The unit at `unit`, reached by relaying its transfers through `mux`.
    pub(super) fn relay(mux: MuxDevice, unit: [u8; 6]) -> Self {
        use rand::Rng as _;
        let transport_id: u32 = rand::thread_rng().r#gen();
        let address = HexAddress(unit);
        let limit = mux.relay_limit();
        let kind = if mux.hello().protocol_compatibility().is_eq() {
            LinkKind::Relayed
        } else {
            LinkKind::RelayedUpdates
        };
        debug!("relay [ID:{transport_id}] opened for unit {address}");
        let (writer, mut writer_rx) = mpsc::channel::<Vec<u8>>(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel::<Incoming>(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();

        let registered_route = incoming_tx.downgrade();
        register_route(
            mux.routes(),
            unit,
            UnitRoute {
                sender: incoming_tx,
                cancel: cancel.clone(),
            },
        );

        // Ends when the transport is dropped or the dongle link fails.
        let cancel_writer = cancel.clone();
        let writer_mux = mux.clone();
        tokio::spawn(
            async move {
                loop {
                    let transfer = tokio::select! {
                        biased;
                        () = cancel_writer.cancelled() => break,
                        transfer = writer_rx.recv() => match transfer {
                            Some(transfer) => transfer,
                            None => break,
                        },
                    };
                    trace!("relay writer: sending a transfer to unit {address}");
                    let result = tokio::select! {
                        biased;
                        () = cancel_writer.cancelled() => break,
                        result = writer_mux.send_relay(unit, &transfer, &cancel_writer) => result,
                    };
                    if let Err(e) = result {
                        error!("relay to {address} failed: {e}");
                        break;
                    }
                }
                cancel_writer.cancel();
                debug!("relay writer [ID:{transport_id}] exits");
            }
            .in_current_span(),
        );

        // Removes the route once the transport is cancelled.
        let cancel_reader = cancel.clone();
        tokio::spawn(
            async move {
                cancel_reader.cancelled().await;
                unregister_route(mux.routes(), unit, &registered_route);
                debug!("relay [ID:{transport_id}] route for {address} removed");
            }
            .in_current_span(),
        );

        Self {
            writer,
            incoming,
            cancel,
            kind,
            limit,
        }
    }

    /// The unit with BLE address `address`, over the host's own Bluetooth adapter.
    ///
    /// The address is little-endian, as on air: the order of the unit's UUID. The host must be
    /// one of the unit's bonds. Dropping the transport closes the link.
    ///
    /// # Errors
    /// Returns the socket error when the unit cannot be reached, does not accept the channels,
    /// or the kernel cannot encrypt the link.
    #[cfg(target_os = "linux")]
    pub(super) async fn l2cap(address: [u8; 6]) -> Result<Self> {
        super::l2cap_transport::connect(address)
            .await
            .map(Self::l2cap_link)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn l2cap_link(link: super::l2cap_transport::L2capLink) -> Self {
        let (writer, writer_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();
        super::l2cap_transport::spawn(link, writer_rx, incoming_tx, &cancel);
        Self {
            writer,
            incoming,
            cancel,
            kind: LinkKind::Ble,
            limit: odyssey_protocol::v1::BLE_SDU,
        }
    }
}
