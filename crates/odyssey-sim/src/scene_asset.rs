//! Static self-contained glTF2 assets. Calibration JSON remains authoritative.
//! Tagged display/marker/camera meshes never replace calibrated geometry.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use nalgebra::{Matrix4, Vector3, Vector4};
use odyssey_common::triangle_hit;
use serde_json::Value;

use crate::dataset::SceneDescription;

pub const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;
const MAX_NODES: usize = 4096;
const MAX_TRIANGLES: usize = 1_000_000;
const MAX_ACCESSOR_ITEMS: usize = 3_000_000;

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("cannot read scene asset: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot parse glTF2 asset: {0}")]
    Gltf(#[from] gltf::Error),
    #[error("cannot parse calibration metadata: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid embedded calibration scene: {0}")]
    Scene(#[from] crate::dataset::DatasetError),
    #[error("invalid glTF2 binary asset: {0}")]
    Invalid(String),
    #[error("scene asset exceeds bounded byte/node/triangle/accessor limits or buffer bounds")]
    Bounds,
    #[error("unsupported scene asset: {0}")]
    Unsupported(&'static str),
    #[error("asset calibration/identity mismatch: {0}")]
    Identity(&'static str),
}

/// What a node stands for, from its `odyssey_kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeKind {
    Screen,
    Marker,
    Camera,
}

impl NodeKind {
    /// `None` for a node that is part of the environment.
    fn of(extras: &Value) -> Option<Self> {
        match extras.get("odyssey_kind")?.as_str()? {
            "screen" => Some(Self::Screen),
            "marker" => Some(Self::Marker),
            "camera" => Some(Self::Camera),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct TaggedNode {
    kind: NodeKind,
    extras: Value,
    origin_world_m: [f64; 3],
    screen_vertices: Vec<([f64; 3], [f64; 2])>,
}

/// Validated world-space environment triangles. glTF Y-up coordinates map to
/// Odyssey as [x,-z,y], matching Blender's default Y-up glTF export.
#[derive(Debug)]
pub struct SceneAsset {
    triangles: Vec<[Vector3<f64>; 3]>,
    tagged: Vec<TaggedNode>,
    embedded_scene: Option<SceneDescription>,
}

impl SceneAsset {
    /// Loads and parses a GLB scene asset.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read or its GLB data is unsupported or invalid.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let file = File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_ASSET_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::from_glb(&bytes)
    }

    /// Parses embedded GLB only. URLs, dynamics, sparse accessors, non-triangle
    /// primitives and nonopaque environment materials fail instead of approximating.
    ///
    /// # Errors
    ///
    /// Returns an error when GLB data is malformed, unsupported, or exceeds size bounds.
    pub fn from_glb(bytes: &[u8]) -> Result<Self, AssetError> {
        if bytes.len() > MAX_ASSET_BYTES {
            return Err(AssetError::Bounds);
        }
        // Guard gltf-rs's header-length subtraction before delegating parsing.
        if bytes.len() < 12
            || &bytes[..4] != b"glTF"
            || u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) != 2
            || u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize
                != bytes.len()
        {
            return Err(AssetError::Invalid(
                "requires complete GLB version 2".into(),
            ));
        }
        let gltf::Gltf { document, blob } = gltf::Gltf::from_slice_without_validation(bytes)?;
        let root = document.into_json();
        // gltf-json's primitive hook indexes POSITION before reporting bad references.
        if root
            .meshes
            .iter()
            .flat_map(|mesh| &mesh.primitives)
            .flat_map(|primitive| primitive.attributes.values())
            .any(|index| index.value() >= root.accessors.len())
        {
            return Err(AssetError::Bounds);
        }
        let gltf = gltf::Gltf {
            document: gltf::Document::from_json(root)?,
            blob,
        };
        let document = &gltf.document;
        if document.nodes().len() > MAX_NODES {
            return Err(AssetError::Bounds);
        }
        if document.animations().next().is_some()
            || document.skins().next().is_some()
            || document
                .nodes()
                .any(|n| n.skin().is_some() || n.weights().is_some())
            || document.meshes().any(|m| {
                m.weights().is_some() || m.primitives().any(|p| p.morph_targets().next().is_some())
            })
        {
            return Err(AssetError::Unsupported(
                "animations, skins and morph targets",
            ));
        }
        if document.extensions_used().any(|name| {
            !matches!(
                name,
                "KHR_materials_unlit"
                    | "KHR_materials_emissive_strength"
                    | "KHR_texture_transform"
                    | "KHR_lights_punctual"
            )
        }) {
            return Err(AssetError::Unsupported(
                "glTF extension affecting unsupported geometry/material behavior",
            ));
        }
        let blob = gltf.blob.as_deref().unwrap_or(&[]);
        for buffer in document.buffers() {
            if !matches!(buffer.source(), gltf::buffer::Source::Bin) {
                return Err(AssetError::Unsupported("external or data-URI buffers"));
            }
            if buffer.length() > blob.len() {
                return Err(AssetError::Bounds);
            }
        }
        for image in document.images() {
            if !matches!(image.source(), gltf::image::Source::View { .. }) {
                return Err(AssetError::Unsupported("external or data-URI images"));
            }
        }
        for view in document.views() {
            if view
                .offset()
                .checked_add(view.length())
                .is_none_or(|end| end > view.buffer().length() || end > blob.len())
            {
                return Err(AssetError::Bounds);
            }
        }
        for accessor in document.accessors() {
            if accessor.sparse().is_some() {
                return Err(AssetError::Unsupported("sparse accessors"));
            }
            let view = accessor.view().ok_or(AssetError::Bounds)?;
            let stride = view.stride().unwrap_or(accessor.size());
            let extent = accessor
                .count()
                .checked_sub(1)
                .and_then(|n| n.checked_mul(stride))
                .and_then(|n| n.checked_add(accessor.size()))
                .and_then(|n| n.checked_add(accessor.offset()));
            if accessor.count() > MAX_ACCESSOR_ITEMS
                || stride < accessor.size()
                || extent.is_none_or(|end| end > view.length())
            {
                return Err(AssetError::Bounds);
            }
        }
        let scene = document
            .default_scene()
            .or_else(|| {
                if document.scenes().len() == 1 {
                    document.scenes().next()
                } else {
                    None
                }
            })
            .ok_or(AssetError::Unsupported(
                "requires one selected default scene",
            ))?;
        let mut asset = Self {
            triangles: Vec::new(),
            tagged: Vec::new(),
            embedded_scene: None,
        };
        let mut visited = vec![false; document.nodes().len()];
        let mut processed_vertices = 0_usize;
        let mut processed_triangles = 0_usize;
        let mut stack = scene
            .nodes()
            .map(|node| (node, Matrix4::<f64>::identity(), false, None))
            .collect::<Vec<_>>();
        while let Some((node, parent, inherited_tag, inherited_screen)) = stack.pop() {
            if visited[node.index()] {
                return Err(AssetError::Invalid(
                    "cyclic or multiply parented node hierarchy".into(),
                ));
            }
            visited[node.index()] = true;
            let matrix = node.transform().matrix();
            let local = Matrix4::from_fn(|row, column| f64::from(matrix[column][row]));
            let transform = parent * local;
            let determinant = transform.fixed_view::<3, 3>(0, 0).determinant();
            if !transform.iter().all(|v| v.is_finite())
                || transform
                    .row(3)
                    .iter()
                    .zip([0.0, 0.0, 0.0, 1.0])
                    .any(|(a, b)| (*a - b).abs() > 1e-8)
                || !determinant.is_finite()
                || determinant == 0.0
            {
                return Err(AssetError::Invalid(
                    "nonfinite, projective or singular node transform".into(),
                ));
            }
            let extras: Value = node
                .extras()
                .as_ref()
                .map(|raw| serde_json::from_str(raw.get()))
                .transpose()?
                .unwrap_or(Value::Null);
            if let Some(value) = extras.get("odyssey_scene_json") {
                let text = value
                    .as_str()
                    .ok_or(AssetError::Identity("odyssey_scene_json must be JSON text"))?;
                let scene: SceneDescription = serde_json::from_str(text)?;
                scene.validate()?;
                if asset.embedded_scene.is_some() {
                    return Err(AssetError::Identity(
                        "duplicate embedded calibration sidecar",
                    ));
                }
                asset.embedded_scene = Some(scene);
            }
            let kind = NodeKind::of(&extras);
            let excluded = inherited_tag || kind.is_some();
            let screen_owner = if let Some(kind) = kind {
                let index = asset.tagged.len();
                asset.tagged.push(TaggedNode {
                    kind,
                    extras: extras.clone(),
                    origin_world_m: transform_point(&transform, [0.0; 3])?,
                    screen_vertices: Vec::new(),
                });
                (kind == NodeKind::Screen).then_some(index)
            } else {
                inherited_screen
            };
            if let Some(mesh) = node.mesh() {
                for primitive in mesh.primitives() {
                    if primitive.mode() != gltf::mesh::Mode::Triangles {
                        return Err(AssetError::Unsupported("non-triangle primitives"));
                    }
                    if !excluded
                        && primitive.material().alpha_mode() != gltf::material::AlphaMode::Opaque
                    {
                        return Err(AssetError::Unsupported("nonopaque environment materials"));
                    }
                    let position_accessor = primitive
                        .get(&gltf::Semantic::Positions)
                        .ok_or(AssetError::Invalid("missing POSITION accessor".into()))?;
                    if position_accessor.data_type() != gltf::accessor::DataType::F32
                        || position_accessor.dimensions() != gltf::accessor::Dimensions::Vec3
                        || position_accessor.normalized()
                    {
                        return Err(AssetError::Unsupported(
                            "POSITION must be unnormalized float32 VEC3",
                        ));
                    }
                    processed_vertices = processed_vertices
                        .checked_add(position_accessor.count())
                        .ok_or(AssetError::Bounds)?;
                    let count = primitive
                        .indices()
                        .map_or(position_accessor.count(), |a| a.count());
                    processed_triangles = processed_triangles
                        .checked_add(count / 3)
                        .ok_or(AssetError::Bounds)?;
                    if count % 3 != 0
                        || processed_vertices > MAX_ACCESSOR_ITEMS
                        || processed_triangles > MAX_TRIANGLES
                    {
                        return Err(AssetError::Bounds);
                    }
                    let reader = primitive.reader(|_| Some(blob));
                    let positions = reader
                        .read_positions()
                        .ok_or(AssetError::Invalid("missing float32 POSITION data".into()))?
                        .map(|p| transform_point(&transform, p.map(f64::from)))
                        .collect::<Result<Vec<_>, _>>()?;
                    let indices = if primitive.indices().is_some() {
                        reader
                            .read_indices()
                            .ok_or(AssetError::Invalid("invalid index accessor".into()))?
                            .into_u32()
                            .map(|i| i as usize)
                            .collect::<Vec<_>>()
                    } else {
                        (0..positions.len()).collect()
                    };
                    if indices.len() != count || indices.iter().any(|i| *i >= positions.len()) {
                        return Err(AssetError::Bounds);
                    }
                    if let Some(owner) = screen_owner {
                        let texcoords = reader
                            .read_tex_coords(0)
                            .ok_or(AssetError::Identity(
                                "tagged screen requires canonical TEXCOORD_0",
                            ))?
                            .into_f32()
                            .collect::<Vec<_>>();
                        if texcoords.len() != positions.len() {
                            return Err(AssetError::Identity("screen UV/POSITION counts differ"));
                        }
                        asset.tagged[owner].screen_vertices.extend(
                            positions
                                .iter()
                                .copied()
                                .zip(texcoords.into_iter().map(|uv| uv.map(f64::from))),
                        );
                    }
                    if !excluded {
                        for indices in indices.as_chunks::<3>().0 {
                            let triangle = [indices[0], indices[1], indices[2]]
                                .map(|i| Vector3::from(positions[i]));
                            let area = (triangle[1] - triangle[0])
                                .cross(&(triangle[2] - triangle[0]))
                                .norm_squared();
                            if !area.is_finite() || area <= 1e-24 {
                                return Err(AssetError::Invalid(
                                    "degenerate environment triangle".into(),
                                ));
                            }
                            asset.triangles.push(triangle);
                        }
                    }
                }
            }
            for child in node.children() {
                stack.push((child, transform, excluded, screen_owner));
            }
        }
        if let Some(scene) = &asset.embedded_scene {
            asset.validate_scene(scene)?;
        }
        Ok(asset)
    }

    /// Validates the asset's metadata against the authoritative calibration labels.
    ///
    /// # Errors
    ///
    /// Returns an error when embedded calibration or tagged geometry differs from scene.
    pub fn validate_scene(&self, scene: &SceneDescription) -> Result<(), AssetError> {
        if let Some(embedded) = &self.embedded_scene
            && (embedded.cameras != scene.cameras
                || embedded.screens.len() != scene.screens.len()
                || !embedded.screens.iter().zip(&scene.screens).all(|(a, b)| {
                    a.id == b.id && a.marker_ids == b.marker_ids && a.calibration == b.calibration
                }))
        {
            return Err(AssetError::Identity(
                "embedded screen/camera calibration differs",
            ));
        }
        let mut identities = std::collections::HashSet::new();
        for tagged in &self.tagged {
            match tagged.kind {
                NodeKind::Screen => {
                    let id = tagged
                        .extras
                        .get("screen_id")
                        .and_then(Value::as_u64)
                        .ok_or(AssetError::Identity("screen missing screen_id"))?;
                    let screen = scene
                        .screens
                        .iter()
                        .find(|s| u64::from(s.id.get()) == id)
                        .ok_or(AssetError::Identity("unknown screen_id"))?;
                    if !identities.insert(format!("screen:{id}")) {
                        return Err(AssetError::Identity("duplicate screen_id"));
                    }
                    let geometry = screen.geometry().map_err(|_invalid_screen| {
                        AssetError::Identity("invalid canonical screen")
                    })?;
                    let mut corners = [false; 4];
                    for (point, uv) in &tagged.screen_vertices {
                        let expected = geometry.point_at_uv(*uv).map_err(|_invalid_uv| {
                            AssetError::Identity("screen UV outside canonical [0,1]")
                        })?;
                        if (Vector3::from(*point) - Vector3::from(expected)).norm() > 1e-4 {
                            return Err(AssetError::Identity(
                                "screen mesh/UV differs from calibrated surface",
                            ));
                        }
                        for (present, corner) in
                            corners
                                .iter_mut()
                                .zip([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]])
                        {
                            *present |= (uv[0] - corner[0]).abs() < 1e-6
                                && (uv[1] - corner[1]).abs() < 1e-6;
                        }
                    }
                    if !corners.into_iter().all(|present| present) {
                        return Err(AssetError::Identity(
                            "screen mesh missing canonical UV corners",
                        ));
                    }
                }
                NodeKind::Marker => {
                    let id = tagged
                        .extras
                        .get("marker_id")
                        .and_then(Value::as_str)
                        .ok_or(AssetError::Identity("marker missing marker_id"))?;
                    let screen_id = tagged.extras.get("screen_id").and_then(Value::as_u64);
                    let screen = scene
                        .screens
                        .iter()
                        .find(|s| {
                            Some(s.id.get().into()) == screen_id
                                && s.marker_ids.iter().any(|marker| marker == id)
                        })
                        .ok_or(AssetError::Identity("unknown marker/screen identity"))?;
                    let index = screen
                        .marker_ids
                        .iter()
                        .position(|marker| marker == id)
                        .ok_or(AssetError::Identity("missing canonical marker"))?;
                    let world = screen
                        .geometry()
                        .map_err(|_invalid_calibration| {
                            AssetError::Identity("invalid canonical calibration")
                        })?
                        .marker_world(index)
                        .ok_or(AssetError::Identity("missing canonical marker"))?;
                    if !identities.insert(format!("marker:{id}"))
                        || (Vector3::from(world) - Vector3::from(tagged.origin_world_m)).norm()
                            > 1e-4
                    {
                        return Err(AssetError::Identity(
                            "duplicate or displaced canonical marker",
                        ));
                    }
                }
                NodeKind::Camera => {
                    let id = tagged
                        .extras
                        .get("camera_id")
                        .and_then(Value::as_str)
                        .ok_or(AssetError::Identity("camera missing camera_id"))?;
                    if !scene.cameras.iter().any(|camera| camera.id == id)
                        || !identities.insert(format!("camera:{id}"))
                    {
                        return Err(AssetError::Identity("unknown or duplicate camera_id"));
                    }
                }
            }
        }
        Ok(())
    }

    /// True when an opaque environment triangle lies strictly before endpoint.
    pub fn occludes_segment(&self, origin_world_m: [f64; 3], endpoint_world_m: [f64; 3]) -> bool {
        let origin = Vector3::from(origin_world_m);
        let delta = Vector3::from(endpoint_world_m) - origin;
        let distance = delta.norm();
        if !distance.is_finite() || distance <= 1e-6 {
            return false;
        }
        let direction = delta / distance;
        self.triangles.iter().any(|[a, b, c]| {
            triangle_hit(origin, direction, *a, *b, *c)
                .is_some_and(|(hit, _)| hit < distance - 1e-6)
        })
    }
}

fn transform_point(transform: &Matrix4<f64>, point: [f64; 3]) -> Result<[f64; 3], AssetError> {
    let p = transform * Vector4::new(point[0], point[1], point[2], 1.0);
    let world = [p.x, -p.z, p.y];
    if world.iter().all(|v| v.is_finite()) {
        Ok(world)
    } else {
        Err(AssetError::Invalid("nonfinite mesh position".into()))
    }
}

#[cfg(test)]
mod tests;
