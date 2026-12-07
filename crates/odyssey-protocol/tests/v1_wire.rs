//! Byte-exact pins of postcard encodings for negotiated wire family `v1`, currently protocol 0.6.0. Every expected array is
//! derived by hand from postcard's rules: enum variant indices and integers are varints (7 bits
//! per byte, low group first, high bit set on all but the last), structs and tuples have no framing, `Option`
//! is `0x00` or `0x01` plus the value, and strings and `serde_bytes` arrays carry a varint length.
#![cfg(feature = "serde")]

use odyssey_protocol::v1::frame::{
    Batch as _, Item, Malformed, Message, Reader, WriteError, Writer, pack_queued,
};
use odyssey_protocol::v1::{
    BLE_SDU, Capabilities, Channel, DONGLE_TX, DeviceKind, DongleToHost, Hello, HostMsg,
    HostToDongle, MAX_HELLO_TRANSFER, MAX_MESSAGE, MAX_OTA_DATA, MAX_RELAYED_TRANSFER, OtaData,
    OtaRequest, PropId, ProtocolRange, Request, UnitMsg,
};
use odyssey_protocol::{AccelReport, BatteryReport, ImpactReport, List, MarkersReport};
use serde::{Deserialize, Serialize};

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
        max_message: u16::MAX,
    };
    let mut buf = [0; MAX_HELLO_TRANSFER];
    let mut writer = Writer::new(&mut buf, MAX_HELLO_TRANSFER);
    writer
        .push(&hello)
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
fn request_encoding_is_pinned() {
    #[rustfmt::skip]
    let expected = [
        0x00,       // HostMsg::Request
        0xac, 0x02, // id 300 = 44 + 2 * 128
        0x01,       // Request::ReadProp
        0x02,       // PropId::Name
    ];
    assert_eq!(
        postcard::to_stdvec(&read_prop_request()).expect("request encodes"),
        expected
    );
    let mut buffer = [0; 16];
    let mut writer = Writer::new(&mut buffer, 16);
    writer.push(&read_prop_request()).expect("fits");
    assert_eq!(writer.finish(), [5, 0x00, 0xac, 0x02, 0x01, 0x02]);
}

#[test]
fn power_off_request_is_appended_after_existing_request_tags() {
    let request = HostMsg::Request {
        id: 1,
        body: Request::PowerOff,
    };
    assert_eq!(
        postcard::to_stdvec(&request).expect("request encodes"),
        [0x00, 0x01, 0x16]
    );
}

#[cfg(any(feature = "std", not(feature = "device")))]
#[test]
fn response_encoding_is_pinned_and_echoes_the_request_id() {
    let response = UnitMsg::Response {
        id: 300,
        result: Ok(odyssey_protocol::v1::Response::Prop(
            odyssey_protocol::v1::Prop::Name(odyssey_protocol::DeviceName::from_str_lossy("ody")),
        )),
    };
    #[rustfmt::skip]
    let expected = [
        0x07,       // UnitMsg::Response, after six stream reports and the legacy markers
        0xac, 0x02, // id 300
        0x00,       // Result::Ok
        0x02,       // Response::Prop
        0x02,       // Prop::Name
        0x03, b'o', b'd', b'y',
    ];
    let bytes = postcard::to_stdvec(&response).expect("response encodes");
    assert_eq!(bytes, expected);

    let mut transfer = vec![bytes.len() as u8];
    transfer.extend_from_slice(&bytes);
    let items: Vec<_> = Reader::<UnitMsg>::new(&transfer).collect();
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
fn a_request_with_an_unknown_body_is_refused_under_its_id() {
    // Request tag 127 does not exist, and the id (5) sits before it. Request tag 11 is CancelPairing.
    let transfer = [0x03, 0x00, 0x05, 0x7f, 0x03, 0x00, 0x05, 0x0b];
    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    let [
        Item::Undecodable(5),
        Item::Message(HostMsg::Request { id: 5, .. }),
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
    // SetName (tag 5) with a one-byte name that is not UTF-8, then CancelPairing.
    let transfer = [0x05, 0x00, 0x05, 0x05, 0x01, 0xff, 0x03, 0x00, 0x06, 0x0b];
    let items: Vec<_> = Reader::<HostMsg>::new(&transfer).collect();
    let [
        Item::Undecodable(5),
        Item::Message(HostMsg::Request { id: 6, .. }),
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

#[derive(Serialize, Deserialize, Debug, PartialEq)]
enum OldMessage {
    Ping(OldPing),
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct OldPing {
    count: u8,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
enum NewMessage {
    Ping(NewPing),
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct NewPing {
    count: u8,
    appended: Option<u8>,
}

impl Message for OldMessage {
    const VARIANTS: u16 = 1;
}

impl Message for NewMessage {
    const VARIANTS: u16 = 1;
}

#[test]
fn an_appended_option_tail_reads_both_ways() {
    let newer = postcard::to_stdvec(&NewMessage::Ping(NewPing {
        count: 7,
        appended: Some(9),
    }))
    .expect("encodes");
    assert_eq!(newer, [0x00, 0x07, 0x01, 0x09]);
    let mut transfer = vec![newer.len() as u8];
    transfer.extend_from_slice(&newer);
    // A second message after it proves the older reader stays aligned.
    transfer.extend_from_slice(&[0x02, 0x00, 0x05]);
    let older: Vec<_> = Reader::<OldMessage>::new(&transfer).collect();
    assert_eq!(
        older,
        [
            Item::Message(OldMessage::Ping(OldPing { count: 7 })),
            Item::Message(OldMessage::Ping(OldPing { count: 5 })),
        ]
    );

    let older = postcard::to_stdvec(&OldMessage::Ping(OldPing { count: 7 })).expect("encodes");
    assert_eq!(older, [0x00, 0x07]);
    let mut transfer = vec![older.len() as u8];
    transfer.extend_from_slice(&older);
    let newer: Vec<_> = Reader::<NewMessage>::new(&transfer).collect();
    assert_eq!(
        newer,
        [Item::Message(NewMessage::Ping(NewPing {
            count: 7,
            appended: None,
        }))]
    );
}

#[test]
fn the_widest_ota_request_fits_a_relayed_transfer() {
    let request = HostMsg::Request {
        id: u16::MAX,
        body: Request::Ota(OtaRequest::Data(OtaData {
            offset: u32::MAX,
            data: List(heapless::Vec::from_slice(&[0xab; MAX_OTA_DATA]).expect("fits")),
        })),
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
    let mut buffer = [0; 8];
    let mut writer = Writer::new(&mut buffer, 8);
    writer.push(&read_prop_request()).expect("fits");
    assert_eq!(
        writer.push(&read_prop_request()),
        Err(WriteError::DoesNotFit)
    );
    assert_eq!(writer.len(), 6);
    let wide = UnitMsg::MarkersReport(MarkersReport {
        points: [nalgebra::Point2::new(1, 1); 16],
    });
    assert_eq!(writer.push(&wide), Err(WriteError::DoesNotFit));
    assert_eq!(writer.len(), 6);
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
