//! Device control carried over USB bulk and the BLE L2CAP control channel: `v1` requests
//! in, responses and events out.

use core::cell::Cell;

use donger_common::links::{self, Link};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use odyssey_protocol::v1::{BLE_SDU, Request, UNIT_USB_RX, UnitMsg};
use tracker_link::pairing::Requester;

/// A decoded request from any transport.
#[derive(Debug)]
pub(crate) struct Command {
    pub(crate) id: u16,
    pub(crate) request: Request,
}

static CMD_CH: Channel<CriticalSectionRawMutex, (Command, Origin), 8> = Channel::new();

/// Whether the host at `origin` speaks a compatible protocol.
pub(crate) fn is_negotiated(origin: Origin) -> bool {
    origin.link().is_some_and(links::is_negotiated)
}

/// Whether the host at `origin` said `Hello`, which is enough to update the unit.
pub(crate) fn ota_ready(origin: Origin) -> bool {
    origin.link().is_some_and(links::said_hello)
}

pub(crate) fn set_negotiated(origin: Origin, compatible: bool) {
    if let Some(link) = origin.link() {
        links::set_hello(link, compatible);
    }
}

/// Where responses and events for USB bulk IN go. The board that owns the bulk IN endpoint
/// registers it, since this crate's own object mode is not the only one.
static USB_SINK: Mutex<CriticalSectionRawMutex, Cell<Option<fn(UnitMsg, u32)>>> =
    Mutex::new(Cell::new(None));

/// Registers the sink for messages to USB connection `generation`, which drops one for a
/// connection that has ended.
pub fn register_usb_sink(sink: fn(UnitMsg, u32)) {
    USB_SINK.lock(|slot| slot.set(Some(sink)));
}

pub(crate) fn send_usb(msg: UnitMsg, generation: u32) {
    if let Some(sink) = USB_SINK.lock(Cell::get) {
        sink(msg, generation);
    }
}

/// Where a command came from, and so where its replies go.
#[derive(Clone, Copy, Debug, defmt::Format)]
pub enum Origin {
    /// Read from USB bulk. Replies go to the bulk IN queue of the same USB connection.
    UsbBulk {
        /// USB connection the request arrived on; a reply for an older one is dropped.
        generation: u32,
    },
    /// Replies go to the L2CAP channels.
    Ble {
        /// BLE session the request arrived in. `None` delivers to whichever session is up, for
        /// results that outlive the link that asked, such as a pairing that drops it.
        session: Option<u32>,
    },
}

impl Origin {
    /// The link that this names. `None` for whichever BLE session is up.
    pub(crate) fn link(self) -> Option<Link> {
        match self {
            Self::UsbBulk { generation } => Some(Link::Usb { generation }),
            Self::Ble { session } => session.map(|session| Link::Ble { session }),
        }
    }

    /// Largest transfer the unit accepts from this origin, as `Hello` advertises it.
    pub(crate) fn max_message(self) -> u16 {
        let limit = match self {
            Self::UsbBulk { .. } => UNIT_USB_RX,
            Self::Ble { .. } => BLE_SDU,
        };
        u16::try_from(limit).expect("transfer limits fit u16")
    }
}

impl From<Origin> for Requester {
    fn from(origin: Origin) -> Self {
        match origin {
            Origin::UsbBulk { generation } => Self::Usb { generation },
            Origin::Ble { .. } => Self::Ble,
        }
    }
}

/// Where the end of a pairing window goes. Over BLE that is whichever session is up, because
/// pairing can drop the one that asked. A USB host that reconnected never receives it.
impl From<Requester> for Origin {
    fn from(requester: Requester) -> Self {
        match requester {
            Requester::Usb { generation } => Self::UsbBulk { generation },
            Requester::Ble => Self::Ble { session: None },
        }
    }
}

/// Queues a request that arrived over BLE or USB bulk and that a board's own request handler
/// does not serve, so the device control task answers it. Returns `false` when the queue is full.
pub fn try_send_forwarded(id: u16, request: Request, origin: Origin) -> bool {
    CMD_CH.try_send((Command { id, request }, origin)).is_ok()
}

/// Waits for the next command from any transport.
pub(crate) async fn recv_cmd() -> (Command, Origin) {
    CMD_CH.receive().await
}
