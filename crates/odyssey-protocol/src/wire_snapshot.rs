//! Writes down everything that crosses the wire, so that a change to it shows as a diff.
//!
//! Released devices and apps keep the wire they were built with. `docs/development/protocol.md`
//! says what each kind of difference needs.

mod sample;

use std::fmt::{Debug, Write as _};
use std::format;
use std::path::Path;
use std::string::String;
use std::vec::Vec;

use expect_test::expect_file;
use postcard_rpc::{Endpoint, Topic};
use serde::Serialize;
use serde::de::DeserializeOwned;

use self::sample::{Sample, samples};
use crate::accessory::{ACCESSORY_CAPACITY, MAX_PENDING_REQUESTS};
use crate::control::TRACKER_SERVICE_UUID;
use crate::link::{
    BULK_CONTROL_IN, BULK_DATA_IN, BULK_OUT, EP0_RECV, EP0_SEND, PSM_CONTROL, PSM_DATA,
};
use crate::marker_control::{
    self, DEMAND_UUID, ENROLLMENT_SECONDS, HELLO_UUID, LEASE_MILLIS, MAX_OTA_WRITE, MODE_UUID,
    OTA_UUID, OTA_WINDOW, SERVICE_UUID,
};
use crate::v1::codes::CODE_ENUMS;
use crate::v1::frame::{Message, Writer};
use crate::v1::rpc::{
    DONGLE_UPDATE_ENDPOINT_KEYS, HELLO_KEY, RELAY_KEY, dongle_endpoints, dongle_topics,
    tracker_endpoints, unit_topics, wire_key,
};
use crate::v1::{
    BLE_SDU, Capabilities, Channel, DONGLE_RX, DONGLE_TX, DeviceKind, DongleToHost, EP0_TRANSFER,
    Error, Hello, HostMsg, HostToDongle, MAX_DEVICES, MAX_HELLO_TRANSFER, MAX_MESSAGE,
    MAX_OTA_FRAME, MAX_RELAYED_TRANSFER, ReportKind, Request, Response, UNIT_USB_RX, UnitMsg,
    WireKey,
};
use crate::{
    DATA_SCHEMA_HASH, FirmwareVersion, List, MARKER_PAIRING_STATE_REVISION, OTA_PROTOCOL_REVISION,
    USB_INTERFACE_PROTOCOL, ota, version,
};

// Git shows the nearest line above a hunk that starts with a letter, so only the title of each
// part does.
const HEADER: &str = "\
# Everything that crosses the wire, from crates/odyssey-protocol/src/wire_snapshot.rs. Released
# devices and apps keep the wire they were built with, so a difference can break them. To see what
# a change does, write this file again and read its diff:
#
#   UPDATE_EXPECT=1 cargo test -p odyssey-protocol --features schema wire_snapshot
#
# The title above a difference says whom it affects. \"When the wire snapshot changes\" in
# docs/development/protocol.md says what to do about it. The numbers in the examples count up, so
# that a value matches its bytes.
";

macro_rules! line {
    ($out:expr, $($text:tt)*) => {
        writeln!($out, $($text)*).expect("a string takes any text")
    };
}

/// Writes a line for each constant.
macro_rules! numbers {
    ($out:expr, $($number:expr),+ $(,)?) => {
        $(line!($out, "  {} = {:?}", stringify!($number), $number);)+
    };
}

#[test]
#[cfg_attr(
    feature = "next-tracker-protocol",
    ignore = "the snapshot has the current version of trackers"
)]
fn released_peers_still_read_the_wire() {
    let mut out = String::from(HEADER);
    tracker(&mut out);
    dongle(&mut out);
    marker_board(&mut out);
    for (name, _) in CODE_ENUMS {
        assert!(
            out.contains(&format!("  codes of {name}: ")),
            "add {name} to the part of each device that uses it"
        );
    }
    // Our Nix checks build this test in one place and run it in another, so ask when it runs.
    let package = std::env::var("CARGO_MANIFEST_DIR").expect("Cargo and nextest set it");
    let snapshot = Path::new(&package).join("src/wire_snapshot/snapshot.txt");
    expect_file![snapshot].assert_eq(&out);
}

