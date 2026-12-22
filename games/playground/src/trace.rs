//! The ray-traced renderer. It draws over the rasterized frame, so the game still runs on a GPU
//! that has no ray tracing.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::Core3d;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics as _;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::binding_types::{texture_storage_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedComputePipelineId,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineCache, ShaderStages, ShaderType,
    StorageTextureAccess, TextureFormat, UniformBuffer,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{RenderApp, RenderStartup, init_gpu_resource};
use bevy::solari::SolariPlugins;
use bevy::solari::scene::{RaytracingSceneBindings, RaytracingScenePlugin};

use crate::optics::WATER_Y;

/// Direction to the sun, not normalized. It is on the player's side of the scene, so the faces
/// they see are lit.
pub(crate) const SUN: Vec3 = Vec3::new(-0.8, 0.5, 0.38);

/// True if this GPU can trace rays.
#[derive(Resource, Clone, Copy)]
pub(crate) struct Supported(pub(crate) bool);

#[derive(Resource, Clone, ExtractResource, ShaderType)]
#[extract_app(RenderApp)]
pub(crate) struct Frame {
    sun: Vec3,
    pub(crate) time: f32,
    water_y: f32,
    pub(crate) samples: u32,
    pub(crate) wipe: f32,
    pub(crate) waves: f32,
    pub(crate) ripples: [Vec4; 16],
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            sun: SUN.normalize(),
            time: 0.0,
            water_y: WATER_Y,
            samples: 2,
            wipe: 1.0,
            waves: 1.0,
            ripples: [Vec4::ZERO; 16],
        }
    }
}

impl Frame {
    /// Starts a ripple, replacing the oldest.
    pub(crate) fn splash(&mut self, at: Vec3, strength: f32) {
        self.ripples.rotate_right(1);
        self.ripples[0] = Vec4::new(at.x, at.z, 0.0, strength);
    }
}

pub(crate) struct TracePlugin;

impl Plugin for TracePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "trace.wesl");
        app.init_resource::<Frame>().add_plugins((
            RaytracingScenePlugin,
            ExtractResourcePlugin::<Frame>::default(),
        ));
    }

    fn finish(&self, app: &mut App) {
        let render = app.sub_app_mut(RenderApp);
        let supported = render
            .world()
            .resource::<RenderDevice>()
            .features()
            .contains(SolariPlugins::required_wgpu_features());
        if supported {
            render
                .add_systems(
                    RenderStartup,
                    init.after(init_gpu_resource::<RaytracingSceneBindings>),
                )
                .add_systems(
                    Core3d,
                    draw.after(main_opaque_pass_3d)
                        .before(main_transparent_pass_3d),
                );
        }
        app.insert_resource(Supported(supported));
    }
}

#[derive(Resource)]
struct Pipeline {
    layout: BindGroupLayoutDescriptor,
    id: CachedComputePipelineId,
}

fn init(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    scene: Res<RaytracingSceneBindings>,
    assets: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "trace_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer::<Frame>(false),
            ),
        ),
    );
    let id = cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("trace".into()),
        layout: vec![scene.bind_group_layout.clone(), layout.clone()],
        shader: load_embedded_asset!(assets.as_ref(), "trace.wesl"),
        ..default()
    });
    commands.insert_resource(Pipeline { layout, id });
}

fn draw(
    view: ViewQuery<(&ExtractedCamera, &ViewTarget, &ViewUniformOffset)>,
    pipeline: Option<Res<Pipeline>>,
    frame: Res<Frame>,
    cache: Res<PipelineCache>,
    scene: Res<RaytracingSceneBindings>,
    views: Res<ViewUniforms>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut context: RenderContext,
) {
    let (camera, target, offset) = view.into_inner();
    let Some(ready) = pipeline.filter(|_| frame.wipe > 0.0) else {
        return;
    };
    let (Some(pipeline), Some(scene), Some(size), Some(views)) = (
        cache.get_compute_pipeline(ready.id),
        &scene.bind_group,
        camera.physical_viewport_size,
        views.uniforms.binding(),
    ) else {
        return;
    };
    let mut uniform = UniformBuffer::from(frame.clone());
    uniform.write_buffer(&device, &queue);
    let Some(uniform) = uniform.binding() else {
        return;
    };
    let group = device.create_bind_group(
        "trace",
        &cache.get_bind_group_layout(&ready.layout),
        &BindGroupEntries::sequential((
            target.get_unsampled_color_attachment().view,
            views,
            uniform,
        )),
    );
    let diagnostics = context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = context
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor {
            label: Some("trace"),
            timestamp_writes: None,
        });
    let span = diagnostics.pass_span(&mut pass, "trace");
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, scene, &[]);
    pass.set_bind_group(1, &group, &[offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    span.end(&mut pass);
}
