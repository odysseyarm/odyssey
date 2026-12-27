//! Byte-exact pins of the `v1` wire format at the current `DEVICE_PROTOCOL`.
//!
//! Postcard encodes enum indices and integers as varints (seven bits per byte, low group first,
//! high bit set on all but the last). Structs and tuples have no framing. Strings and
//! `serde_bytes` arrays carry a varint length.
#![cfg(feature = "serde")]

use fixed::types::{I5F11, I12F4};
use odyssey_protocol::marker_control::Mode;
use odyssey_protocol::v1::frame::{
    Batch as _, Item, Malformed, Reader, WriteError, Writer, pack_queued,
};
use odyssey_protocol::v1::rpc::{
    DONGLE_HELLO_KEY, DONGLE_UPDATE_ENDPOINT_KEYS, ERROR_KEY, HELLO_KEY, OTA_KEY, control_headers,
    dongle_endpoints, endpoint_key, is_update_transfer, marker_host_hello, single_reply,
    tracker_endpoints, tracker_requests,
};
use odyssey_protocol::v1::{
    BLE_SDU, BondRecord, Capabilities, Channel, DONGLE_TX, DeviceKind, DongleRequest, DongleToHost,
    HELLO_EXTENSIONS_LEN, Hello, HostHello, HostMsg, HostToDongle, MAX_HELLO_TRANSFER,
    MAX_OTA_DATA, MAX_RELAYED_TRANSFER, MarkerOtaExchange, PairingStart, PropId, Request, Response,
    UnitMsg, UpdateBondName,
};
use odyssey_protocol::{
    BatteryReport, DeviceName, FirmwareVersion, ImpactReport, ImuBatch, ImuSample, List,
    MarkersReport, accessory,
};
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};

fn hello() -> Hello {
    let mut hello = Hello::new(
        DeviceKind::Tracker,
        0x5210,
        [1, 2, 3, 4, 5, 6],
        "1.2.3".parse().expect("fits"),
        Capabilities(0x3ff),
        512,
    );
    hello.data_schema_hash = [0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4];
    hello.extensions = List::default();
    hello
}

#[test]
fn widest_hello_fits_max_hello_transfer() {
    let widest = || FirmwareVersion::Nightly {
        core: [u32::MAX; 3],
        date: u32::MAX,
        time: u32::MAX,
        commit: [u8::MAX; 6],
    };
    let hello = Hello {
        kind: DeviceKind::Unknown(u16::MAX),
        product_id: u16::MAX,
        serial: [u8::MAX; 6],
        firmware_version: widest(),
        protocol: [u16::MAX; 3],
        data_schema_hash: [u8::MAX; 8],
        capabilities: Capabilities(u32::MAX),
        ota_revision: u8::MAX,
        bootloader_version: widest(),
        netcore_version: widest(),
        max_message: u16::MAX,
        extensions: List(
            heapless::Vec::from_slice(&[u8::MAX; HELLO_EXTENSIONS_LEN]).expect("fits"),
        ),
    };
    let mut buf = [0; MAX_HELLO_TRANSFER];
    let mut writer = Writer::new(&mut buf, MAX_HELLO_TRANSFER);
    writer
        .push(&UnitMsg::Response {
            id: u16::MAX,
            key: HELLO_KEY,
            result: Ok(Response::Hello(hello)),
        })
        .expect("the widest Hello fits MAX_HELLO_TRANSFER");
    assert_eq!(writer.finish().len(), MAX_HELLO_TRANSFER);
}

#[test]
fn hello_encoding_is_pinned() {
    #[rustfmt::skip]
    let expected = [
        0x00,                         // kind: Tracker = 0
        0x90, 0xa4, 0x01,             // product_id 0x5210 = 21008 = 0x10 + 0x24 * 128 + 1 * 16384
        0x06, 1, 2, 3, 4, 5, 6,       // serial: serde_bytes, length 6
        1, 1, 2, 3,                   // firmware_version: Stable { core: [1, 2, 3] }
        0, 10, 0,                     // protocol version
        0x08, 0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4, // data_schema_hash: serde_bytes, length 8
        0xff, 0x07,                   // capabilities 0x3ff = 127 + 7 * 128
        1, 0, 0,                      // OTA revision, unknown bootloader and net-core versions
        0x80, 0x04,                   // max_message 512 = 0 + 4 * 128
        0,                            // extensions: empty
    ];
    let bytes = postcard::to_stdvec(&hello()).expect("hello encodes");
    assert_eq!(bytes, expected);
    assert_eq!(
        postcard::from_bytes::<Hello>(&bytes).expect("hello decodes"),
        hello()
    );
}

