use odyssey_protocol::{FirmwareVersionString, Props};

const IDENTITIES: &[&str] = &[
    "1.2.3",
    "1.2.3-nightly.20261205",
    "1.2.3-dev.7",
    "1.2.3-dirty",
];

#[test]
fn firmware_identity_properties_roundtrip_postcard() {
    for identity in IDENTITIES {
        let value = Props::FirmwareVersion(
            FirmwareVersionString::try_from(*identity).expect("valid firmware identity"),
        );
        let encoded = postcard::to_stdvec(&value).expect("postcard encode");
        let decoded: Props = postcard::from_bytes(&encoded).expect("postcard decode");
        assert_eq!(decoded, value);
    }
}

#[cfg(feature = "minicbor")]
#[test]
fn firmware_identity_properties_roundtrip_cbor() {
    for identity in IDENTITIES {
        let value = Props::FirmwareVersion(
            FirmwareVersionString::try_from(*identity).expect("valid firmware identity"),
        );
        let mut encoded = [0u8; 128];
        let mut encoder = minicbor::Encoder::new(&mut encoded[..]);
        encoder.encode(value.clone()).expect("CBOR encode");
        let len = 128 - encoder.writer().len();
        let decoded: Props = minicbor::decode(&encoded[..len]).expect("CBOR decode");
        assert_eq!(decoded, value);
    }
}

#[cfg(feature = "schema")]
#[test]
fn firmware_identity_schema_is_bounded_string() {
    use postcard_schema_ng::Schema as _;

    assert_eq!(
        FirmwareVersionString::SCHEMA,
        <heapless::String<80>>::SCHEMA
    );
}

#[test]
fn firmware_identity_accepts_exact_bound_and_rejects_overflow() {
    let max = "x".repeat(80);
    let value = FirmwareVersionString::try_from(max.as_str()).expect("80-byte identity");
    assert_eq!(value.as_str(), max);
    assert!(FirmwareVersionString::try_from("x".repeat(81).as_str()).is_err());
    let unicode = "é".repeat(40);
    assert_eq!(
        FirmwareVersionString::try_from(unicode.as_str())
            .unwrap()
            .as_str(),
        unicode
    );
    assert!(FirmwareVersionString::try_from("é".repeat(41).as_str()).is_err());
}

#[cfg(feature = "minicbor")]
#[test]
fn firmware_identity_cbor_rejects_values_over_bound() {
    let mut input = [0; 83];
    let mut encoder = minicbor::Encoder::new(&mut input[..]);
    encoder.str(&"x".repeat(81)).expect("CBOR encode");
    assert!(minicbor::decode::<FirmwareVersionString>(&input).is_err());
}
