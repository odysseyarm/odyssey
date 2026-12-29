use std::borrow::Cow;

use serde_json::json;

use super::*;
use crate::dataset::{
    DatasetError, SCENE_SCHEMA_VERSION, SceneCamera, SceneCoordinateBasis, SceneFrame, ScenePose,
    SceneScreen, SceneTruth,
};

fn fixture(edit: impl FnOnce(&mut Value, &mut Vec<u8>)) -> Vec<u8> {
    let mut bin = [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    bin.extend([0_u16, 1, 2].into_iter().flat_map(u16::to_le_bytes));
    let mut document = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"translation":[0,-1,0],"children":[1]},{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"mode":4}]}],
        "buffers":[{"byteLength":42}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,-1],"max":[1,0,0]},
            {"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}
        ]
    });
    edit(&mut document, &mut bin);
    let glb = gltf::binary::Glb {
        header: gltf::binary::Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: Cow::Owned(serde_json::to_vec(&document).unwrap()),
        bin: Some(Cow::Owned(bin)),
    };
    let mut bytes = Vec::new();
    glb.to_writer(&mut bytes).unwrap();
    bytes
}

fn scene() -> SceneDescription {
    SceneDescription {
        schema_version: SCENE_SCHEMA_VERSION,
        provenance: "Independent static-GLB occlusion fixture".into(),
        coordinate_basis: SceneCoordinateBasis::ScreenXRightYDownZForward,
        screens: vec![SceneScreen {
            id: 0.into(),
            calibration: crate::synthetic_screen_calibration(),
            marker_ids: std::array::from_fn(|i| format!("marker-{i}")),
        }],
        cameras: vec![SceneCamera {
            id: "camera".into(),
            source_id: "source".into(),
            image_size_px: [640, 480],
            intrinsics: [[500.0, 0.0, 320.0], [0.0, 500.0, 240.0], [0.0, 0.0, 1.0]],
            distortion: [0.0; 5],
            sensor: None,
        }],
        frames: vec![SceneFrame {
            id: "frame".into(),
            elapsed_us: 0,
            exposure_us: 0,
            camera_id: "camera".into(),
            camera_to_world: ScenePose {
                position_m: [0.6, 0.3375, -2.0],
                orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
            },
            visible_marker_ids: vec![],
            truth: SceneTruth {
                aimpoint: [0.5; 2],
                position_m: None,
                screen_id: 0.into(),
            },
        }],
    }
}

#[test]
fn static_glb_hierarchy_axis_conversion_and_segment_endpoints() {
    let bytes = fixture(|json, _| json["nodes"][1]["translation"] = json!([2, 0, 0]));
    let asset = SceneAsset::from_glb(&bytes).unwrap();
    assert!(asset.occludes_segment([2.2, 0.2, -2.0], [2.2, 0.2, 0.0]));
    assert!(!asset.occludes_segment([2.9, 0.9, -2.0], [2.9, 0.9, 0.0]));
    assert!(!asset.occludes_segment([2.2, 0.2, -2.0], [2.2, 0.2, -1.0]));
    assert!(!asset.occludes_segment([2.2, 0.2, -2.0], [2.2, 0.2, -1.5]));
    assert!(asset.occludes_segment([2.2, 0.2, 0.0], [2.2, 0.2, -2.0]));
}

#[test]
fn canonical_tagged_subtrees_are_not_environment_occluders() {
    let bytes = fixture(|json, _| {
        json["nodes"][0]["translation"] = json!([0, 0, 0]);
        json["nodes"][1]["translation"] = json!([0, -1, 0]);
        json["nodes"][0]["extras"] = json!({"odyssey_kind":"camera","camera_id":"camera"});
    });
    let asset = SceneAsset::from_glb(&bytes).unwrap();
    asset.validate_scene(&scene()).unwrap();
    assert!(!asset.occludes_segment([0.2, 0.2, -2.0], [0.2, 0.2, 0.0]));
    let mut invalid = scene();
    invalid.cameras[0].id = "missing-camera".into();
    assert!(matches!(
        asset.validate_scene(&invalid),
        Err(AssetError::Identity(_))
    ));
}