fn tracker(out: &mut String) {
    line!(
        out,
        "\nAffects trackers, apps and dongles. See docs/development/protocol.md\n"
    );
    numbers!(out, version::TRACKER, USB_INTERFACE_PROTOCOL);
    codes(
        out,
        &[
            "DeviceKind",
            "Error",
            "PropId",
            "ConfigId",
            "PairingError",
            "Stream",
            "StreamAction",
            "ShotDetectionMode",
        ],
    );
    framing(out);
    tracker_endpoints::snapshot(out);
    unit_topics::snapshot(out);

    line!(out, "  all reports, key {}", hex(&DATA_SCHEMA_HASH));
    for report in samples::<UnitMsg>() {
        if report.value.is_report() {
            let tag = encoded(&report.value)[0];
            let fingerprint = ReportKind::from_tag(tag)
                .map(crate::schema::report_schema_fingerprint)
                .map_or_else(|| "none".into(), |key| hex(&key));
            line!(out, "  report {tag}, fingerprint {fingerprint}");
            example(out, "sends", &report);
        }
    }
    let hello = Hello::new(
        DeviceKind::Tracker,
        0,
        [0; 6],
        FirmwareVersion::Unknown,
        Capabilities::default(),
        0,
    );
    line!(out, "  extensions of Hello = {}", hex(&hello.extensions));

    ota_frames(out);
    line!(
        out,
        "  TRACKER_SERVICE_UUID = {:032x}",
        TRACKER_SERVICE_UUID
    );
    numbers!(
        out,
        PSM_CONTROL,
        PSM_DATA,
        EP0_SEND,
        EP0_RECV,
        BULK_OUT,
        BULK_CONTROL_IN,
        BULK_DATA_IN,
        MAX_MESSAGE,
        MAX_HELLO_TRANSFER,
        MAX_RELAYED_TRANSFER,
        BLE_SDU,
        EP0_TRANSFER,
        UNIT_USB_RX,
        MAX_OTA_FRAME,
    );
}

fn dongle(out: &mut String) {
    line!(
        out,
        "\nAffects dongles and apps. See docs/development/protocol.md\n"
    );
    numbers!(out, version::DONGLE, USB_INTERFACE_PROTOCOL);
    codes(out, &["DeviceKind", "Error", "PairingError"]);
    dongle_endpoints::snapshot(out);
    dongle_topics::snapshot(out);

    heading(out, "odyssey/Relay", RELAY_KEY);
    let unit = [1, 2, 3, 4, 5, 6];
    let bytes = List(heapless::Vec::from_slice(&[7, 8]).expect("fits"));
    for channel in [Channel::Control, Channel::Data] {
        let (bytes, back) = (bytes.clone(), bytes.clone());
        transfer(
            out,
            "takes",
            &HostToDongle::Relay {
                unit,
                channel,
                bytes,
            },
        );
        transfer(
            out,
            "sends",
            &DongleToHost::Relay {
                unit,
                channel,
                bytes: back,
            },
        );
    }
    numbers!(
        out,
        BULK_OUT,
        BULK_CONTROL_IN,
        BULK_DATA_IN,
        MAX_DEVICES,
        ACCESSORY_CAPACITY,
        MAX_PENDING_REQUESTS,
        MAX_MESSAGE,
        MAX_RELAYED_TRANSFER,
        DONGLE_RX,
        DONGLE_TX,
    );
}

fn marker_board(out: &mut String) {
    line!(
        out,
        "\nAffects marker boards, apps and dongles. See docs/development/protocol.md\n"
    );
    numbers!(out, version::MARKER_BOARD);
    codes(out, &["DeviceKind", "Error"]);
    framing(out);
    endpoint::<tracker_endpoints::HelloEp>(out);
    ota_frames(out);
    bytes(out, "a Demand write", |byte| {
        marker_control::parse_demand(&[byte]).ok()
    });
    bytes(out, "a Mode write", |byte| {
        marker_control::Mode::parse(&[byte]).ok()
    });
    for (name, uuid) in [
        ("SERVICE_UUID", SERVICE_UUID),
        ("DEMAND_UUID", DEMAND_UUID),
        ("MODE_UUID", MODE_UUID),
        ("OTA_UUID", OTA_UUID),
        ("HELLO_UUID", HELLO_UUID),
    ] {
        line!(out, "  {name} = {}", hex(&uuid));
    }
    numbers!(
        out,
        MARKER_PAIRING_STATE_REVISION,
        ENROLLMENT_SECONDS,
        LEASE_MILLIS,
        MAX_OTA_WRITE,
        OTA_WINDOW,
        MAX_OTA_FRAME,
        MAX_HELLO_TRANSFER,
    );
}

/// Writes the key of an endpoint with examples of its request and its answer.
pub(crate) fn endpoint<E: Endpoint>(out: &mut String)
where
    E::Request: Serialize + DeserializeOwned + Debug,
    E::Response: Serialize + DeserializeOwned + Debug,
{
    heading(out, E::PATH, wire_key(E::REQ_KEY));
    for request in samples::<E::Request>() {
        example(out, "takes", &request);
    }
    for answer in samples::<E::Response>() {
        example(out, "answers", &answer);
    }
}

