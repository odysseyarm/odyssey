//! Byte-exact pins of postcard encodings for negotiated wire family `v1`, currently protocol 0.6.0. Every expected array is
//! derived by hand from postcard's rules: enum variant indices and integers are varints (7 bits
//! per byte, low group first, high bit set on all but the last), structs and tuples have no framing, `Option`
//! is `0x00` or `0x01` plus the value, and strings and `serde_bytes` arrays carry a varint length.
#![cfg(feature = "serde")]

use odyssey_protocol::v1::frame::{
    Batch as _, Item, Malformed, Reader, WriteError, Writer, pack_queued,
};
use odyssey_protocol::v1::rpc::Keyed as _;
use odyssey_protocol::v1::{
    BLE_SDU, Capabilities, Channel, DONGLE_TX, DeviceKind, DongleToHost, Hello, HostMsg,
    HostToDongle, MAX_HELLO_TRANSFER, MAX_MESSAGE, MAX_OTA_DATA, MAX_RELAYED_TRANSFER, PropId,
    ProtocolRange, Request, UnitMsg,
};
use odyssey_protocol::{AccelReport, BatteryReport, ImpactReport, List, MarkersReport};
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};

fn hello() -> Hello {
    let mut hello = Hello::new(
        DeviceKind::Tracker,
        0x5210,
        [1, 2, 3, 4, 5, 6],
        [1, 2, 3],
        "1.2.3".parse().expect("fits"),
        Capabilities(0x3ff),
        512,
    )
    .negotiate(odyssey_protocol::v1::HostHello {
        protocol: ProtocolRange {
            min: [0, 6, 0],
            max: [0, 6, 0],
        },
    });
    hello.data_schema_hash = [0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4];
    hello
}

#[test]
fn widest_hello_fits_max_hello_transfer() {
    let hello = Hello {
        kind: DeviceKind::Unknown(u16::MAX),
        product_id: u16::MAX,
        serial: [u8::MAX; 6],
        firmware_semver: [u32::MAX; 3],
        firmware_version: "9".repeat(80).parse().expect("fits"),
        protocol: ProtocolRange {
            min: [u16::MAX; 3],
            max: [u16::MAX; 3],
        },
        selected_protocol: Some([u16::MAX; 3]),
        data_schema_hash: [u8::MAX; 8],
        capabilities: Capabilities(u32::MAX),
        ota_revision: u8::MAX,
        ota_bootloader: [u32::MAX; 3],
        ota_netcore: u16::MAX,
        max_message: u16::MAX,
    };
    let mut buf = [0; MAX_HELLO_TRANSFER];
    let mut writer = Writer::new(&mut buf, MAX_HELLO_TRANSFER);
    writer
        .push(&UnitMsg::Response {
            id: u16::MAX,
            result: Ok(odyssey_protocol::v1::Response::Hello(hello)),
        })
        .expect("the widest Hello fits MAX_HELLO_TRANSFER");
}

#[test]
fn hello_encoding_is_pinned() {
    #[rustfmt::skip]
    let expected = [
        0x00,                         // kind: Tracker = 0
        0x90, 0xa4, 0x01,             // product_id 0x5210 = 21008 = 0x10 + 0x24 * 128 + 1 * 16384
        0x06, 1, 2, 3, 4, 5, 6,       // serial: serde_bytes, length 6
        1, 2, 3,                      // firmware_semver
        5, b'1', b'.', b'2', b'.', b'3',
        0, 6, 0, 0, 6, 0,             // protocol: min then max
        0x08, 0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4, // data_schema_hash: serde_bytes, length 8
        0xff, 0x07,                   // capabilities 0x3ff = 127 + 7 * 128
        1, 0, 0, 0, 0,                // OTA revision and installed component versions
        0x80, 0x04,                   // max_message 512 = 0 + 4 * 128
        1, 0, 6, 0,                   // selected protocol 0.6.0
    ];
    let bytes = postcard::to_stdvec(&hello()).expect("hello encodes");
    assert_eq!(bytes, expected);
    assert_eq!(
        postcard::from_bytes::<Hello>(&bytes).expect("hello decodes"),
        hello()
    );
}

fn read_prop_request() -> HostMsg {
    HostMsg::Request {
        id: 300,
        body: Request::ReadProp(PropId::Name),
    }
}

