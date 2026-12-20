//! Draws the tracking view: each camera's markers inside the sensor border, turned by the
//! gravity angle, from a snapshot of the shared tracking state.

use std::f64::consts::PI;
use std::sync::Arc;

use arrayvec::ArrayVec;
use eframe::egui::{self, Color32, Painter, Rect, Stroke};
use nalgebra::{Isometry3, Point2, Rotation2, Scale2, Transform2, Translation2, Vector2, Vector3};
use odyssey_protocol::SpotsReport;
use parking_lot::Mutex;

use crate::Marker;
use crate::custom_shapes::{
    draw_crosshair_rotated, draw_diamond, draw_rect, draw_square, draw_text, to_pos,
};
use crate::mot_runner::MotRunner;

/// Canvas background, dark so it blends with the egui dark theme.
const BACKGROUND: Color32 = Color32::from_gray(20);
/// Neutral line colour for outlines, light enough to read on [`BACKGROUND`].
const OUTLINE: Color32 = Color32::from_gray(200);

/// Copies only display data under the acquisition lock. Text layout and paint
/// generation must not hold up device packets at the display's refresh rate.
struct CanvasState {
    gravity_angle: f64,
    screen_id: u8,
    legacy_markers: bool,
    nf_markers2: ArrayVec<Marker, 16>,
    wf_markers2: ArrayVec<Marker, 16>,
    wf_reproj: ArrayVec<Point2<f32>, 16>,
    spots_report: Option<SpotsReport>,
    focal: Vector2<f32>,
    pose: Isometry3<f32>,
    screen: Option<odyssey_common::ScreenCalibration<f32>>,
}

impl CanvasState {
    fn snapshot(runner: &MotRunner) -> Self {
        let state = &runner.state;
        let gravity = state.orientation.inverse_transform_vector(&Vector3::z());
        Self {
            gravity_angle: f64::atan2(f64::from(-gravity.z), f64::from(-gravity.x)) + PI / 2.,
            screen_id: state.fv_state.screen_id,
            legacy_markers: state.legacy_markers,
            nf_markers2: state.nf_markers2.clone(),
            wf_markers2: state.wf_markers2.clone(),
            wf_reproj: state.wf_reproj.clone(),
            spots_report: runner.spots_report.clone(),
            focal: Vector2::new(
                runner.general_config.camera_model_nf.p.m11,
                runner.general_config.camera_model_nf.p.m22,
            ),
            pose: Isometry3::from_parts(
                state.fv_state.filter.position.into(),
                state.fv_state.filter.orientation,
            ),
            screen: runner
                .screen_calibrations
                .iter()
                .find(|(id, _)| *id == state.fv_state.screen_id)
                .map(|(_, calibration)| calibration.clone()),
        }
    }
}

/// Fills the available space of `ui` with the tracking visualisation.
pub(crate) fn show(ui: &mut egui::Ui, runner: &Arc<Mutex<MotRunner>>) {
    let size = ui.available_size();
    let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
    painter.rect_filled(response.rect, 0.0, BACKGROUND);
    draw(&painter, response.rect, runner);
}