#[test]
fn glb_environment_relabels_visibility_without_changing_surface_truth() {
    let mut scene = scene();
    scene.relabel().unwrap();
    let expected = scene.frames[0].truth.aimpoint;
    assert!(
        scene.frames[0]
            .visible_marker_ids
            .contains(&"marker-0".into())
    );
    let asset = SceneAsset::from_glb(&fixture(|_, _| {})).unwrap();
    scene.relabel_with_asset(&asset).unwrap();
    assert!(
        !scene.frames[0]
            .visible_marker_ids
            .contains(&"marker-0".into())
    );
    assert_eq!(scene.frames[0].truth.aimpoint, expected);
    let distractor = SceneAsset::from_glb(&fixture(|json, _| {
        json["nodes"][1]["translation"] = json!([5, 0, 0]);
        json["materials"] = json!([{"emissiveFactor":[1,1,1]}]);
        json["meshes"][0]["primitives"][0]["material"] = json!(0);
    }))
    .unwrap();
    scene.relabel_with_asset(&distractor).unwrap();
    assert!(
        scene.frames[0]
            .visible_marker_ids
            .contains(&"marker-0".into())
    );
    scene.frames[0].camera_to_world.position_m[0] = 99.0;
    let before = scene.frames[0].visible_marker_ids.clone();
    assert_eq!(
        scene.relabel_with_asset(&asset),
        Err(DatasetError::TargetMiss)
    );
    assert_eq!(scene.frames[0].visible_marker_ids, before);
}

