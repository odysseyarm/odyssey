#![cfg(feature = "serde")]

use odyssey_protocol::v1::frame::{Item, Malformed, Reader, Writer};
use odyssey_protocol::v1::rpc::Keyed as _;
use odyssey_protocol::v1::{HostMsg, PropId, Request};
use postcard_rpc::Key;
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};

/// Encodes to the same byte as `PropId::Name` under a different schema.
#[derive(Debug, postcard_schema::Schema)]
pub struct ChangedPropId(pub u8);

#[test]
fn a_changed_payload_schema_refuses_only_its_own_command() {
    let changed = Key::for_path::<ChangedPropId>("odyssey/Request/ReadProp");
    assert_ne!(changed, Request::ReadProp(PropId::Name).key());

    let mut packet = [0; 64];
    let (header, body) = VarHeader {
        key: VarKey::Key8(changed),
        seq_no: VarSeq::Seq2(17),
    }
    .write_to_slice(&mut packet[1..])
    .expect("header fits");
    // Decodes as Request::ReadProp(PropId::Name); only the key tells the schemas apart.
    body[..2].copy_from_slice(&[0x01, 0x02]);
    let length = 1 + header.len() + 2;
    let mut transfer = postcard::to_stdvec(&(length as u16)).expect("length");
    transfer.extend_from_slice(&packet[..length]);
    let mut following = [0; 64];
    let mut writer = Writer::new(&mut following, 64);
    writer
        .push(&HostMsg::Request {
            id: 18,
            body: Request::ReadProp(PropId::Name),
        })
        .expect("fits");
    transfer.extend_from_slice(writer.finish());

    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    assert!(matches!(items[0], Item::Undecodable(17)));
    assert!(matches!(
        items[1],
        Item::Message(HostMsg::Request {
            id: 18,
            body: Request::ReadProp(PropId::Name)
        })
    ));
}

#[test]
fn noncanonical_rpc_tag_cannot_bypass_schema_verification() {
    let items: Vec<_> = Reader::<HostMsg>::new(&[4, 0x80, 0, 1, 11]).collect();
    assert!(matches!(
        items.as_slice(),
        [Item::Malformed(Malformed::Message)]
    ));
}