fn draw(painter: &Painter, rect: Rect, runner: &Arc<Mutex<MotRunner>>) {
    let awidth = f64::from(rect.width());
    let aheight = f64::from(rect.height());
    let center = rect.center();
    let draw_size = (awidth.min(aheight).powi(2) / 2.0).sqrt();
    let stroke1 = Stroke::new(1., OUTLINE);
    let stroke2 = Stroke::new(2., OUTLINE);
    let painter = &painter.with_clip_rect(rect);

    let state = CanvasState::snapshot(&runner.lock());
    let gravity_angle = state.gravity_angle;

    let center_tf = Translation2::new(f64::from(center.x), f64::from(center.y)).to_homogeneous();

    // Current reports come from the 320x240 PAG7665QN, so their border is 4:3
    // instead of the legacy square.
    let spots_tf = Transform2::from_matrix_unchecked(
        center_tf
            * Rotation2::new(-gravity_angle).to_homogeneous()
            * Scale2::new(draw_size, draw_size).to_homogeneous(),
    );
    if state.legacy_markers {
        draw_square(painter, spots_tf, stroke1);
    } else {
        draw_rect(painter, 0.5, 0.375, spots_tf, stroke1);
    }

    // Green line representing the up direction relative to the vision module.
    let angle = -gravity_angle - PI / 2.;
    let tip = to_pos(Point2::new(
        f64::from(center.x) + 50.0 * angle.cos(),
        f64::from(center.y) + 50.0 * angle.sin(),
    ));
    painter.line_segment([center, tip], Stroke::new(2., Color32::from_rgb(0, 255, 0)));

    let draw_tf = Transform2::from_matrix_unchecked(
        center_tf * Scale2::new(draw_size, draw_size).to_homogeneous(),
    );

    draw_text(
        painter,
        rect.min + egui::vec2(20.0, 20.0),
        &format!("screen_id = {}", state.screen_id),
    );

    let gravity_rot = Rotation2::new(-gravity_angle);

    draw_text(
        painter,
        rect.min + egui::vec2(20.0, 40.0),
        &format!("gravity_angle = {:.3}", gravity_angle.to_degrees()),
    );
    let pointer = painter
        .ctx()
        .pointer_hover_pos()
        .filter(|p| rect.contains(*p));
    draw_markers(painter, &state, draw_tf, gravity_rot, pointer);

    if let Some(report) = &state.spots_report {
        draw_text(
            painter,
            rect.min + egui::vec2(20.0, 60.0),
            &format!(
                "Exposure: {:.1} ms   Gain: {} ({}×)",
                f32::from(report.exposure) / 10.0,
                report.gain,
                u16::from(report.gain) * 4
            ),
        );
        draw_text(
            painter,
            rect.min + egui::vec2(20.0, 80.0),
            "Blue box: spot area   Yellow circle: round spot",
        );
        let mut hovered = None;
        let mut distance = 10.0;
        for spot in report.spots.iter() {
            let (x, y, half_side) = spot_geometry(spot.x, spot.y, spot.area);
            let transform = spots_tf * Translation2::new(x, y);
            let position = to_pos(transform * Point2::origin());
            if let Some(p) = pointer {
                let d = p.distance(position);
                if d < distance {
                    distance = d;
                    hovered = Some((position, spot));
                }
            }
            let stroke = Stroke::new(1.5, Color32::from_rgb(80, 220, 255));
            draw_rect(painter, half_side, half_side, transform, stroke);
            if spot.is_circle {
                painter.circle_stroke(
                    position,
                    (half_side * draw_size) as f32,
                    Stroke::new(1.5, Color32::from_rgb(255, 210, 90)),
                );
            }
        }
        if let Some((position, spot)) = hovered {
            draw_text(
                painter,
                position + egui::vec2(12.0, -24.0),
                &format!(
                    "x={:.1} y={:.1}   {} px²   Mean: {}   {}",
                    f32::from(spot.x) / 64.0,
                    f32::from(spot.y) / 64.0,
                    spot.area,
                    spot.avg,
                    if spot.is_circle { "Round" } else { "Not round" },
                ),
            );
        }
    } else {
        draw_text(
            painter,
            rect.min + egui::vec2(20.0, 60.0),
            "No spot reports · requires spot-capable tracker firmware",
        );
    }

    draw_diamond(painter, center, 8.0, 8.0, stroke2);
}

fn spot_geometry(x: u16, y: u16, area: u32) -> (f64, f64, f64) {
    let side = f64::from(area).sqrt();
    (
        f64::from(x) / 64. / 320. - 0.5,
        f64::from(y) / 64. / 320. - 0.375,
        side / 640.,
    )
}

/// Colour for a marker by its pattern id. Ids below `known` cycle red/green/blue,
/// others are magenta.
fn pattern_color(pattern_id: Option<u8>, known: u8, unmatched: Color32) -> Color32 {
    match pattern_id {
        Some(id) if id < known => match id % 3 {
            0 => Color32::from_rgb(255, 0, 0),
            1 => Color32::from_rgb(0, 255, 0),
            _ => Color32::from_rgb(0, 0, 255),
        },
        Some(_) => Color32::from_rgb(255, 0, 255),
        None => unmatched,
    }
}