#[test]
fn external_resources_dynamic_geometry_and_transparency_are_explicit_errors() {
    let edits: [fn(&mut Value); 6] = [
        |json: &mut Value| json["buffers"][0]["uri"] = json!("remote.bin"),
        |json: &mut Value| {
            json["images"] = json!([{"uri":"https://example.invalid/texture.png"}]);
        },
        |json: &mut Value| {
            json["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0}]);
        },
        |json: &mut Value| {
            json["materials"] = json!([{"alphaMode":"BLEND"}]);
            json["meshes"][0]["primitives"][0]["material"] = json!(0);
        },
        |json: &mut Value| json["meshes"][0]["primitives"][0]["mode"] = json!(1),
        |json: &mut Value| json["extensionsUsed"] = json!(["KHR_materials_transmission"]),
    ];
    for edit in edits {
        let bytes = fixture(|json, _| edit(json));
        assert!(matches!(
            SceneAsset::from_glb(&bytes),
            Err(AssetError::Unsupported(_))
        ));
    }
}

#[test]
fn malformed_accessor_ranges_indices_and_headers_are_bounded_errors() {
    let short_header = [b'g', b'l', b'T', b'F', 2, 0, 0, 0, 4, 0, 0, 0];
    assert!(matches!(
        SceneAsset::from_glb(&short_header),
        Err(AssetError::Invalid(_))
    ));
    let bytes = fixture(|json, _| json["accessors"][0]["count"] = json!(u64::MAX));
    SceneAsset::from_glb(&bytes).unwrap_err();
    let bytes = fixture(|_, bin| bin[40..42].copy_from_slice(&99_u16.to_le_bytes()));
    assert!(matches!(
        SceneAsset::from_glb(&bytes),
        Err(AssetError::Bounds)
    ));
    let bytes = fixture(|json, _| json["bufferViews"][0]["byteLength"] = json!(usize::MAX));
    SceneAsset::from_glb(&bytes).unwrap_err();
}

#[test]
fn embedded_calibration_and_tagged_marker_positions_cannot_disagree() {
    let scene = scene();
    let bytes = fixture(|json, _| {
        json["nodes"][0]["extras"] =
            json!({"odyssey_scene_json":serde_json::to_string(&scene).unwrap()});
    });
    let asset = SceneAsset::from_glb(&bytes).unwrap();
    let mut changed = scene.clone();
    changed.screens[0].calibration.homography[(0, 0)] *= 1.01;
    assert!(matches!(
        asset.validate_scene(&changed),
        Err(AssetError::Identity(_))
    ));
    let bytes = fixture(|json, _| {
        json["nodes"][1]["extras"] =
            json!({"odyssey_kind":"marker","screen_id":0,"marker_id":"marker-0"});
    });
    let asset = SceneAsset::from_glb(&bytes).unwrap();
    assert!(matches!(
        asset.validate_scene(&scene),
        Err(AssetError::Identity(_))
    ));
}

#[test]
fn tagged_screen_vertices_and_asymmetric_uv_anchors_match_calibration() {
    let mut scene = scene();
    scene.screens[0].calibration.homography = nalgebra::Matrix3::identity();
    let screen_glb = |flip_top_left_v| {
        fixture(|json, bin| {
            json["nodes"][0]["translation"] = json!([0, 0, 0]);
            json["nodes"][0]["extras"] = json!({
                "odyssey_kind":"screen", "screen_id":0,
                "odyssey_scene_json":serde_json::to_string(&scene).unwrap()
            });
            bin.clear();
            bin.extend(
                [
                    0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 1.0, 0.0, -1.0,
                ]
                .into_iter()
                .flat_map(f32::to_le_bytes),
            );
            bin.extend(
                [
                    0_f32,
                    if flip_top_left_v { 1.0 } else { 0.0 },
                    1.0,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    1.0,
                ]
                .into_iter()
                .flat_map(f32::to_le_bytes),
            );
            bin.extend(
                [0_u16, 1, 3, 0, 3, 2]
                    .into_iter()
                    .flat_map(u16::to_le_bytes),
            );
            json["buffers"][0]["byteLength"] = json!(92);
            json["bufferViews"] = json!([
                {"buffer":0,"byteOffset":0,"byteLength":48},
                {"buffer":0,"byteOffset":80,"byteLength":12},
                {"buffer":0,"byteOffset":48,"byteLength":32}
            ]);
            json["accessors"][0]["count"] = json!(4);
            json["accessors"][1]["count"] = json!(6);
            json["accessors"].as_array_mut().unwrap().push(json!({
                "bufferView":2,"componentType":5126,"count":4,"type":"VEC2"
            }));
            json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(2);
        })
    };
    let asset = SceneAsset::from_glb(&screen_glb(false)).unwrap();
    asset.validate_scene(&scene).unwrap();
    assert!(matches!(
        SceneAsset::from_glb(&screen_glb(true)),
        Err(AssetError::Identity(_))
    ));
    let mut moved = scene.clone();
    moved.screens[0].calibration.surface = Some(odyssey_common::ScreenSurface {
        columns: 2,
        rows: 2,
        positions_m: vec![
            [0.0, 0.0, 0.1],
            [1.0, 0.0, 0.1],
            [0.0, 1.0, 0.1],
            [1.0, 1.0, 0.1],
        ],
    });
    assert!(matches!(
        asset.validate_scene(&moved),
        Err(AssetError::Identity(_))
    ));
}

#[test]
fn parser_errors_preserve_underlying_error_source() {
    let glb = gltf::binary::Glb {
        header: gltf::binary::Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: Cow::Borrowed(b"{"),
        bin: None,
    };
    let mut bytes = Vec::new();
    glb.to_writer(&mut bytes).unwrap();
    let error = SceneAsset::from_glb(&bytes).unwrap_err();
    assert!(matches!(&error, AssetError::Gltf(_)));
    assert!(std::error::Error::source(&error).is_some());
}

#[test]
fn malformed_attribute_references_fail_before_upstream_validation_hook() {
    for semantic in ["POSITION", "NORMAL", "TEXCOORD_0"] {
        let bytes = fixture(|json, _| {
            json["meshes"][0]["primitives"][0]["attributes"][semantic] = json!(99);
        });
        assert!(matches!(
            SceneAsset::from_glb(&bytes),
            Err(AssetError::Bounds)
        ));
    }
}
