use serde::Serialize;

/// Where the tracker aimed, one row of the saved CSV file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct TestFrame {
    pub fv_aimpoint_x: f32,
    pub fv_aimpoint_y: f32,
    pub opposite_cant: f32,
    pub position_x: f32,
    pub position_y: f32,
    pub position_z: f32,
}
