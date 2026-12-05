//! The ways to build a [`Transport`].

use nusb::Interface;
use odyssey_protocol::v1::{MAX_RELAYED_TRANSFER, UNIT_USB_RX};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, trace};

use super::hex_address::HexAddress;
use super::mux_device::MuxDevice;
use super::mux_transport::{UnitRoute, register_route, unregister_route};
use super::transport::{INCOMING_CAPACITY, LinkKind, OUTGOING_CAPACITY, Transport};
use super::usb_bulk_io::{TransferReader, open_bulk_endpoints, spawn_writer};
use crate::Result;

impl Transport {
    /// A unit over USB. Every transfer goes out on the vendor interface's bulk OUT endpoint;
    /// responses, events, reports and image data come in on bulk IN.
    ///
    /// # Errors
    /// Returns the endpoint error when the interface lacks either bulk endpoint.
    pub(super) fn usb(iface: &Interface) -> Result<Self> {
        let (in_ep, out_ep) = open_bulk_endpoints(iface)?;
        let (writer, writer_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();
        // Each transfer ends with a short packet or a zero-length packet, so firmware that
        // reads by transfer sees its boundary.
        spawn_writer(out_ep, writer_rx, "usb", cancel.clone());
        // Ends when the endpoint fails or the client is gone. The dispatcher then sees the
        // stream close and fails its requests.
        let mut reader = TransferReader::new(in_ep, "usb");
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
            info!("usb reader exits");
        });
        Ok(Self {
            writer,
            incoming,
            cancel,
            kind: LinkKind::Usb,
            limit: UNIT_USB_RX,
        })
    }

    /// A unit over in-process channels of whole transfers. What the host sends comes out of the
    /// receiver paired with `writer`, and what is put into the sender paired with `incoming`
    /// arrives as if from the unit. Dropping that sender closes the link.
    #[cfg(any(test, feature = "sim"))]
    pub(super) fn from_channels(
        writer: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<Vec<u8>>,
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
        debug!("relay [ID:{transport_id}] opened for unit {address}");
        let (writer, mut writer_rx) = mpsc::channel::<Vec<u8>>(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel::<Vec<u8>>(INCOMING_CAPACITY);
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
        tokio::spawn(async move {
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
        });

        // Removes the route once the transport is cancelled.
        let cancel_reader = cancel.clone();
        tokio::spawn(async move {
            cancel_reader.cancelled().await;
            unregister_route(mux.routes(), unit, &registered_route);
            debug!("relay [ID:{transport_id}] route for {address} removed");
        });

        Self {
            writer,
            incoming,
            cancel,
            kind: LinkKind::Relayed,
            limit: MAX_RELAYED_TRANSFER,
        }
    }

    /// The unit with BLE address `address` (little-endian, as on air: the order of the unit's
    /// uuid), over the host's own Bluetooth adapter. The host must be one of the unit's bonds.
    /// Dropping the transport closes the link.
    ///
    /// # Errors
    /// Returns the socket error when the unit cannot be reached, does not accept the channels,
    /// or the kernel cannot encrypt the link.
    #[cfg(target_os = "linux")]
    pub(super) async fn l2cap(address: [u8; 6]) -> Result<Self> {
        let link = super::l2cap_transport::connect(address).await?;
        let (writer, writer_rx) = mpsc::channel(OUTGOING_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(INCOMING_CAPACITY);
        let cancel = CancellationToken::new();
        super::l2cap_transport::spawn(link, writer_rx, incoming_tx, &cancel);
        Ok(Self {
            writer,
            incoming,
            cancel,
            kind: LinkKind::Ble,
            limit: odyssey_protocol::v1::BLE_SDU,
        })
    }
}