/// Writes the key of an event with examples of it.
pub(crate) fn topic<T: Topic>(out: &mut String)
where
    T::Message: Serialize + DeserializeOwned + Debug,
{
    heading(out, T::PATH, wire_key(T::TOPIC_KEY));
    for event in samples::<T::Message>() {
        example(out, "sends", &event);
    }
}

fn heading(out: &mut String, path: &str, key: WireKey) {
    let update = [HELLO_KEY, RELAY_KEY].contains(&key)
        || DONGLE_UPDATE_ENDPOINT_KEYS.contains(&key)
        || [Request::Ota, Request::NrfDfu]
            .map(|request| request(List::default()).key())
            .contains(&key);
    let note = if update {
        ", peers of every version use it to update"
    } else {
        ""
    };
    line!(out, "  {path}, key {}{note}", hex(&key));
}

fn example<T: Serialize + DeserializeOwned + Debug>(
    out: &mut String,
    verb: &str,
    Sample { value, capacities }: &Sample<T>,
) {
    let bytes = encoded(value);
    let decoded = postcard::from_bytes::<T>(&bytes).expect("reads its own bytes");
    assert_eq!(encoded(&decoded), bytes, "{value:?}");
    let capacities = capacities
        .iter()
        .map(|(name, most)| format!(", {name} up to {most}"));
    line!(
        out,
        "    {verb} {value:?} = [{}]{}",
        hex(&bytes),
        capacities.collect::<String>()
    );
}

/// Writes how a request and its answers are framed.
fn framing(out: &mut String) {
    line!(out, "  a request and its answers");
    transfer(
        out,
        "takes",
        &HostMsg::Request {
            id: 1,
            body: Request::CancelPairing,
        },
    );
    let key = Request::CancelPairing.key();
    for result in [Ok(Response::Ok), Err(Error::Busy)] {
        transfer(out, "answers", &UnitMsg::Response { id: 1, key, result });
    }
}

fn transfer<M: Message + Debug>(out: &mut String, verb: &str, message: &M) {
    let mut buffer = [0; 64];
    let mut writer = Writer::new(&mut buffer, 64);
    writer.push(message).expect("fits");
    line!(out, "    {verb} {message:?} = [{}]", hex(writer.finish()));
}

fn codes(out: &mut String, names: &[&str]) {
    for (name, codes) in CODE_ENUMS.iter().filter(|(name, _)| names.contains(name)) {
        let codes: Vec<_> = codes
            .iter()
            .map(|(code, variant)| format!("{code} {variant}"))
            .collect();
        line!(out, "  codes of {name}: {}", codes.join(", "));
    }
}

/// Writes the bytes that `decode` takes, with what they mean.
fn bytes<T: Debug>(out: &mut String, name: &str, decode: impl Fn(u8) -> Option<T>) {
    let known: Vec<_> = (0..=u8::MAX)
        .filter_map(|byte| Some(format!("{byte} {:?}", decode(byte)?)))
        .collect();
    line!(out, "  bytes of {name}: {}", known.join(", "));
}

/// Writes the frames of [`ota`], which are not postcard, by asking the decoders.
fn ota_frames(out: &mut String) {
    line!(out, "  update frames, revision {}", OTA_PROTOCOL_REVISION);
    for opcode in 0..=u8::MAX {
        let mut frame: [u8; ota::MAX_FRAME] = core::array::from_fn(|at| at as u8);
        frame[0] = opcode;
        let decodes = |&length: &usize| ota::Request::decode(&frame[..length]).is_ok();
        let lengths: Vec<_> = (0..=ota::MAX_FRAME).filter(decodes).collect();
        if let (Some(&shortest), Some(longest)) = (lengths.first(), lengths.last()) {
            line!(
                out,
                "    takes {:?} = [{}], up to {longest} bytes",
                ota::Request::decode(&frame[..shortest]).expect("decodes"),
                hex(&frame[..shortest]),
            );
        }
    }
    let status = ota::Status {
        error: ota::Code::InvalidFrame,
        app_slot: 2,
        supported: 3,
        staged: 4,
        receiving: Some(ota::Image::Application),
        offset: 5,
    };
    line!(out, "    answers {status:?} = [{}]", hex(&status.encode()));
    bytes(out, "an update image", |image| {
        match ota::Request::decode(&[1, image, 0, 0, 0, 0, 0, 0, 0, 0]) {
            Ok(ota::Request::Begin { image, .. }) => Some(image),
            _ => None,
        }
    });
    bytes(out, "an update result", |error| {
        let mut status = status.encode();
        status[1] = error;
        Some(ota::Status::decode(&status).ok()?.error)
    });
}

fn encoded(value: &impl Serialize) -> Vec<u8> {
    postcard::to_stdvec(value).expect("encodes")
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        write!(text, "{byte:02x}").expect("a string takes any text");
    }
    text
}
