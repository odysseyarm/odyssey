//! A hand-played unit on the far end of an in-process link.

use odyssey_protocol::FirmwareVersion;
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    Capabilities, Channel, DeviceKind, Error as WireError, Hello, HostMsg, Request, Response,
    UnitMsg,
};
use tokio::sync::mpsc;

use super::VmDevice;
use crate::device::transport::encode;

pub(in crate::device) fn hello(max_message: u16) -> Hello {
    Hello::new(
        DeviceKind::Tracker,
        0x5210,
        [1, 2, 3, 4, 5, 6],
        FirmwareVersion::default(),
        Capabilities::default(),
        max_message,
    )
}

pub(in crate::device) struct Peer {
    pub(super) requests: mpsc::Receiver<Vec<u8>>,
    pub(super) keys: std::collections::HashMap<u16, odyssey_protocol::v1::rpc::WireKey>,
    pub(super) replies: mpsc::Sender<(Channel, Vec<u8>)>,
}

pub(in crate::device) fn link() -> (VmDevice, Peer) {
    Peer::behind(|outgoing, incoming| VmDevice::from_hello_channels(hello(512), outgoing, incoming))
}

fn decode(transfer: &[u8]) -> (u16, Request) {
    let Some(Item::Message(HostMsg::Request { id, body })) =
        Reader::<HostMsg>::new(Channel::Control, transfer).next()
    else {
        panic!("not a request: {transfer:?}");
    };
    (id, body)
}

impl Peer {
    /// What `connect` makes of the host's ends of a link, and the unit on the far end.
    pub(in crate::device) fn behind<T>(
        connect: impl FnOnce(mpsc::Sender<Vec<u8>>, mpsc::Receiver<(Channel, Vec<u8>)>) -> T,
    ) -> (T, Self) {
        let (outgoing, requests) = mpsc::channel(64);
        let (replies, incoming) = mpsc::channel(64);
        let peer = Self {
            requests,
            keys: std::collections::HashMap::new(),
            replies,
        };
        (connect(outgoing, incoming), peer)
    }

    /// The next request the host sent.
    pub(in crate::device) async fn request(&mut self) -> (u16, Request) {
        let (id, body) = decode(&self.requests.recv().await.expect("the host sent a request"));
        self.keys.insert(id, body.key());
        (id, body)
    }

    pub(in crate::device) fn try_request(&mut self) -> Option<(u16, Request)> {
        let transfer = self.requests.try_recv().ok()?;
        let (id, body) = decode(&transfer);
        self.keys.insert(id, body.key());
        Some((id, body))
    }

    pub(in crate::device) async fn send(&self, message: &UnitMsg) {
        let channel = if message.is_report() {
            Channel::Data
        } else {
            Channel::Control
        };
        self.send_transfer(channel, encode(message, 512).expect("fits"))
            .await;
    }

    pub(in crate::device) async fn send_transfer(&self, channel: Channel, transfer: Vec<u8>) {
        self.replies
            .send((channel, transfer))
            .await
            .expect("the host listens");
    }

    pub(in crate::device) async fn answer(&mut self, id: u16, result: Result<Response, WireError>) {
        let key = self.keys.remove(&id).expect("request key was recorded");
        self.send(&UnitMsg::Response { id, key, result }).await;
    }

    pub(in crate::device) async fn ok(&mut self, id: u16) {
        self.answer(id, Ok(Response::Ok)).await;
    }
}
