#![cfg(feature = "serde")]

use odyssey_protocol::DeviceName;
use odyssey_protocol::v1::frame::{Item, Reader, Writer};
use odyssey_protocol::v1::rpc::wire_key;
use odyssey_protocol::v1::{Channel, HostMsg, Prop, PropId, Request};
use postcard_rpc::{Key, Key4};
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};

/// Encodes to the same byte as `PropId::Name` under a different schema.
#[derive(Debug, postcard_schema::Schema)]
pub struct ChangedPropId(pub u8);

#[test]
fn a_changed_payload_schema_refuses_only_its_own_command() {
    let changed = Key::for_path::<(ChangedPropId, Prop)>("odyssey/Request/ReadProp");
    assert_ne!(wire_key(changed), Request::ReadProp(PropId::Name).key());

    let mut packet = [0; 64];
    let (header, body) = VarHeader {
        key: VarKey::Key4(Key4::from_key8(changed)),
        seq_no: VarSeq::Seq2(17),
    }
    .write_to_slice(&mut packet)
    .expect("header fits");
    body[0] = 0x02;
    let length = header.len() + 1;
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

    let items: Vec<_> = Reader::<HostMsg>::new(Channel::Control, &transfer).collect();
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
fn a_reply_only_schema_change_refuses_a_write_before_dispatch() {
    let changed_reply = Key::for_path::<(DeviceName, u16)>("odyssey/Request/SetName");
    let mut packet = [0; 64];
    let mut writer = Writer::new(&mut packet, 64);
    writer
        .push(&HostMsg::Request {
            id: 42,
            body: Request::SetName(DeviceName::from_str_lossy("test")),
        })
        .expect("fits");
    let compatible = writer.finish();
    let mut incompatible = compatible.to_vec();
    incompatible[2..6].copy_from_slice(&wire_key(changed_reply));
    assert!(matches!(
        Reader::<HostMsg>::new(Channel::Control, &incompatible).next(),
        Some(Item::Undecodable(42))
    ));
    assert!(matches!(
        Reader::<HostMsg>::new(Channel::Control, compatible).next(),
        Some(Item::Message(HostMsg::Request {
            id: 42,
            body: Request::SetName(_)
        }))
    ));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_noncanonical_report_tag_is_rejected() {
    use odyssey_protocol::v1::UnitMsg;
    use odyssey_protocol::v1::frame::Malformed;

    // An `ImpactReport` whose tag 4 is written in two bytes.
    let transfer = [4, 0x84, 0x00, 0xac, 0x02];
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Data, &transfer).collect();
    assert!(matches!(
        items.as_slice(),
        [Item::Malformed(Malformed::Message)]
    ));
}
