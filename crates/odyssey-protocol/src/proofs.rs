use crate::marker_control::{self, Mode, WriteError};

#[kani::proof]
#[kani::unwind(5)]
fn marker_writes_follow_frozen_gatt_layout() {
    let bytes: [u8; 3] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let data = &bytes[..len];
    let mode = match data {
        [0] => Ok(Mode::Auto),
        [1] => Ok(Mode::Off),
        [2] => Ok(Mode::On),
        [_] => Err(WriteError::Value),
        _ => Err(WriteError::Length),
    };
    assert_eq!(Mode::parse(data), mode);
    let demand = match data {
        [0] => Ok(false),
        [1] => Ok(true),
        [_] => Err(WriteError::Value),
        _ => Err(WriteError::Length),
    };
    assert_eq!(marker_control::parse_demand(data), demand);
    let pairing = if len == 2 && bytes[0] == 1 && bytes[1] <= 30 {
        Some(bytes[1])
    } else {
        None
    };
    assert_eq!(marker_control::parse_pairing_state(data), pairing);
}

/// Every accepted request has exact opcode length; data chunks stay in bounds.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(10)]
fn ota_decode_never_accepts_noncanonical_frames_or_out_of_bounds_data() {
    let bytes: [u8; 100] = kani::any();
    let length: usize = kani::any();
    kani::assume(length <= bytes.len());
    let result = crate::ota::Request::decode(&bytes[..length]);
    if let Ok(crate::ota::Request::Data { data, .. }) = result {
        assert!(!data.is_empty());
        assert!(length <= crate::ota::MAX_FRAME);
        assert_eq!(data.len() + 5, length);
    }
    if let Ok(crate::ota::Request::Begin { .. }) = result {
        assert_eq!(length, 10);
    }
    if let Ok(
        crate::ota::Request::Query | crate::ota::Request::Commit | crate::ota::Request::Abort,
    ) = result
    {
        assert_eq!(length, 1);
    }
}

/// A status decodes only when its version byte is the protocol version.
#[cfg(kani)]
#[kani::proof]
fn ota_status_accepts_only_protocol_version() {
    let status = crate::ota::Status {
        error: crate::ota::Code::Ok,
        app_slot: 1,
        supported: 1,
        staged: 0,
        receiving: None,
        offset: 0,
        firmware_version: [1, 2, 3],
        netcore_release: 0,
    };
    let mut bytes = status.encode();
    assert_eq!(crate::ota::Status::decode(&bytes), Ok(status));
    let version: u8 = kani::any();
    kani::assume(version != crate::OTA_PROTOCOL_REVISION);
    bytes[0] = version;
    assert_eq!(
        crate::ota::Status::decode(&bytes),
        Err(crate::ota::Code::InvalidFrame)
    );
}

/// Pins the status layout: supported 3, staged 2, receiving application.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(4)]
fn ota_status_keeps_frozen_flags_and_little_endian_fields() {
    let offset: u32 = kani::any();
    let version: [u32; 3] = kani::any();
    let status = crate::ota::Status {
        error: crate::ota::Code::Ok,
        app_slot: 2,
        supported: 3,
        staged: 2,
        receiving: Some(crate::ota::Image::Application),
        offset,
        firmware_version: version,
        netcore_release: 0xabcd,
    };
    let bytes = status.encode();
    assert_eq!(bytes[0], crate::OTA_PROTOCOL_REVISION);
    assert_eq!(bytes[1], 0);
    assert_eq!(bytes[2], 2);
    assert_eq!(bytes[3], 0b01_1011);
    assert_eq!(bytes[4], offset as u8);
    assert_eq!(bytes[5], (offset >> 8) as u8);
    assert_eq!(bytes[6], (offset >> 16) as u8);
    assert_eq!(bytes[7], (offset >> 24) as u8);
    for index in 0..3 {
        let start = 8 + index * 4;
        assert_eq!(bytes[start], version[index] as u8);
        assert_eq!(bytes[start + 1], (version[index] >> 8) as u8);
        assert_eq!(bytes[start + 2], (version[index] >> 16) as u8);
        assert_eq!(bytes[start + 3], (version[index] >> 24) as u8);
    }
    assert_eq!(bytes[20], 0xcd);
    assert_eq!(bytes[21], 0xab);
    let decoded = crate::ota::Status::decode(&bytes);
    assert!(decoded.is_ok());
    let decoded = decoded.unwrap_or(status);
    assert_eq!(decoded.error, status.error);
    assert_eq!(decoded.app_slot, status.app_slot);
    assert_eq!(decoded.supported, status.supported);
    assert_eq!(decoded.staged, status.staged);
    assert_eq!(decoded.receiving, status.receiving);
    assert_eq!(decoded.offset, offset);
    for index in 0..3 {
        assert_eq!(decoded.firmware_version[index], version[index]);
    }
    assert_eq!(decoded.netcore_release, status.netcore_release);
}

/// A hint that validates is exactly one `MarkerHint::new` builds from its own points.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(26)]
fn marker_hint_validate_accepts_only_canonical_hints() {
    let hint = crate::marker_hint::MarkerHint {
        points: kani::any(),
        len: kani::any(),
    };
    if hint.validate().is_ok() {
        assert!(usize::from(hint.len) <= crate::marker_hint::MAX_POINTS);
        assert_eq!(crate::marker_hint::MarkerHint::new(hint.points()), hint);
    }
}

/// Every hint `MarkerHint::new` builds validates and keeps its points, up to `MAX_POINTS`.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(26)]
fn marker_hint_new_always_validates() {
    let points: [[u16; 2]; crate::marker_hint::MAX_POINTS] = kani::any();
    let count: usize = kani::any();
    kani::assume(count <= points.len());
    let hint = crate::marker_hint::MarkerHint::new(&points[..count]);
    assert_eq!(hint.points(), &points[..count]);
    assert_eq!(hint.validate(), Ok(()));
}

/// The BLE address is static random for every uuid and differs from it in nothing else, so
/// a host can derive one from the other.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(7)]
fn ble_address_is_static_random_and_keeps_every_other_bit() {
    let uuid: [u8; 6] = kani::any();
    let address = crate::control::ble_address(uuid);
    assert_eq!(address[5] & 0xC0, 0xC0);
    assert_eq!(address[5] & 0x3F, uuid[5] & 0x3F);
    assert_eq!(address[..5], uuid[..5]);
    assert_eq!(crate::control::ble_address(address), address);
}
