#![cfg(feature = "serde")]

use odyssey_protocol::v1::frame::{Item, Reader, Writer};
use odyssey_protocol::v1::rpc::TrackerControl;
use odyssey_protocol::v1::{Error, HostMsg, Request, Response};
use postcard_rpc::Endpoint as _;
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};
use serde::Serialize;

#[derive(Debug, Serialize, postcard_schema::Schema)]
pub struct ChangedRequest {
    action: u8,
}

postcard_rpc::endpoint!(
    ChangedControl,
    ChangedRequest,
    Result<Response, Error>,
    "odyssey/tracker/control"
);

#[test]
fn changed_schema_cannot_dispatch_as_an_existing_command() {
    let mut packet = [0; 64];
    let (header, body) = VarHeader {
        key: VarKey::Key8(ChangedControl::REQ_KEY),
        seq_no: VarSeq::Seq2(17),
    }
    .write_to_slice(&mut packet[1..])
    .expect("header fits");
    let length = 1
        + header.len()
        + postcard::to_slice(&ChangedRequest { action: 11 }, body)
            .expect("payload fits")
            .len();
    let mut transfer = postcard::to_stdvec(&(length as u16)).expect("length");
    transfer.extend_from_slice(&packet[..length]);
    let mut following = [0; 64];
    let mut writer = Writer::new(&mut following, 64);
    writer
        .push(&HostMsg::Request {
            id: 18,
            body: Request::CancelPairing,
        })
        .expect("fits");
    transfer.extend_from_slice(writer.finish());
    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    assert_ne!(ChangedControl::REQ_KEY, TrackerControl::REQ_KEY);
    assert!(matches!(items[0], Item::Undecodable(17)));
    assert!(matches!(
        items[1],
        Item::Message(HostMsg::Request {
            id: 18,
            body: Request::CancelPairing
        })
    ));
}

#[test]
fn noncanonical_rpc_tag_cannot_bypass_schema_verification() {
    let items: Vec<_> = Reader::<HostMsg>::new(&[4, 0x80, 0, 1, 11]).collect();
    assert!(matches!(
        items.as_slice(),
        [Item::Malformed(
            odyssey_protocol::v1::frame::Malformed::Message
        )]
    ));
}
