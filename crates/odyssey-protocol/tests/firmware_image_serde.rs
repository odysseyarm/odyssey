#![cfg(feature = "serde")]

use odyssey_protocol::image::{
    IMAGE_CHUNK_CAPACITY, ImageChunk, ImageObject, ImageStatus, ImageStatusCode, ObjectFeature,
};
use odyssey_protocol::{Packet, PacketData, Port};

#[test]
fn image_responses_keep_tags_and_host_device_decode_policy() {
    let responses = [
        PacketData::ImageStatus(ImageStatus {
            generation: 1,
            status: ImageStatusCode::Started,
        }),
        PacketData::ImageChunk(ImageChunk {
            generation: 1,
            frame_id: 1,
            timestamp_us: 1,
            objects_timestamp_us: 0,
            camera: Port::Nf,
            width: 1,
            height: 1,
            object_count: 0,
            offset: 0,
            len: 1,
            data: [7; IMAGE_CHUNK_CAPACITY],
        }),
        PacketData::ImageObject(ImageObject {
            generation: 1,
            frame_id: 1,
            index: 0,
            feature: ObjectFeature {
                id: 0,
                x: 0.0,
                y: 0.0,
                area: 0,
                mean_brightness: 0,
                max_brightness: None,
                bounds: None,
                radius: None,
                aspect_ratio: None,
                is_circle: None,
            },
        }),
    ];
    for (data, tag) in responses.into_iter().zip(25_u8..=27) {
        let packet = Packet { data, id: 0x5a };
        let encoded = postcard::to_stdvec(&packet).expect("serialize image response");
        assert_eq!(encoded[0], tag);
        let decoded = postcard::from_bytes::<Packet>(&encoded);
        if cfg!(all(feature = "device", not(feature = "std"))) {
            assert!(
                matches!(decoded, Err(postcard::Error::SerdeDeCustom)),
                "tag {tag}"
            );
            assert!(matches!(
                postcard::from_bytes::<Packet>(&[tag]),
                Err(postcard::Error::SerdeDeCustom)
            ));
        } else {
            let decoded = decoded.expect("host receives image responses");
            assert_eq!(decoded.id, packet.id);
            assert_eq!(postcard::to_stdvec(&decoded).expect("reencode"), encoded);
        }
    }
    let packet = postcard::from_bytes::<Packet>(&[16, 0x5a]).expect("Ack keeps its wire tag");
    assert!(matches!(packet.data, PacketData::Ack()));
    assert_eq!(packet.id, 0x5a);
}

#[cfg(all(feature = "device", not(feature = "std")))]
#[test]
fn firmware_rejects_responses_and_reports_before_their_payload() {
    for tag in [2_u8, 7, 9, 10, 11, 12, 13, 19, 21, 23, 32, 33] {
        assert!(
            matches!(
                postcard::from_bytes::<Packet>(&[tag]),
                Err(postcard::Error::SerdeDeCustom)
            ),
            "tag {tag}"
        );
    }
}

#[test]
fn host_to_device_tags_after_rejected_variants_still_decode() {
    use odyssey_protocol::control::device::DeviceMsg;

    let packets = [
        (18, PacketData::ReadVersion()),
        (
            30,
            PacketData::MarkerHint(odyssey_protocol::marker_hint::MarkerHint::new(&[[1, 2]])),
        ),
        (31, PacketData::DeviceControl(DeviceMsg::ClearBond())),
    ];
    for (tag, data) in packets {
        let packet = Packet { data, id: 0x5a };
        let encoded = postcard::to_stdvec(&packet).expect("postcard encodes");
        assert_eq!(encoded[0], tag);
        let decoded = postcard::from_bytes::<Packet>(&encoded).expect("postcard decodes");
        assert_eq!(postcard::to_stdvec(&decoded).expect("reencode"), encoded);

        // DeviceControl's payload is postcard-only by design.
        #[cfg(feature = "minicbor")]
        if tag != 31 {
            let mut cursor = minicbor::encode::write::Cursor::new([0_u8; 64]);
            minicbor::encode(&packet, &mut cursor).expect("cbor encodes");
            let len = cursor.position();
            let decoded: Packet = minicbor::decode(&cursor.get_ref()[..len]).expect("cbor decodes");
            let mut again = minicbor::encode::write::Cursor::new([0_u8; 64]);
            minicbor::encode(&decoded, &mut again).expect("cbor reencodes");
            assert_eq!(
                &again.get_ref()[..again.position()],
                &cursor.get_ref()[..len],
                "tag {tag}"
            );
        }
    }
}
