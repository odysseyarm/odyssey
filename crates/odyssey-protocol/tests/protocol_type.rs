use odyssey_protocol_macros::protocol_type;

#[protocol_type]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Version {
    #[cfg_attr(feature = "minicbor", n(0))]
    pub major: u8,
}

#[test]
fn version_example_preserves_c_layout() {
    assert_eq!(size_of::<Version>(), 1);
    assert_eq!(align_of::<Version>(), 1);
    assert_eq!(core::mem::offset_of!(Version, major), 0);
}

#[cfg(feature = "serde")]
#[test]
fn version_example_derives_serde_without_changing_its_representation() {
    for major in [0, 23, 24, 127, 128, 255] {
        let version = Version { major };
        let bytes = postcard::to_stdvec(&version).expect("version encodes");
        assert_eq!(bytes, [major]);
        assert_eq!(
            postcard::from_bytes::<Version>(&bytes).expect("version decodes"),
            version,
        );
        assert_eq!(
            serde_json::to_value(version).expect("version serializes"),
            serde_json::json!({ "major": major }),
        );
    }
}

#[cfg(feature = "minicbor")]
#[test]
fn version_example_uses_the_declared_cbor_field_index() {
    for (major, expected) in [
        (0, &[0x81, 0x00][..]),
        (23, &[0x81, 0x17][..]),
        (24, &[0x81, 0x18, 0x18][..]),
        (255, &[0x81, 0x18, 0xff][..]),
    ] {
        let version = Version { major };
        let mut cursor = minicbor::encode::write::Cursor::new([0_u8; 3]);
        minicbor::encode(version, &mut cursor).expect("version encodes");
        let bytes = &cursor.get_ref()[..cursor.position()];
        assert_eq!(bytes, expected);
        assert_eq!(
            minicbor::decode::<Version>(bytes).expect("version decodes"),
            version,
        );
        assert_eq!(minicbor::len(version), expected.len());
    }
}
