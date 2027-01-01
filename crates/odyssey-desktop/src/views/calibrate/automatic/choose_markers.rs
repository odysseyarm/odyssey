//! Choosing the markers among the lights in photos from this computer, or only confirming them if
//! there are no others. The page on the phone has its own.

use std::sync::Arc;

use gpui::{
    AnyElement, Div, ElementId, Entity, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement, RenderImage, SharedString, StatefulInteractiveElement, Styled, StyledImage as _,
    TestSupportExt as _, div, img, px, relative,
};
use odyssey_phone_capture::{Lights, MARKERS};

use super::ui::{act, amber_alert, step_page, working_row};
use super::upright::Upright;
use super::wizard::{Files, Phone, Wizard};
use super::worker::encode_rgb;
use crate::components::ui::{ButtonKind, button, focus_ring};
use crate::components::wizard::overlay_image;
use crate::theme::{Palette, RADIUS_LG};

/// The photo is shown as wide as the page, and parts of it enlarged.
const PHOTO_MAX_WIDTH: u32 = 1600;
/// Side of an enlarged part in pixels.
const TILE_PX: f32 = 112.0;
/// How much of the photo's longer side it shows.
const TILE_SHARE: f64 = 0.09;
const CIRCLE_PX: f32 = 30.0;

/// The lights to choose from, while the person does.
pub(super) struct Chooser {
    /// The part of the photo with the lights, upright.
    pub image: Arc<RenderImage>,
    width: u32,
    height: u32,
    /// Side of the part of the photo that a tile shows, in the photo's pixels.
    tile: f32,
    lights: Vec<Light>,
}

struct Light {
    /// In the pixels of the image.
    at: [f32; 2],
    is_marker: bool,
}

impl Chooser {
    pub(super) fn new(lights: &Lights) -> Self {
        let (width, height) = lights.photo.dimensions();
        let tile = (TILE_SHARE * f64::from(width.max(height))) as f32;
        let shown = Upright::new(
            &lights.photo,
            &lights.screen,
            lights.places.iter(),
            0.5 * TILE_SHARE,
        );
        let (image, width, height) = encode_rgb(&shown.image, PHOTO_MAX_WIDTH);
        let light = |(i, at): (usize, &[f64; 2])| Light {
            at: shown.at(at),
            is_marker: lights.chosen.contains(&i),
        };
        Self {
            image,
            width,
            height,
            tile,
            lights: lights.places.iter().enumerate().map(light).collect(),
        }
    }

    /// Whether there is nothing to choose, only to say whether these are the markers.
    pub(super) fn only_six(&self) -> bool {
        self.lights.len() == MARKERS
    }

    pub(super) fn toggle(&mut self, light: usize) {
        if self.only_six() {
            return;
        }
        if let Some(light) = self.lights.get_mut(light) {
            light.is_marker = !light.is_marker;
        }
    }

    fn chosen(&self) -> Vec<usize> {
        let lights = self.lights.iter().enumerate();
        lights
            .filter_map(|(i, light)| light.is_marker.then_some(i))
            .collect()
    }

    /// The six markers, once six are chosen.
    pub(super) fn markers(&self) -> Option<[usize; MARKERS]> {
        self.chosen().try_into().ok()
    }
}

pub(super) fn choose_markers(
    p: &Palette,
    wizard: &Entity<Wizard>,
    phone: &Phone,
    chooser: &Chooser,
) -> Div {
    let mut content: Vec<AnyElement> = Vec::new();
    if let Some(problem) = &phone.files_problem {
        content.push(amber_alert(p, problem.clone()));
    }
    let lights = || chooser.lights.iter().enumerate();
    let circles = lights().map(|(i, light)| circle(p, wizard, chooser, i, light));
    let photo = overlay_image(
        Some(Arc::clone(&chooser.image)),
        chooser.width,
        chooser.height,
        |_, _| (),
        circles.collect(),
    );
    content.push(photo.into_any_element());
    let tiles = lights().map(|(i, light)| tile(p, wizard, chooser, i, light));
    let tiles = div().flex().flex_wrap().gap_3().children(tiles);
    content.push(tiles.into_any_element());

    let chosen = chooser.chosen().len();
    let only_six = chooser.only_six();
    let label = match MARKERS.checked_sub(chosen) {
        Some(0) if only_six => "Yes, use these six".to_owned(),
        Some(0) => "Use these six".to_owned(),
        Some(missing) => format!("Select {missing} more"),
        None => format!("Unselect {}", chosen - MARKERS),
    };
    let done = if phone.files == Files::Checking {
        working_row(p, "Measuring…").into_any_element()
    } else {
        button("use-markers", label, ButtonKind::Primary, p)
            .disabled(chosen != MARKERS)
            .on_click(act(wizard, Wizard::use_markers))
            .into_any_element()
    };
    let (title, how, back) = if only_six {
        (
            "Are these the six markers?",
            "Check that every circle is on a marker.",
            "No, go back",
        )
    } else {
        (
            "Choose the six markers",
            "Select the six lights that are markers. If a marker isn't here, go back and add a photo where it is easier to see.",
            "Back",
        )
    };
    step_page(
        p,
        title,
        Some(how.into()),
        content,
        vec![
            button("back", back, ButtonKind::Secondary, p)
                .on_click(act(wizard, Wizard::leave_photos))
                .into_any_element(),
            done,
        ],
    )
}

/// The number of a light, for the photo and the tile below it.
fn number(i: usize) -> SharedString {
    (i + 1).to_string().into()
}