#[test]
fn request_carries_the_key_of_its_command_and_its_sequence() {
    let mut buffer = [0; 32];
    let mut writer = Writer::new(&mut buffer, 32);
    writer.push(&read_prop_request()).expect("fits");
    let (length, message) = postcard::take_from_bytes::<u16>(writer.finish()).expect("length");
    assert_eq!(usize::from(length), message.len());
    assert_eq!(message[0], 0);
    let (header, body) = VarHeader::take_from_slice(&message[1..]).expect("RPC header");
    assert_eq!(
        header.key,
        VarKey::Key8(Request::ReadProp(PropId::Name).key())
    );
    assert_eq!(header.seq_no, VarSeq::Seq2(300));
    assert_eq!(body, [0x01, 0x02], "Request::ReadProp, PropId::Name");
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn response_encoding_is_pinned_and_echoes_the_request_id() {
    let prop = odyssey_protocol::v1::Response::Prop(odyssey_protocol::v1::Prop::Name(
        odyssey_protocol::DeviceName::from_str_lossy("ody"),
    ));
    let key = prop.key();
    let response = UnitMsg::Response {
        id: 300,
        result: Ok(prop),
    };
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(&response).expect("fits");
    let transfer = writer.finish();
    let (_, message) = postcard::take_from_bytes::<u16>(transfer).expect("length");
    let (header, _) = VarHeader::take_from_slice(&message[1..]).expect("RPC header");
    assert_eq!(header.key, VarKey::Key8(key));
    assert_eq!(header.seq_no, VarSeq::Seq2(300));
    let items: Vec<_> = Reader::<UnitMsg>::new(transfer).collect();
    let [
        Item::Message(UnitMsg::Response {
            id: 300,
            result: Ok(_),
        }),
    ] = items.as_slice()
    else {
        panic!("{items:?}");
    };
}

#[test]
fn stream_report_encodings_are_pinned() {
    let impact = UnitMsg::ImpactReport(ImpactReport { timestamp: 300 });
    assert_eq!(
        postcard::to_stdvec(&impact).expect("impact encodes"),
        [0x04, 0xac, 0x02]
    );
    let battery = UnitMsg::BatteryReport(BatteryReport {
        percent: 87,
        charging: true,
    });
    assert_eq!(
        postcard::to_stdvec(&battery).expect("battery encodes"),
        [0x05, 87, 0x01]
    );
    let mut buffer = [0; 16];
    let mut writer = Writer::new(&mut buffer, 16);
    writer.push(&impact).expect("fits");
    writer.push(&battery).expect("fits");
    assert_eq!(
        writer.finish(),
        [0x03, 0x04, 0xac, 0x02, 0x03, 0x05, 87, 0x01]
    );
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn an_unknown_tag_is_skipped_and_the_next_message_reads() {
    let transfer = [
        0x03, 0x7f, 0xaa, 0xbb, // tag 127 is past the 13 known variants
        0x04, 0xc8, 0x01, 0x01, 0x02, // tag 200 as a two-byte varint, with a payload
        0x03, 0x04, 0xac, 0x02, // ImpactReport { timestamp: 300 }
    ];
    let items: Vec<_> = Reader::<UnitMsg>::new(&transfer).collect();
    let [
        Item::Unknown(127),
        Item::Unknown(200),
        Item::Message(UnitMsg::ImpactReport(ImpactReport { timestamp: 300 })),
    ] = items.as_slice()
    else {
        panic!("{items:?}");
    };
}

#[test]
fn an_unknown_host_message_tag_is_skipped() {
    let items: Vec<_> = Reader::<HostMsg>::new(&[0x02, 0x09, 0x00]).collect();
    assert_eq!(items.len(), 1);
    assert!(matches!(items[0], Item::Unknown(9)), "{items:?}");
}

#[test]
fn broken_lengths_stop_the_reader() {
    for transfer in [
        &[0x00][..],             // zero length
        &[0x05, 0x00, 0x01][..], // longer than the rest
        &[0x80][..],             // varint that never ends
        &[0x12, 0x07][..],       // 18 bytes announced, 1 present
    ] {
        let items: Vec<_> = Reader::<HostMsg>::new(transfer).collect();
        assert_eq!(
            items.len(),
            1,
            "{transfer:?}: the reader cannot find a next message"
        );
        assert!(
            matches!(items[0], Item::Malformed(Malformed::Length)),
            "{transfer:?}"
        );
    }
    assert!(Reader::<HostMsg>::new(&[]).next().is_none());
}

#[test]
fn a_bad_payload_of_a_known_request_is_refused_under_its_id() {
    let set_name = Request::SetName(odyssey_protocol::DeviceName::from_str_lossy("o")).key();
    // SetName with a one-byte name that is not UTF-8, then ReadProp followed by a stray byte.
    let mut transfer = rpc_request(set_name, 5, &[0x05, 0x01, 0xff]);
    transfer.extend(rpc_request(
        Request::ReadProp(PropId::Name).key(),
        6,
        &[0x01, 0x02, 0x00],
    ));
    transfer.extend(rpc_request(Request::CancelPairing.key(), 7, &[0x0b]));
    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    let [
        Item::Undecodable(5),
        Item::Undecodable(6),
        Item::Message(HostMsg::Request { id: 7, .. }),
    ] = items.as_slice()
    else {
        panic!("{items:?}");
    };
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn an_unreadable_message_skips_only_itself() {
    // BatteryReport (tag 5) whose bool is 2, then an ImpactReport.
    let transfer = [0x03, 0x05, 0x02, 0x02, 0x03, 0x04, 0xac, 0x02];
    let items: Vec<_> = Reader::<UnitMsg>::new(&transfer).collect();
    assert!(matches!(items[0], Item::Malformed(Malformed::Message)));
    assert!(matches!(
        items[1],
        Item::Message(UnitMsg::ImpactReport(ImpactReport { timestamp: 300 }))
    ));
    assert_eq!(items.len(), 2);

    // An ImpactReport followed by a stray byte inside its declared length.
    let items: Vec<_> = Reader::<UnitMsg>::new(&[0x04, 0x04, 0xac, 0x02, 0x00]).collect();
    assert!(matches!(
        items.as_slice(),
        [Item::Malformed(Malformed::Message)]
    ));

    // 257 bytes, one more than MAX_MESSAGE, as the varint 1 + 2 * 128.
    let mut long = vec![0x81, 0x02];
    long.extend_from_slice(&[0; MAX_MESSAGE + 1]);
    long.extend_from_slice(&[0x03, 0x04, 0xac, 0x02]);
    let items: Vec<_> = Reader::<UnitMsg>::new(&long).collect();
    assert!(matches!(items[0], Item::Malformed(Malformed::TooLong)));
    assert!(matches!(
        items[1],
        Item::Message(UnitMsg::ImpactReport(ImpactReport { timestamp: 300 }))
    ));
}

fn rpc_request(key: postcard_rpc::Key, id: u16, payload: &[u8]) -> Vec<u8> {
    let mut buffer = [0; 256];
    let (header, rest) = VarHeader {
        key: VarKey::Key8(key),
        seq_no: VarSeq::Seq2(id),
    }
    .write_to_slice(&mut buffer[1..])
    .expect("header fits");
    let length = 1 + header.len() + payload.len();
    rest[..payload.len()].copy_from_slice(payload);
    let mut transfer = postcard::to_stdvec(&(length as u16)).expect("length");
    transfer.extend_from_slice(&buffer[..length]);
    transfer
}

#[test]
fn a_key_other_than_the_one_of_the_decoded_command_is_refused() {
    let unknown = postcard_rpc::Key::for_path::<()>("odyssey/Request/FromANewerHost");
    // Request tag 11 is CancelPairing, sent under an unknown key and under the key of Reboot.
    let mut transfer = rpc_request(unknown, 40, &[0x0b]);
    transfer.extend(rpc_request(Request::Reboot.key(), 41, &[0x0b]));
    transfer.extend(rpc_request(Request::CancelPairing.key(), 42, &[0x0b]));
    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    assert!(matches!(items[0], Item::Undecodable(40)));
    assert!(matches!(items[1], Item::Undecodable(41)));
    assert!(matches!(
        items[2],
        Item::Message(HostMsg::Request {
            id: 42,
            body: Request::CancelPairing
        })
    ));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_reply_with_an_unknown_key_is_malformed_and_the_next_reply_reads() {
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    for id in [41, 42] {
        writer
            .push(&UnitMsg::Response {
                id,
                result: Ok(odyssey_protocol::v1::Response::Ok),
            })
            .expect("fits");
    }
    let mut transfer = writer.finish().to_vec();
    // Byte 3 starts the first reply's key, after the length, the message tag and the header byte.
    transfer[3] ^= 0xff;
    let items: Vec<_> = Reader::<UnitMsg>::new(&transfer).collect();
    assert!(matches!(
        items.as_slice(),
        [
            Item::Malformed(Malformed::Message),
            Item::Message(UnitMsg::Response {
                id: 42,
                result: Ok(odyssey_protocol::v1::Response::Ok)
            }),
        ]
    ));
}

#[test]
fn the_update_path_keys_are_pinned() {
    use odyssey_protocol::v1::{DongleRequest, DongleResponse};

    let mut status = [0; odyssey_protocol::ota::STATUS_LEN];
    status[0] = odyssey_protocol::OTA_PROTOCOL_REVISION;
    let query = || {
        Request::Ota(List(
            heapless::Vec::from_slice(&odyssey_protocol::ota::QUERY_FRAME).expect("fits"),
        ))
    };
    let host_hello = odyssey_protocol::v1::HostHello {
        protocol: ProtocolRange {
            min: [0, 6, 0],
            max: [0, 6, 0],
        },
    };
    let keys = [
        Request::Hello(host_hello).key(),
        odyssey_protocol::v1::Response::Hello(hello()).key(),
        query().key(),
        odyssey_protocol::v1::Response::Ota(status).key(),
        odyssey_protocol::v1::rpc::ERROR_KEY,
    ]
    .map(|key| key.to_bytes());
    // A host updates a released unit through exactly these messages. A changed key strands
    // that unit, so the released schema must stay decodable beside any replacement.
    assert_eq!(
        keys,
        [
            [44, 96, 156, 36, 104, 120, 244, 203],
            [170, 233, 244, 214, 4, 17, 235, 89],
            [246, 224, 34, 77, 209, 170, 46, 245],
            [79, 40, 170, 153, 232, 255, 81, 255],
            [253, 165, 250, 175, 97, 100, 81, 212],
        ]
    );

    // The body starts with the variant tag. An inserted or reordered variant moves these tags
    // without changing any key. The last variant of each enum catches an insertion anywhere.
    let tag = |body: Vec<u8>| body[0];
    assert_eq!(
        [
            tag(postcard::to_stdvec(&Request::Hello(host_hello)).expect("encodes")),
            tag(postcard::to_stdvec(&query()).expect("encodes")),
            tag(postcard::to_stdvec(&Request::PowerOff).expect("encodes")),
            tag(
                postcard::to_stdvec(&odyssey_protocol::v1::Response::Hello(hello()))
                    .expect("encodes")
            ),
            tag(
                postcard::to_stdvec(&odyssey_protocol::v1::Response::Ota(status)).expect("encodes")
            ),
        ],
        [0, 21, 22, 1, 7]
    );
    assert_eq!(postcard::to_stdvec(&query()).expect("encodes"), [21, 1, 0]);
    let reply = postcard::to_stdvec(&odyssey_protocol::v1::Response::Ota(status)).expect("encodes");
    assert_eq!(&reply[1..], &status);
    assert_eq!(
        [
            tag(postcard::to_stdvec(&DongleRequest::Hello(host_hello)).expect("encodes")),
            tag(postcard::to_stdvec(&DongleRequest::ListDevices).expect("encodes")),
            tag(postcard::to_stdvec(&DongleRequest::SubscribeDevices).expect("encodes")),
            tag(postcard::to_stdvec(&DongleRequest::UnsubscribeDevices).expect("encodes")),
            tag(postcard::to_stdvec(&DongleResponse::Ok).expect("encodes")),
            tag(postcard::to_stdvec(&DongleResponse::Hello(hello())).expect("encodes")),
            tag(postcard::to_stdvec(&DongleResponse::Devices(List::default())).expect("encodes")),
            tag(
                postcard::to_stdvec(&DongleToHost::DevicesChanged(List::default()))
                    .expect("encodes")
            ),
        ],
        [0, 1, 2, 3, 0, 1, 2, 1]
    );
}

/// The byte listings of `docs/development/protocol.md#worked-examples`.
#[test]
fn documented_examples_match_the_encoder() {
    fn transfer<M: odyssey_protocol::v1::frame::Message + serde::Serialize>(
        message: &M,
    ) -> Vec<u8> {
        let mut buffer = [0; 64];
        let mut writer = Writer::new(&mut buffer, 64);
        writer.push(message).expect("fits");
        writer.finish().to_vec()
    }
    #[rustfmt::skip]
    assert_eq!(
        transfer(&read_prop_request()),
        [0x0e, 0x00, 0xd0, 0x82, 0xc6, 0xcd, 0x56, 0xe2, 0xf5, 0xef, 0x76, 0x2c, 0x01, 0x01, 0x02]
    );
    let name =
        odyssey_protocol::v1::Prop::Name(odyssey_protocol::DeviceName::from_str_lossy("ody"));
    #[rustfmt::skip]
    assert_eq!(
        transfer(&UnitMsg::Response { id: 300, result: Ok(odyssey_protocol::v1::Response::Prop(name)) }),
        [
            0x13, 0x07, 0xd0, 0x20, 0x14, 0x71, 0xd0, 0xc6, 0xd2, 0x4b, 0x77, 0x2c, 0x01,
            0x00, 0x02, 0x02, 0x03, b'o', b'd', b'y',
        ]
    );
    #[rustfmt::skip]
    assert_eq!(
        transfer(&UnitMsg::Response { id: 300, result: Err(odyssey_protocol::v1::Error::Unsupported) }),
        [0x0e, 0x07, 0xd0, 0xfd, 0xa5, 0xfa, 0xaf, 0x61, 0x64, 0x51, 0xd4, 0x2c, 0x01, 0x01, 0x00]
    );
    let report = transfer(&UnitMsg::ImpactReport(ImpactReport { timestamp: 300 }));
    assert_eq!(report, [0x03, 0x04, 0xac, 0x02]);
    let relay = DongleToHost::Relay {
        unit: [1, 2, 3, 4, 5, 6],
        channel: Channel::Data,
        bytes: List(heapless::Vec::from_slice(&report).expect("fits")),
    };
    assert_eq!(
        transfer(&relay),
        [
            0x0e, 0x05, 6, 1, 2, 3, 4, 5, 6, 0x01, 0x04, 0x03, 0x04, 0xac, 0x02
        ]
    );
}

#[test]
fn the_widest_ota_request_fits_a_relayed_transfer() {
    let request = HostMsg::Request {
        id: u16::MAX,
        body: {
            let mut frame = [0; odyssey_protocol::v1::MAX_OTA_FRAME];
            let len = odyssey_protocol::ota::Request::Data {
                offset: u32::MAX,
                data: &[0xab; MAX_OTA_DATA],
            }
            .encode(&mut frame)
            .expect("fits");
            Request::Ota(List(
                heapless::Vec::from_slice(&frame[..len]).expect("fits"),
            ))
        },
    };
    let mut buffer = [0; 512];
    let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER);
    writer.push(&request).expect("fits one relayed transfer");
    assert!(writer.len() <= MAX_RELAYED_TRANSFER);
    assert!(writer.len() <= BLE_SDU);
}

#[test]
fn the_largest_relay_fills_the_dongle_transmit_buffer_exactly() {
    let relay = DongleToHost::Relay {
        unit: [9; 6],
        channel: Channel::Data,
        bytes: List(heapless::Vec::from_slice(&[0x5a; MAX_RELAYED_TRANSFER]).expect("fits")),
    };
    let mut buffer = [0; 512];
    let mut writer = Writer::new(&mut buffer, DONGLE_TX);
    writer
        .push(&relay)
        .expect("fits the dongle transmit buffer");
    assert_eq!(writer.len(), DONGLE_TX);

    let toward_dongle = HostToDongle::Relay {
        unit: [9; 6],
        channel: Channel::Control,
        bytes: List(heapless::Vec::new()),
    };
    // Tag 1, six address bytes, channel 0, empty byte list.
    assert_eq!(
        postcard::to_stdvec(&toward_dongle).expect("encodes"),
        [0x01, 6, 9, 9, 9, 9, 9, 9, 0x00, 0x00]
    );
}

#[test]
fn a_message_that_does_not_fit_leaves_the_transfer_untouched() {
    let mut buffer = [0; 24];
    let mut writer = Writer::new(&mut buffer, 24);
    writer.push(&read_prop_request()).expect("fits");
    let first_length = writer.len();
    assert_eq!(
        writer.push(&read_prop_request()),
        Err(WriteError::DoesNotFit)
    );
    assert_eq!(writer.len(), first_length);
    let wide = UnitMsg::MarkersReport(MarkersReport {
        points: [nalgebra::Point2::new(1, 1); 16],
    });
    assert_eq!(writer.push(&wide), Err(WriteError::DoesNotFit));
    assert_eq!(writer.len(), first_length);
}

/// A timestamp above 2^28 takes the longest varint, which makes a report 31 payload bytes.
fn accel(n: u32) -> UnitMsg {
    UnitMsg::AccelReport(AccelReport {
        timestamp: u32::MAX - n,
        accel: nalgebra::Vector3::new(1.0, 2.0, 3.0),
        gyro: nalgebra::Vector3::new(4.0, 5.0, 6.0),
        duration_us: 10_000,
    })
}

/// Sixteen occupied slots with three-byte coordinates: 97 bytes, 98 with the length.
fn markers() -> UnitMsg {
    UnitMsg::MarkersReport(MarkersReport {
        points: [nalgebra::Point2::new(u16::MAX, u16::MAX); 16],
    })
}

/// The unit firmware's packing limit.
const LIMIT: usize = MAX_RELAYED_TRANSFER;

fn pack<const N: usize>(messages: [UnitMsg; N]) -> (Vec<u8>, Option<UnitMsg>, usize) {
    let mut queue: std::collections::VecDeque<_> = messages.into();
    let first = queue.pop_front().expect("a first message");
    let mut buffer = [0xa5; 1024];
    let (used, unsent) =
        pack_queued(first, || queue.pop_front(), &mut buffer, LIMIT).expect("packs");
    (buffer[..used].to_vec(), unsent, queue.len())
}

/// Each decoded message as the timestamps of its IMU reports, counted down from `u32::MAX`, or
/// the empty list for any other message.
#[cfg(any(feature = "std", not(feature = "device")))]
fn decode(transfer: &[u8]) -> Vec<Vec<u32>> {
    Reader::<UnitMsg>::new(transfer)
        .map(|item| {
            let Item::Message(message) = item else {
                panic!("{item:?}");
            };
            let reports: &[AccelReport] = match &message {
                UnitMsg::AccelReport(report) => std::slice::from_ref(report),
                UnitMsg::AccelBatch(batch) => &batch.reports,
                _ => &[],
            };
            reports.iter().map(|r| u32::MAX - r.timestamp).collect()
        })
        .collect()
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn eight_queued_imu_reports_fit_seven_and_the_eighth_waits() {
    let (transfer, unsent, left) = pack(std::array::from_fn::<_, 9, _>(|n| accel(n as u32)));
    // Tag, list length and seven 31-byte reports, behind a two-byte prefix.
    assert_eq!(transfer.len(), 2 + 2 + 7 * 31);
    assert_eq!(decode(&transfer), [[0, 1, 2, 3, 4, 5, 6]]);
    let unsent = unsent.expect("the eighth report starts the next transfer");
    assert_eq!(left, 1);
    let UnitMsg::AccelReport(report) = unsent else {
        panic!("a single report");
    };
    assert_eq!(u32::MAX - report.timestamp, 7);
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_batch_that_would_pass_the_limit_keeps_its_bytes_and_holds_the_report() {
    let (transfer, unsent, left) = pack([
        markers(),
        accel(0),
        accel(1),
        accel(2),
        accel(3),
        accel(4),
        accel(5),
    ]);
    assert_eq!(transfer.len(), 98 + 1 + 2 + 4 * 31);
    assert_eq!(decode(&transfer), [vec![], vec![0, 1, 2, 3]]);
    assert!(unsent.is_some(), "the fifth report did not fit");
    assert_eq!(left, 1, "nothing behind the held report is taken");
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn imu_reports_do_not_cross_other_messages() {
    let battery = UnitMsg::BatteryReport(BatteryReport {
        percent: 1,
        charging: false,
    });
    let (transfer, unsent, _) = pack([accel(0), markers(), accel(1), battery, accel(2)]);
    assert_eq!(
        decode(&transfer),
        [vec![0], vec![], vec![1], vec![], vec![2]]
    );
    assert!(unsent.is_none());
}

#[test]
fn a_first_message_at_the_limit_takes_nothing_from_the_queue() {
    let mut buffer = [0; 64];
    let message = accel(0);
    let length = postcard::to_stdvec(&message).expect("encodes").len() + 1;
    let packed = pack_queued(
        message.clone(),
        || panic!("the queue must stay untouched"),
        &mut buffer,
        length,
    )
    .expect("packs");
    assert!(matches!(packed, (used, None) if used == length));
    assert_eq!(
        pack_queued(message, || None, &mut buffer, length - 1).map(|(used, _)| used),
        Err(WriteError::DoesNotFit)
    );
}

#[test]
fn only_imu_messages_join() {
    assert!(accel(0).join(&markers()).is_none());
    assert!(accel(0).join(&accel(1)).is_some());
}