#[test]
fn hello_extensions_skip_unknown_tags_and_stop_at_an_overrun() {
    let mut hello = hello();
    hello.extensions =
        List(heapless::Vec::from_slice(&[9, 2, 0xaa, 0xbb, 4, 0, 7, 5, 1]).expect("fits"));
    let records: Vec<_> = hello.extension_records().collect();
    assert_eq!(records, [(9, &[0xaa, 0xbb][..]), (4, &[][..])]);
}

#[test]
fn the_numeric_firmware_version_is_the_core_of_the_identity() {
    let mut hello = hello();
    for (identity, core) in [
        ("1.2.3", [1, 2, 3]),
        ("0.1.26-nightly.20261210.t103752.gf6829a8826cc", [0, 1, 26]),
        ("0.1.26-dev+g1210b30776cb.dirty", [0, 1, 26]),
    ] {
        hello.firmware_version = identity.parse().expect("valid stamp");
        assert_eq!(hello.firmware_core(), core, "{identity:?}");
    }
    hello.firmware_version = FirmwareVersion::Unknown;
    assert_eq!(hello.firmware_core(), [0; 3]);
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
    let (header, body) = VarHeader::take_from_slice(message).expect("RPC header");
    let VarKey::Key4(key) = header.key else {
        panic!("expected a four-byte key")
    };
    assert_eq!(key.to_bytes(), Request::ReadProp(PropId::Name).key());
    assert_eq!(header.seq_no, VarSeq::Seq2(300));
    assert_eq!(body, [0x02], "PropId::Name");
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn response_echoes_the_request_key_and_id() {
    let prop = Response::Prop(odyssey_protocol::v1::Prop::Name(
        DeviceName::from_str_lossy("ody"),
    ));
    let key = Request::ReadProp(PropId::Name).key();
    let response = UnitMsg::Response {
        id: 300,
        key,
        result: Ok(prop),
    };
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(&response).expect("fits");
    let transfer = writer.finish();
    let (_, message) = postcard::take_from_bytes::<u16>(transfer).expect("length");
    let (header, _) = VarHeader::take_from_slice(message).expect("RPC header");
    let VarKey::Key4(reply_key) = header.key else {
        panic!("expected a four-byte key")
    };
    assert_eq!(reply_key.to_bytes(), key);
    assert_eq!(header.seq_no, VarSeq::Seq2(300));
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Control, transfer).collect();
    let [
        Item::Message(UnitMsg::Response {
            id: 300,
            result: Ok(Response::Prop(odyssey_protocol::v1::Prop::Name(name))),
            ..
        }),
    ] = items.as_slice()
    else {
        panic!("{items:?}");
    };
    assert_eq!(*name, DeviceName::from_str_lossy("ody"));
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
        0x03, 0x7f, 0xaa, 0xbb, // tag 127 is past the 7 report tags
        0x04, 0xc8, 0x01, 0x01, 0x02, // tag 200 as a two-byte varint, with a payload
        0x03, 0x04, 0xac, 0x02, // ImpactReport { timestamp: 300 }
    ];
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Data, &transfer).collect();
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
fn a_request_without_a_header_is_malformed() {
    let items: Vec<_> = Reader::<HostMsg>::new(Channel::Control, &[0x02, 0x09, 0x00]).collect();
    assert!(
        matches!(items.as_slice(), [Item::Malformed(Malformed::Message)]),
        "{items:?}"
    );
}

