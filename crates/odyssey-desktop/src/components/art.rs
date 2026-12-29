//! Pictures of the devices, drawn from their real shapes.

pub(in crate::components) mod devices;
pub(in crate::components) mod mesh;
pub(in crate::components) mod render;
pub(in crate::components) mod view;

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Global, IntoElement, ParentElement as _, RenderImage, RenderOnce, Rgba,
    Styled as _, Window, div, img, px,
};
use image::{Frame, RgbaImage};

use self::render::{Color, Inks, Pixel, render};
use self::view::{View, fitted};
use crate::theme::ART;

/// A device that has a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Device {
    Tracker,
    Dongle,
    MarkerBoard,
}

fn color(Rgba { r, g, b, .. }: Rgba) -> Color {
    [r, g, b]
}

fn inks() -> Inks {
    Inks {
        background: None,
        outline: [0.03; 3],
        line: 0.8,
        rim: 0.7,
        sheen: 0.2,
        slide: color(ART.slide),
        frame: color(ART.frame),
        grip: color(ART.grip),
        recess: [0.05, 0.048, 0.047],
        tracker: [0.19, 0.181, 0.176],
        screw: [0.36, 0.34, 0.33],
        glass: color(ART.glass),
        sight_line: [1.0; 3],
        measure: [1.0; 3],
    }
}

impl Device {
    /// Paints the device on a clear background. `density` is pixels to each unit of `size`.
    fn paint(self, size: [f32; 2], density: f32, samples: usize) -> Vec<Pixel> {
        const GREEN: Color = [0.29, 0.85, 0.45];
        const BLUE: Color = [0.42, 0.71, 1.0];
        let (parts, yaw, pitch) = match self {
            Self::Tracker => (devices::ats([0.0; 2], 0.0), 2.35, 0.3),
            Self::Dongle => (devices::dongle(BLUE), 2.2, 0.62),
            Self::MarkerBoard => (devices::marker_board(GREEN), 3.5, 0.72),
        };
        let camera = fitted(&parts, View { yaw, pitch }, size, 4.0);
        render(&parts, &camera, &inks(), size, density, samples)
    }
}

/// The pictures painted so far, by their device and size in pixels. `None` while it is painted.
#[derive(Default)]
struct Painted(HashMap<(Device, [u32; 2]), Option<Arc<RenderImage>>>);

impl Global for Painted {}

/// The picture of a device. It is painted once in the background, and its place stays empty until
/// then.
#[derive(IntoElement)]
pub(crate) struct Picture {
    device: Device,
    size: [f32; 2],
    dimmed: bool,
}

/// A picture `width` pixels wide.
pub(crate) const fn picture(device: Device, width: f32) -> Picture {
    Picture {
        device,
        size: [width, width * 0.72],
        dimmed: false,
    }
}

impl Picture {
    /// For a device that is turned off.
    pub(crate) const fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }
}

impl RenderOnce for Picture {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            device,
            size,
            dimmed,
        } = self;
        let density = window.scale_factor();
        let key = (device, size.map(|side| (side * density).round() as u32));
        let painted = cx.default_global::<Painted>().0.get(&key).cloned();
        if painted.is_none() {
            cx.global_mut::<Painted>().0.insert(key, None);
            let painting = cx.background_spawn(async move {
                packed(&device.paint(size, density, 3), size, density)
            });
            cx.spawn(async move |cx| {
                let image = painting.await;
                cx.update(|cx| {
                    cx.global_mut::<Painted>().0.insert(key, Some(image));
                    cx.refresh_windows();
                });
            })
            .detach();
        }
        div()
            .flex_none()
            .w(px(size[0]))
            .h(px(size[1]))
            .opacity(if dimmed { 0.35 } else { 1.0 })
            .children(painted.flatten().map(|image| img(image).size_full()))
    }
}

/// Packs a picture for GPUI, which wants blue first.
pub(in crate::components) fn packed(
    pixels: &[Pixel],
    size: [f32; 2],
    density: f32,
) -> Arc<RenderImage> {
    let [width, height] = size.map(|side| (side * density).round() as u32);
    let bytes = pixels
        .iter()
        .flat_map(|[r, g, b, cover]| {
            [b, g, r, cover].map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8)
        })
        .collect();
    let picture = RgbaImage::from_raw(width, height, bytes).expect("a byte for each part");
    Arc::new(RenderImage::new([Frame::new(picture)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "writes the pictures to look at"]
    fn save_pictures() {
        let folder = std::env::var("ODYSSEY_ART").expect("a folder to write to");
        for device in [Device::Tracker, Device::Dongle, Device::MarkerBoard] {
            let bytes = device
                .paint([300.0, 220.0], 2.0, 3)
                .into_iter()
                .flat_map(|pixel| pixel.map(|part| (part.clamp(0.0, 1.0) * 255.0) as u8))
                .collect();
            RgbaImage::from_raw(600, 440, bytes)
                .expect("a byte for each part")
                .save(format!("{folder}/{device:?}.png"))
                .expect("the folder exists");
        }
    }
}
