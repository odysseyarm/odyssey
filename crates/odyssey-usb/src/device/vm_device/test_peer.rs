//! A hand-played unit on the far end of an in-process link.

use odyssey_protocol::FirmwareVersionString;
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    Capabilities, DeviceKind, Error as WireError, Hello, HostMsg, Request, Response, UnitMsg,
};
use tokio::sync::mpsc;

use super::VmDevice;
use crate::device::transport::encode;

pub(super) fn hello(max_message: u16) -> Hello {
    Hello::new(
        DeviceKind::Tracker,
        0x5210,
        [1, 2, 3, 4, 5, 6],
        [1, 0, 0],
        FirmwareVersionString::default(),
        Capabilities::default(),
        max_message,
    )
    .negotiate(odyssey_protocol::v1::HostHello {
        protocol: odyssey_protocol::PROTOCOL_RANGE,
    })
}

pub(super) struct Peer {
    pub(super) requests: mpsc::Receiver<Vec<u8>>,
    pub(super) replies: mpsc::Sender<Vec<u8>>,
}

pub(super) fn link() -> (VmDevice, Peer) {
    let (outgoing, requests) = mpsc::channel(64);
    let (replies, incoming) = mpsc::channel(64);
    (
        VmDevice::from_hello_channels(hello(512), outgoing, incoming),
        Peer { requests, replies },
    )
}

fn decode(transfer: &[u8]) -> (u16, Request) {
    let Some(Item::Message(HostMsg::Request { id, body })) =
        Reader::<HostMsg>::new(transfer).next()
    else {
        panic!("not a request: {transfer:?}");
    };
    (id, body)
}

impl Peer {
    /// The next request the host sent.
    pub(super) async fn request(&mut self) -> (u16, Request) {
        decode(&self.requests.recv().await.expect("the host sent a request"))
    }

    pub(super) fn try_request(&mut self) -> Option<(u16, Request)> {
        self.requests
            .try_recv()
            .ok()
            .map(|transfer| decode(&transfer))
    }

    pub(super) async fn send(&self, message: &UnitMsg) {
        self.send_transfer(encode(message, 512).expect("fits"))
            .await;
    }

    pub(super) async fn send_transfer(&self, transfer: Vec<u8>) {
        self.replies.send(transfer).await.expect("the host listens");
    }

    pub(super) async fn answer(&self, id: u16, result: Result<Response, WireError>) {
        self.send(&UnitMsg::Response { id, result }).await;
    }

    pub(super) async fn ok(&self, id: u16) {
        self.answer(id, Ok(Response::Ok)).await;
    }
}