#[test]
fn broken_lengths_stop_the_reader() {
    for transfer in [
        &[0x00][..],             // zero length
        &[0x05, 0x00, 0x01][..], // longer than the rest
        &[0x80][..],             // varint that never ends
        &[0x12, 0x07][..],       // 18 bytes announced, 1 present
    ] {
        let items: Vec<_> = Reader::<HostMsg>::new(Channel::Control, transfer).collect();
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
    assert!(
        Reader::<HostMsg>::new(Channel::Control, &[])
            .next()
            .is_none()
    );
}

#[test]
fn a_bad_payload_of_a_known_request_is_refused_under_its_id() {
    let set_name = Request::SetName(DeviceName::from_str_lossy("o")).key();
    let mut transfer = rpc_request(set_name, 5, &[0x01, 0xff]);
    transfer.extend(rpc_request(
        Request::ReadProp(PropId::Name).key(),
        6,
        &[0x02, 0x00],
    ));
    transfer.extend(rpc_request(Request::CancelPairing.key(), 7, &[]));
    let items: Vec<_> = Reader::<HostMsg>::new(Channel::Control, &transfer).collect();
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
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Data, &transfer).collect();
    assert!(matches!(items[0], Item::Malformed(Malformed::Message)));
    assert!(matches!(
        items[1],
        Item::Message(UnitMsg::ImpactReport(ImpactReport { timestamp: 300 }))
    ));
    assert_eq!(items.len(), 2);

    // An ImpactReport followed by a stray byte inside its declared length.
    let stray = [0x04, 0x04, 0xac, 0x02, 0x00];
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Data, &stray).collect();
    assert!(matches!(
        items.as_slice(),
        [Item::Malformed(Malformed::Message)]
    ));

    // One byte more than MAX_MESSAGE.
    let max = odyssey_protocol::v1::MAX_MESSAGE;
    let mut long = postcard::to_stdvec(&((max + 1) as u16)).expect("length");
    long.extend_from_slice(&vec![0; max + 1]);
    long.extend_from_slice(&[0x03, 0x04, 0xac, 0x02]);
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Data, &long).collect();
    assert!(matches!(items[0], Item::Malformed(Malformed::TooLong)));
    assert!(matches!(
        items[1],
        Item::Message(UnitMsg::ImpactReport(ImpactReport { timestamp: 300 }))
    ));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn full_spot_report_fits_one_relayed_transfer() {
    use odyssey_protocol::{SpotFeature, SpotsReport};

    let spot = SpotFeature {
        x: u16::MAX,
        y: u16::MAX,
        area: u32::MAX,
        avg: u8::MAX,
        is_circle: true,
    };
    let report = SpotsReport {
        exposure: 127,
        gain: 8,
        spots: List(heapless::Vec::from_slice(&[spot; 16]).expect("16 slots")),
    };
    let mut buffer = [0; MAX_RELAYED_TRANSFER];
    let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER.min(BLE_SDU));
    writer
        .push(&UnitMsg::SpotsReport(report.clone()))
        .expect("fits");
    let bytes = writer.finish();
    assert!(matches!(
        Reader::<UnitMsg>::new(Channel::Data, bytes).next(),
        Some(Item::Message(UnitMsg::SpotsReport(decoded))) if decoded == report
    ));
}

fn rpc_request(key: [u8; 4], id: u16, payload: &[u8]) -> Vec<u8> {
    let mut transfer = postcard::to_stdvec(&((7 + payload.len()) as u16)).expect("length");
    // Width byte: a 4-byte key and a 2-byte sequence number.
    transfer.push(0x90);
    transfer.extend(key);
    transfer.extend(id.to_le_bytes());
    transfer.extend_from_slice(payload);
    transfer
}