/// The parts that a light in the photo and its tile share: a click selects it, if there is a
/// choice.
fn light_box(
    id: ElementId,
    wizard: &Entity<Wizard>,
    chooser: &Chooser,
    i: usize,
) -> impl StatefulInteractiveElement + IntoElement + ParentElement + Styled + use<> {
    let is_marker = chooser.lights[i].is_marker;
    let light = div()
        .id(id)
        .test_support()
        .aria_label(SharedString::from(format!("Light {}", i + 1)));
    if chooser.only_six() {
        return light.role(gpui::Role::Image);
    }
    light
        .role(gpui::Role::CheckBox)
        .aria_toggled(if is_marker {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .cursor_pointer()
        .on_click(act(wizard, move |wizard, cx| wizard.toggle_light(i, cx)))
}

fn circle(
    p: &Palette,
    wizard: &Entity<Wizard>,
    chooser: &Chooser,
    i: usize,
    light: &Light,
) -> AnyElement {
    let [x, y] = light.at;
    // The photo can be of any color behind them.
    let (ink, on_ink) = if light.is_marker {
        (p.info, gpui::white())
    } else {
        (gpui::rgb(0x00ff_ffff), gpui::black())
    };
    let label = div()
        .absolute()
        .left_0()
        .w_full()
        .flex()
        .justify_center()
        .child(
            div()
                .px_1()
                .rounded_sm()
                .bg(ink)
                .text_color(on_ink)
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .child(number(i)),
        );
    // Away from the screen.
    let label = if y < chooser.height as f32 / 2.0 {
        label.bottom(px(CIRCLE_PX))
    } else {
        label.top(px(CIRCLE_PX))
    };
    light_box(("light-circle", i).into(), wizard, chooser, i)
        .absolute()
        .left(relative(x / chooser.width as f32))
        .top(relative(y / chooser.height as f32))
        .ml(px(-CIRCLE_PX / 2.0))
        .mt(px(-CIRCLE_PX / 2.0))
        .size(px(CIRCLE_PX))
        .rounded_full()
        .border_3()
        .border_color(ink)
        .child(label)
        .into_any_element()
}

/// The surroundings of a light, enlarged, to see whether it is on a marker.
fn tile(
    p: &Palette,
    wizard: &Entity<Wizard>,
    chooser: &Chooser,
    i: usize,
    light: &Light,
) -> AnyElement {
    let scale = TILE_PX / chooser.tile;
    let offset = light.at.map(|v| px(TILE_PX / 2.0 - v * scale));
    let border = if light.is_marker { p.info } else { p.line };
    let mut tile = light_box(("light", i).into(), wizard, chooser, i);
    // The circle in the photo does the same, so only the tile takes the keyboard.
    if !chooser.only_six() {
        tile = tile
            .tab_index(0)
            .focus_visible(|tile| focus_ring(tile.bg(p.surface_hover), p.canvas, p));
    }
    tile.flex()
        .flex_col()
        .items_center()
        .gap_1()
        .p_1()
        .rounded(px(RADIUS_LG))
        .border_3()
        .border_color(border)
        .child(
            div()
                .relative()
                .size(px(TILE_PX))
                .overflow_hidden()
                .bg(gpui::black())
                .child(
                    img(Arc::clone(&chooser.image))
                        .absolute()
                        .left(offset[0])
                        .top(offset[1])
                        .w(px(chooser.width as f32 * scale))
                        .h(px(chooser.height as f32 * scale))
                        .object_fit(ObjectFit::Fill),
                ),
        )
        .child(div().text_base().text_color(p.fg_strong).child(number(i)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use image::RgbImage;

    use super::*;

    const SCREEN: [[f64; 2]; 4] = [
        [100.0, 110.0],
        [450.0, 110.0],
        [450.0, 300.0],
        [100.0, 300.0],
    ];

    #[test]
    fn takes_exactly_six() {
        let places: Vec<[f64; 2]> = (0..8)
            .map(|i| [100.0 + 50.0 * f64::from(i), 90.0])
            .collect();
        let mut chooser = Chooser::new(&Lights {
            photo: Arc::new(RgbImage::new(600, 400)),
            screen: SCREEN,
            places,
            chosen: vec![0, 1, 2, 3, 4],
            choose: true,
        });
        assert_eq!(chooser.markers(), None);
        chooser.toggle(7);
        assert_eq!(chooser.markers(), Some([0, 1, 2, 3, 4, 7]));
        chooser.toggle(6);
        assert_eq!(chooser.markers(), None);
        chooser.toggle(0);
        assert_eq!(chooser.markers(), Some([1, 2, 3, 4, 6, 7]));
        // A light that isn't there.
        chooser.toggle(8);
        assert!(chooser.markers().is_some());
        // The photo is cut down to what the tiles show.
        assert_eq!((chooser.width, chooser.height), (404, 54));
        assert_eq!(chooser.lights[0].at, [27.0, 27.0]);
    }

    #[test]
    fn six_lights_are_only_confirmed() {
        let mut chooser = Chooser::new(&Lights {
            photo: Arc::new(RgbImage::new(600, 400)),
            screen: SCREEN,
            places: vec![[100.0, 90.0]; MARKERS],
            chosen: (0..MARKERS).collect(),
            choose: true,
        });
        chooser.toggle(0);
        assert_eq!(chooser.markers(), Some([0, 1, 2, 3, 4, 5]));
    }
}
