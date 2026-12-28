#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ScreenInfo {
    pub id: odyssey_common::ScreenId,
    pub bounds: [nalgebra::Vector2<f32>; 4],
}