#[test]
fn keys_select_commands_with_identical_request_bodies() {
    let mut transfer = rpc_request([0; 4], 40, &[]);
    transfer.extend(rpc_request(Request::Reboot.key(), 41, &[]));
    transfer.extend(rpc_request(Request::CancelPairing.key(), 42, &[]));
    let items: Vec<_> = Reader::<HostMsg>::new(Channel::Control, &transfer).collect();
    assert!(matches!(
        items.as_slice(),
        [
            Item::Undecodable(40),
            Item::Message(HostMsg::Request {
                id: 41,
                body: Request::Reboot
            }),
            Item::Message(HostMsg::Request {
                id: 42,
                body: Request::CancelPairing
            }),
        ]
    ));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn an_unknown_reply_key_keeps_its_id_and_the_next_reply_reads() {
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    for id in [41, 42] {
        writer
            .push(&UnitMsg::Response {
                id,
                key: Request::CancelPairing.key(),
                result: Ok(Response::Ok),
            })
            .expect("fits");
    }
    let mut transfer = writer.finish().to_vec();
    // Byte 2 starts the first reply's key, after the length and the header's width byte.
    transfer[2] ^= 0xff;
    let items: Vec<_> = Reader::<UnitMsg>::new(Channel::Control, &transfer).collect();
    assert!(matches!(
        items.as_slice(),
        [
            Item::Undecodable(41),
            Item::Message(UnitMsg::Response {
                id: 42,
                result: Ok(Response::Ok),
                ..
            }),
        ]
    ));
}

#[test]
fn the_update_path_keys_are_pinned() {
    assert_eq!(
        [
            Request::Hello(HostHello::CURRENT).key(),
            DongleRequest::Hello(HostHello::CURRENT).key(),
            Request::Ota(List::default()).key(),
            ERROR_KEY,
        ],
        [
            [0x26, 0x1a, 0x88, 0xa5],
            [0x38, 0xd0, 0x01, 0x96],
            [0x46, 0xf1, 0x31, 0x58],
            [0x58, 0x55, 0x05, 0x85],
        ]
    );
    let ota = HostMsg::Request {
        id: 1,
        body: Request::Ota(List(
            heapless::Vec::from_slice(&odyssey_protocol::ota::QUERY_FRAME).expect("fits"),
        )),
    };
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(&ota).expect("fits");
    let ota_len = writer.len();
    writer
        .push(&HostToDongle::Request {
            id: 1,
            body: DongleRequest::Hello(HostHello::CURRENT),
        })
        .expect("fits");
    let (ota_transfer, dongle_transfer) = writer.finish().split_at(ota_len);
    assert_eq!(&ota_transfer[2..6], &OTA_KEY);
    assert_eq!(&ota_transfer[8..], &[1, 0]);
    assert_eq!(&dongle_transfer[2..6], &DONGLE_HELLO_KEY);
}

#[test]
fn marker_bootstrap_requires_exactly_one_hello_at_sequence_one() {
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    let request = HostMsg::Request {
        id: 1,
        body: Request::Hello(HostHello::CURRENT),
    };
    writer.push(&request).expect("fits");
    let hello = writer.finish();
    assert_eq!(marker_host_hello(hello), Some(HostHello::CURRENT));
    assert!(marker_host_hello(&hello[..hello.len() - 1]).is_none());
    assert!(marker_host_hello(&[hello, hello].concat()).is_none());
    for other in [
        rpc_request(HELLO_KEY, 2, &[0, 10, 0]),
        rpc_request(Request::Reboot.key(), 1, &[]),
    ] {
        assert!(marker_host_hello(&other).is_none());
    }
}

/// The byte listings of `docs/development/protocol.md#worked-examples`.
#[test]
fn documented_examples_match_the_encoder() {
    fn transfer<M: odyssey_protocol::v1::frame::Message>(message: &M) -> Vec<u8> {
        let mut buffer = [0; 64];
        let mut writer = Writer::new(&mut buffer, 64);
        writer.push(message).expect("fits");
        writer.finish().to_vec()
    }
    #[rustfmt::skip]
    assert_eq!(
        transfer(&read_prop_request()),
        [0x08, 0x90, 0xfc, 0x96, 0x67, 0x90, 0x2c, 0x01, 0x02]
    );
    let name = odyssey_protocol::v1::Prop::Name(DeviceName::from_str_lossy("ody"));
    #[rustfmt::skip]
    assert_eq!(
        transfer(&UnitMsg::Response {
            id: 300,
            key: Request::ReadProp(PropId::Name).key(),
            result: Ok(Response::Prop(name)),
        }),
        [
            0x0c, 0x90, 0xfc, 0x96, 0x67, 0x90, 0x2c, 0x01,
            0x02, 0x03, b'o', b'd', b'y',
        ]
    );
    #[rustfmt::skip]
    assert_eq!(
        transfer(&UnitMsg::Response {
            id: 300,
            key: Request::ReadProp(PropId::Name).key(),
            result: Err(odyssey_protocol::v1::Error::Unsupported),
        }),
        [0x08, 0x90, 0x58, 0x55, 0x05, 0x85, 0x2c, 0x01, 0x00]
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
            0x0d, 6, 1, 2, 3, 4, 5, 6, 0x01, 0x04, 0x03, 0x04, 0xac, 0x02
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
        channel: Channel::Control,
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
    let mut buffer = [0; 32];
    let mut writer = Writer::new(&mut buffer, 32);
    writer.push(&toward_dongle).expect("fits");
    let transfer = writer.finish();
    // Length 15, then the width byte for a 4-byte key and a 1-byte sequence number.
    assert_eq!(transfer[..2], [0x0f, 0x80]);
    // Sequence 0, six address bytes, channel 0, empty byte list.
    assert_eq!(transfer[6..], [0x00, 6, 9, 9, 9, 9, 9, 9, 0x00, 0x00]);
}

#[test]
fn a_message_that_does_not_fit_leaves_the_transfer_untouched() {
    let mut buffer = [0; 16];
    let mut writer = Writer::new(&mut buffer, 16);
    writer.push(&read_prop_request()).expect("fits");
    let first_length = writer.len();
    assert_eq!(
        writer.push(&read_prop_request()),
        Err(WriteError::DoesNotFit)
    );
    assert_eq!(writer.len(), first_length);
    let wide = UnitMsg::MarkersReport(MarkersReport {
        timestamp: u32::MAX,
        points: [nalgebra::Point2::new(1, 1); 16],
    });
    assert_eq!(writer.push(&wide), Err(WriteError::DoesNotFit));
    assert_eq!(writer.len(), first_length);
}

/// Batch `n` of a stream, four samples of 1 ms each. Every sample has the longest encoding, 18
/// bytes, and so has the timestamp, 5 bytes.
fn imu(n: u32) -> UnitMsg {
    let sample = ImuSample {
        accel_g: [I5F11::MIN; 3],
        gyro_dps: [I12F4::MIN; 3],
    };
    UnitMsg::ImuBatch(ImuBatch {
        timestamp: IMU_START + (n + 1) * 4_000,
        duration_us: 4_000,
        samples: List(heapless::Vec::from_slice(&[sample; 4]).expect("fits")),
    })
}

const IMU_START: u32 = 1 << 31;

/// Sixteen occupied slots with three-byte coordinates: 97 bytes, 98 with the length.
fn markers() -> UnitMsg {
    UnitMsg::MarkersReport(MarkersReport {
        timestamp: u32::MAX,
        points: [nalgebra::Point2::new(u16::MAX, u16::MAX); 16],
    })
}

/// The unit firmware's packing limit.
#[cfg(any(feature = "std", not(feature = "device")))]
const LIMIT: usize = MAX_RELAYED_TRANSFER;

#[cfg(any(feature = "std", not(feature = "device")))]
fn pack<const N: usize>(messages: [UnitMsg; N]) -> (Vec<u8>, Option<UnitMsg>, usize) {
    let mut queue: std::collections::VecDeque<_> = messages.into();
    let first = queue.pop_front().expect("a first message");
    let mut buffer = [0xa5; 1024];
    let (used, unsent) =
        pack_queued(first, || queue.pop_front(), &mut buffer, LIMIT).expect("packs");
    (buffer[..used].to_vec(), unsent, queue.len())
}

/// Each message of a transfer as the milliseconds from the start of the stream at which its IMU
/// samples end, or the empty list for any other message.
#[cfg(any(feature = "std", not(feature = "device")))]
fn decode(transfer: &[u8]) -> Vec<Vec<u32>> {
    Reader::<UnitMsg>::new(Channel::Data, transfer)
        .map(|item| match item {
            Item::Message(UnitMsg::ImuBatch(batch)) => batch
                .reports()
                .map(|report| (report.timestamp - IMU_START) / 1_000)
                .collect(),
            Item::Message(_) => Vec::new(),
            item => panic!("{item:?}"),
        })
        .collect()
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn queued_imu_batches_merge_until_one_is_full_and_the_next_waits() {
    let (transfer, unsent, left) = pack(std::array::from_fn::<_, 5, _>(|n| imu(n as u32)));
    // Tag, timestamp, duration, sample count and twelve samples, behind a two-byte prefix.
    assert_eq!(transfer.len(), 2 + 1 + 5 + 2 + 1 + 12 * 18);
    assert_eq!(decode(&transfer), [(1..=12).collect::<Vec<_>>()]);
    let Some(UnitMsg::ImuBatch(unsent)) = unsent else {
        panic!("the fourth batch starts the next transfer: {unsent:?}");
    };
    assert_eq!(unsent.start(), IMU_START + 12_000);
    assert_eq!(left, 1);
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_merge_that_outgrows_the_transfer_is_undone() {
    let mut queue = std::collections::VecDeque::from([imu(1), imu(2)]);
    let mut buffer = [0xa5; 1024];
    let two = 2 + 1 + 5 + 2 + 1 + 8 * 18;
    let (used, unsent) =
        pack_queued(imu(0), || queue.pop_front(), &mut buffer, two + 1).expect("packs");
    assert_eq!(used, two);
    assert_eq!(decode(&buffer[..used]), [(1..=8).collect::<Vec<_>>()]);
    assert!(matches!(unsent, Some(UnitMsg::ImuBatch(batch)) if batch.start() == IMU_START + 8_000));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_frame_shares_a_transfer_with_the_motion_around_it() {
    let (transfer, unsent, left) = pack([imu(0), markers(), imu(1), markers()]);
    // Four samples at the longest are 72 bytes, so the second frame does not fit.
    let (motion, frame) = (1 + 1 + 5 + 2 + 1 + 4 * 18, 103);
    assert_eq!(transfer.len(), motion + frame);
    assert_eq!(decode(&transfer), [(1..=4).collect(), Vec::new()]);
    assert!(matches!(unsent, Some(UnitMsg::ImuBatch(batch)) if batch.start() == IMU_START + 4_000));
    assert_eq!(left, 1);
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_transfer_keeps_the_order_of_the_queue() {
    let sparse = || {
        UnitMsg::from(MarkersReport {
            timestamp: 1,
            points: [nalgebra::Point2::origin(); 16],
        })
    };
    // Motion merges with what comes right after it, never across a frame.
    let (transfer, unsent, left) = pack([imu(0), sparse(), imu(1), imu(2), sparse()]);
    assert_eq!(
        decode(&transfer),
        [(1..=4).collect(), vec![], (5..=12).collect()]
    );
    assert!(matches!(unsent, Some(UnitMsg::SparseMarkersReport(_))));
    assert_eq!(left, 0);
    // A merge that no longer fits leaves the messages before it as they were.
    let (transfer, unsent, left) = pack([markers(), imu(0), imu(1), sparse()]);
    assert_eq!(decode(&transfer), [vec![], (1..=4).collect()]);
    assert!(matches!(unsent, Some(UnitMsg::ImuBatch(batch)) if batch.start() == IMU_START + 4_000));
    assert_eq!(left, 1);
}

#[test]
fn a_first_message_at_the_limit_takes_nothing_from_the_queue() {
    let mut buffer = [0; 128];
    let message = imu(0);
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
fn only_imu_batches_join() {
    assert!(imu(0).join(&markers()).is_none());
    assert!(imu(0).join(&imu(1)).is_some());
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn an_event_is_a_topic_and_an_unknown_topic_is_skipped() {
    let event = DongleToHost::DevicesChanged(List(
        heapless::Vec::from_slice(&[[1, 2, 3, 4, 5, 6]]).expect("fits"),
    ));
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(&event).expect("fits");
    let known = writer.finish().to_vec();
    // Width byte for a 4-byte key and a 1-byte sequence number, then the key and sequence 0.
    assert_eq!((known[1], known[6]), (0x80, 0));
    let mut transfer = known.clone();
    transfer[2] ^= 0xff;
    transfer.extend_from_slice(&known);
    let items: Vec<_> = Reader::<DongleToHost>::new(Channel::Control, &transfer).collect();
    let [
        Item::Unknown(0),
        Item::Message(DongleToHost::DevicesChanged(devices)),
    ] = items.as_slice()
    else {
        panic!("{items:?}");
    };
    assert_eq!(devices[..], [[1, 2, 3, 4, 5, 6]]);
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_channel_decodes_only_its_own_messages() {
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer
        .push(&UnitMsg::Response {
            id: 9,
            key: Request::Reboot.key(),
            result: Ok(Response::Ok),
        })
        .expect("fits");
    let reply = writer.finish().to_vec();
    assert!(matches!(
        Reader::<UnitMsg>::new(Channel::Control, &reply).next(),
        Some(Item::Message(UnitMsg::Response { id: 9, .. }))
    ));
    assert!(!matches!(
        Reader::<UnitMsg>::new(Channel::Data, &reply).next(),
        Some(Item::Message(_))
    ));
    let report = [0x03, 0x04, 0xac, 0x02];
    assert!(matches!(
        Reader::<UnitMsg>::new(Channel::Control, &report).next(),
        Some(Item::Malformed(Malformed::Message))
    ));
    assert!(matches!(
        Reader::<UnitMsg>::new(Channel::Data, &[0x02, 0x08, 0x00]).next(),
        Some(Item::Unknown(8))
    ));
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn a_relay_reads_only_on_the_channel_it_names() {
    for (channel, other) in [
        (Channel::Control, Channel::Data),
        (Channel::Data, Channel::Control),
    ] {
        let relay = DongleToHost::Relay {
            unit: [1, 2, 3, 4, 5, 6],
            channel,
            bytes: List(heapless::Vec::from_slice(&[7, 8]).expect("fits")),
        };
        let mut buffer = [0; 64];
        let mut writer = Writer::new(&mut buffer, 64);
        writer.push(&relay).expect("fits");
        let transfer = writer.finish();
        assert!(matches!(
            Reader::<DongleToHost>::new(channel, transfer).next(),
            Some(Item::Message(DongleToHost::Relay { unit: [1, 2, 3, 4, 5, 6], channel: read, bytes }))
                if read == channel && bytes[..] == [7, 8]
        ));
        assert!(!matches!(
            Reader::<DongleToHost>::new(other, transfer).next(),
            Some(Item::Message(_))
        ));
    }
    let toward_dongle = HostToDongle::Relay {
        unit: [1, 2, 3, 4, 5, 6],
        channel: Channel::Control,
        bytes: List(heapless::Vec::from_slice(&[7, 8]).expect("fits")),
    };
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(&toward_dongle).expect("fits");
    assert!(matches!(
        Reader::<HostToDongle>::new(Channel::Control, writer.finish()).next(),
        Some(Item::Message(HostToDongle::Relay { unit: [1, 2, 3, 4, 5, 6], channel: Channel::Control, bytes }))
            if bytes[..] == [7, 8]
    ));
}

#[test]
fn headers_read_without_their_payloads_and_one_endpoint_reads_alone() {
    type Hello = tracker_endpoints::HelloEp;

    // A payload no decoder accepts still shows its key and request ID.
    let mut transfer = rpc_request(OTA_KEY, 3, &[0xff; 4]);
    transfer.extend([0x01, 0x00]);
    transfer.extend(rpc_request(HELLO_KEY, 4, &[]));
    let headers: Vec<_> = control_headers(&transfer).collect();
    assert_eq!(headers, [Some((OTA_KEY, 3)), None, Some((HELLO_KEY, 4))]);

    let reply = |key, result| {
        let mut buffer = [0; MAX_HELLO_TRANSFER];
        let mut writer = Writer::new(&mut buffer, MAX_HELLO_TRANSFER);
        writer
            .push(&UnitMsg::Response { id: 1, key, result })
            .expect("fits");
        writer.finish().to_vec()
    };
    let accepted = reply(HELLO_KEY, Ok(Response::Hello(hello())));
    assert_eq!(single_reply::<Hello>(&accepted, 1), Some(Ok(hello())));
    assert_eq!(single_reply::<Hello>(&accepted, 2), None);
    assert_eq!(
        single_reply::<Hello>(&[accepted.clone(), accepted].concat(), 1),
        None
    );
    let refused = reply(HELLO_KEY, Err(odyssey_protocol::v1::Error::Unsupported));
    assert_eq!(
        single_reply::<Hello>(&refused, 1),
        Some(Err(odyssey_protocol::v1::Error::Unsupported))
    );
    let other_endpoint = reply(OTA_KEY, Ok(Response::Hello(hello())));
    assert_eq!(single_reply::<Hello>(&other_endpoint, 1), None);
}

/// Released dongles refuse everything else to a host of another protocol version, and released
/// hosts send nothing else.
#[test]
fn an_out_of_date_dongle_keeps_discovery_and_marker_board_updates() {
    use dongle_endpoints as ep;
    assert_eq!(
        DONGLE_UPDATE_ENDPOINT_KEYS,
        [
            endpoint_key::<ep::SupportedEndpointsEp>(),
            endpoint_key::<ep::HelloEp>(),
            endpoint_key::<ep::ListDevicesEp>(),
            endpoint_key::<ep::SubscribeDevicesEp>(),
            endpoint_key::<ep::UnsubscribeDevicesEp>(),
            endpoint_key::<ep::AccessoryEp>(),
            endpoint_key::<ep::MarkerOtaEp>(),
        ]
    );

    let accessory = |command| DongleRequest::Accessory(accessory::Request { id: 1, command });
    let connect = |profile, enroll| {
        accessory(accessory::Command::Connect {
            address: [7; 6],
            profile,
            enroll,
        })
    };
    let bond = BondRecord {
        addr: [7; 6],
        ltk: [0; 16],
        security_level: 2,
        bonded: true,
        irk: None,
    };
    let name = UpdateBondName {
        unit: [7; 6],
        name: DeviceName::default(),
    };
    let marker_ota = MarkerOtaExchange {
        address: [7; 6],
        frame: List::default(),
    };
    for (allowed, request) in [
        (true, DongleRequest::SupportedEndpoints),
        (true, DongleRequest::Hello(HostHello::CURRENT)),
        (true, DongleRequest::ListDevices),
        (true, DongleRequest::SubscribeDevices),
        (true, DongleRequest::UnsubscribeDevices),
        (true, DongleRequest::MarkerOta(marker_ota)),
        (true, accessory(accessory::Command::Capabilities())),
        (true, accessory(accessory::Command::Scan { enabled: true })),
        (true, connect(accessory::Profile::MarkerControlBoard, false)),
        (
            true,
            accessory(accessory::Command::Disconnect { address: [7; 6] }),
        ),
        (false, connect(accessory::Profile::MarkerControlBoard, true)),
        (false, connect(accessory::Profile::DryFireMag, false)),
        (false, connect(accessory::Profile::MantisX, false)),
        (
            false,
            accessory(accessory::Command::MarkerDemand {
                address: [7; 6],
                active: true,
            }),
        ),
        (
            false,
            accessory(accessory::Command::MarkerMode {
                address: [7; 6],
                mode: Mode::Auto,
            }),
        ),
        (false, DongleRequest::ListBonds),
        (false, DongleRequest::ClearBonds),
        (false, DongleRequest::AddBond(bond)),
        (false, DongleRequest::UpdateBondName(name)),
        (
            false,
            DongleRequest::StartPairing(PairingStart { timeout_ms: 1 }),
        ),
        (false, DongleRequest::CancelPairing),
        (false, DongleRequest::ListAccessoryBonds),
        (false, DongleRequest::RemoveAccessoryBond([7; 6])),
    ] {
        assert_eq!(request.allowed_for_update(), allowed, "{request:?}");
    }
}

#[test]
fn only_hello_and_ota_reach_a_tracker_through_an_out_of_date_dongle() {
    let transfer = |requests: &[Request]| {
        let mut buffer = [0; 256];
        let mut writer = Writer::new(&mut buffer, 256);
        for body in requests {
            let body = body.clone();
            writer
                .push(&HostMsg::Request { id: 1, body })
                .expect("fits");
        }
        writer.finish().to_vec()
    };
    let hello = Request::Hello(HostHello::CURRENT);
    let ota = Request::Ota(List::default());
    assert!(is_update_transfer(&transfer(std::slice::from_ref(&hello))));
    assert!(is_update_transfer(&transfer(&[hello, ota.clone()])));
    for refused in [
        transfer(&[]),
        transfer(&[Request::PowerOff]),
        transfer(&[ota.clone(), Request::PowerOff]),
        transfer(&[Request::NrfDfu(List::default())]),
        rpc_request(OTA_KEY, 0, &[0]),
        [transfer(&[ota]), vec![1, 0]].concat(),
    ] {
        assert!(!is_update_transfer(&refused), "{refused:02x?}");
    }
}

#[test]
fn a_tracker_gets_the_id_of_a_request_it_cannot_read_and_nothing_without_an_id() {
    let mut transfer = rpc_request(Request::Reboot.key(), 0, &[]);
    transfer.extend([1, 0]);
    transfer.extend(rpc_request([0xff; 4], 7, &[1, 2, 3]));
    transfer.extend(rpc_request(Request::PowerOff.key(), 8, &[9]));
    transfer.extend(rpc_request(Request::Reboot.key(), 9, &[]));
    let requests: Vec<_> = tracker_requests(&transfer).collect();
    assert!(
        matches!(
            requests.as_slice(),
            [
                Err(7),
                Err(8),
                Ok(HostMsg::Request {
                    id: 9,
                    body: Request::Reboot
                })
            ]
        ),
        "{requests:?}"
    );
}

#[test]
fn hello_report_schema_extension_is_pinned() {
    let hello = Hello::new(
        DeviceKind::Tracker,
        0x5210,
        [1, 2, 3, 4, 5, 6],
        "1.2.3".parse().expect("fits"),
        Capabilities(0x3ff),
        512,
    );
    let expected: &[u8] = &[
        1, 28, 177, 83, 44, 43, 48, 205, 52, 217, 11, 197, 214, 246, 199, 95, 201, 68, 40, 122,
        174, 151, 188, 253, 66, 189, 62, 99, 163, 33,
    ];
    assert_eq!(&*hello.extensions.0, expected);
}