fn draw_markers(
    painter: &Painter,
    state: &CanvasState,
    draw_tf: Transform2<f64>,
    gravity_rot: Rotation2<f64>,
    pointer: Option<egui::Pos2>,
) {
    // WF rays have already been rotated into the NF camera's coordinates, so
    // both use the NF focal length. The current 4:3 box keeps the same scale on
    // each axis: 15359 / 20479 is its displayed 0.75 height-to-width ratio.
    let sensor_width = if state.legacy_markers {
        4095.0
    } else {
        20479.0
    };
    let normalized_scale = Scale2::new(state.focal.x / sensor_width, state.focal.y / sensor_width);

    let thin = |color| Stroke::new(1., color);

    let pointer = pointer.filter(|_| state.spots_report.is_none());
    let mut distance = 10.0;
    let mut hovered = None;
    for marker in &state.nf_markers2 {
        let p = normalized_scale * marker.normalized;
        if !p.coords.iter().all(|coordinate| coordinate.is_finite()) {
            continue;
        }
        let p = gravity_rot * p.cast();
        let position = to_pos(draw_tf * p);
        painter.circle_filled(position, 2.5, pattern_color(marker.pattern_id, 9, OUTLINE));
        if let Some(p) = pointer {
            let d = p.distance(position);
            if d < distance {
                distance = d;
                hovered = Some((position, "nf", marker.normalized));
            }
        }
    }

    for marker in &state.wf_markers2 {
        let p = normalized_scale * marker.normalized;
        if !p.coords.iter().all(|coordinate| coordinate.is_finite()) {
            continue;
        }
        let p = gravity_rot * p.cast();
        let position = to_pos(draw_tf * p);
        draw_crosshair_rotated(
            painter,
            position,
            5.0,
            thin(pattern_color(
                marker.pattern_id,
                6,
                Color32::from_rgb(255, 0, 0),
            )),
        );
        if let Some(p) = pointer {
            let d = p.distance(position);
            if d < distance {
                distance = d;
                hovered = Some((position, "wf", marker.normalized));
            }
        }
    }
    if let Some((position, camera, point)) = hovered {
        draw_text(
            painter,
            position + egui::vec2(12.0, -24.0),
            &format!("{camera}: x={:.2} y={:.2}", point.x, point.y),
        );
    }

    // Projects a camera-space point into the canvas through the near field intrinsics.
    let project = |point: nalgebra::Point3<f32>| {
        if point.z <= 0.0 || !point.coords.iter().all(|coordinate| coordinate.is_finite()) {
            return None;
        }
        let point = normalized_scale * Point2::new(point.x / point.z, point.y / point.z);
        Some(to_pos(draw_tf * (gravity_rot * point.cast())))
    };

    if let Some(screen_calibration) = &state.screen {
        for point in screen_calibration.object_points {
            let Some(p) = project(state.pose.cast().inverse_transform_point(&point)) else {
                continue;
            };
            draw_crosshair_rotated(painter, p, 20., thin(Color32::from_rgb(0, 176, 107)));
        }
    }
    let pnp_iso = odyssey_cv::telemetry::pnp_solutions().get_last();
    if let Some(pnp_iso) = pnp_iso
        && let Some(screen_calibration) = &state.screen
    {
        for point in screen_calibration.object_points {
            let Some(p) = project(pnp_iso.cast().transform_point(&point)) else {
                continue;
            };
            draw_crosshair_rotated(painter, p, 20., thin(Color32::from_gray(77)));
        }
    }
    for p in &state.wf_reproj {
        let p = normalized_scale * p;
        if !p.coords.iter().all(|coordinate| coordinate.is_finite()) {
            continue;
        }
        let p = to_pos(draw_tf * (gravity_rot * p.cast()));
        draw_crosshair_rotated(
            painter,
            p,
            20.,
            Stroke::new(2., Color32::from_rgb(160, 32, 240)),
        );
    }
}

#[cfg(test)]
mod spots_geometry_tests {
    use super::spot_geometry;

    #[test]
    fn maps_fixed_point_center_and_area_to_sensor_units() {
        assert_eq!(spot_geometry(10_240, 7_680, 400), (0.0, 0.0, 0.03125));
    }
}
