//! Device control carried over USB bulk and the BLE L2CAP control channel: `v1` requests
//! in, responses and events out.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    BLE_SDU, Channel as WireChannel, HostMsg, Request, UNIT_USB_RX, UnitMsg,
};

/// A decoded request from any transport.
#[derive(Debug)]
pub(crate) struct Command {
    pub(crate) id: u16,
    pub(crate) request: Request,
}

static CMD_CH: Channel<CriticalSectionRawMutex, (Command, Origin), 8> = Channel::new();

/// The requests of one received transfer. A request whose body does not decode is `Err` with its
/// id, for the caller to answer `Error::Unsupported`. Request id 0 and anything else unreadable
/// is dropped.
pub(crate) fn requests(transfer: &[u8]) -> impl Iterator<Item = Result<HostMsg, u16>> + '_ {
    Reader::<HostMsg>::new(WireChannel::Control, transfer).filter_map(|item| match item {
        Item::Message(HostMsg::Request { id: 0, .. }) => {
            defmt::warn!("Dropping a request with id 0");
            None
        }
        Item::Message(message) => Some(Ok(message)),
        Item::Undecodable(id) => Some(Err(id)),
        Item::Unknown(tag) => {
            defmt::warn!("Dropping unknown host message tag {=u16}", tag);
            None
        }
        Item::Malformed(why) => {
            defmt::warn!(
                "Dropping malformed host message: {}",
                defmt::Debug2Format(&why)
            );
            None
        }
    })
}

#[derive(Clone, Copy, Default)]
struct NegotiatedLinks {
    usb: Option<(u32, bool)>,
    ble: Option<(u32, bool)>,
}

static NEGOTIATED: Mutex<CriticalSectionRawMutex, Cell<NegotiatedLinks>> =
    Mutex::new(Cell::new(NegotiatedLinks {
        usb: None,
        ble: None,
    }));

pub(crate) fn is_negotiated(origin: Origin) -> bool {
    NEGOTIATED.lock(|state| {
        let state = state.get();
        match origin {
            Origin::UsbBulk { generation } => state.usb == Some((generation, true)),
            Origin::Ble {
                session: Some(session),
            } => state.ble == Some((session, true)),
            Origin::Ble { session: None } => false,
        }
    })
}

pub(crate) fn ota_ready(origin: Origin) -> bool {
    NEGOTIATED.lock(|state| {
        let links = state.get();
        match origin {
            Origin::UsbBulk { generation } => links.usb.is_some_and(|(id, _)| id == generation),
            Origin::Ble {
                session: Some(session),
            } => links.ble.is_some_and(|(id, _)| id == session),
            Origin::Ble { session: None } => false,
        }
    })
}

pub(crate) fn set_negotiated(origin: Origin, compatible: bool) {
    NEGOTIATED.lock(|state| {
        let mut links = state.get();
        match origin {
            Origin::UsbBulk { generation } => links.usb = Some((generation, compatible)),
            Origin::Ble {
                session: Some(session),
            } => links.ble = Some((session, compatible)),
            Origin::Ble { session: None } => {}
        }
        state.set(links);
    });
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
#[derive(Clone, Copy, Debug)]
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
    /// Where an event that follows a request from this origin goes. A BLE event goes to
    /// whichever session is up, because pairing can drop the one that asked. A USB event keeps
    /// its connection, so a host that reconnected never receives it.
    pub(crate) fn for_events(self) -> Self {
        match self {
            Self::Ble { .. } => Self::Ble { session: None },
            bulk @ Self::UsbBulk { .. } => bulk,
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

/// Queues a request that arrived over BLE or USB bulk and that a board's own request handler
/// does not serve, so the device control task answers it. Returns `false` when the queue is full.
pub fn try_send_forwarded(id: u16, request: Request, origin: Origin) -> bool {
    CMD_CH.try_send((Command { id, request }, origin)).is_ok()
}

/// Waits for the next command from any transport.
pub(crate) async fn recv_cmd() -> (Command, Origin) {
    CMD_CH.receive().await
}
