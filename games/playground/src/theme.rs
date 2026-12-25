//! The dark roles of `docs/design/tokens.css`, plus sizes for reading from across a room.
//! `docs/design/games.md` explains the game rules.

use bevy::prelude::*;

const fn rgb(hex: u32) -> Color {
    Color::srgb(
        (hex >> 16 & 0xff) as f32 / 255.0,
        (hex >> 8 & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    )
}

/// `canvas` behind text over the scene.
pub(crate) const BACKING: Color = Color::srgba(39.0 / 255.0, 37.0 / 255.0, 37.0 / 255.0, 0.8);
/// `canvas` behind menus.
pub(crate) const MENU: Color = Color::srgba(39.0 / 255.0, 37.0 / 255.0, 37.0 / 255.0, 0.96);
pub(crate) const SURFACE_ALT: Color = rgb(0x1f_1d1d);
pub(crate) const LINE_STRONG: Color = rgb(0x5f_5957);
pub(crate) const FG_STRONG: Color = rgb(0xff_ffff);
pub(crate) const FG: Color = rgb(0xe5_e0df);
pub(crate) const FG_MUTED: Color = rgb(0xb5_b0af);
pub(crate) const FG_FAINT: Color = rgb(0x85_7f7e);
pub(crate) const ACCENT: Color = rgb(0xff_a44f);
pub(crate) const ACCENT_STRONG: Color = rgb(0xff_b36b);
pub(crate) const ON_ACCENT: Color = rgb(0x11_1111);
pub(crate) const SUCCESS_INK: Color = rgb(0x4a_c26b);
pub(crate) const DANGER_INK: Color = rgb(0xff_7b72);
pub(crate) const WARNING_INK: Color = rgb(0xfb_bf24);

/// The first player is orange. The rest take the data series colors.
pub(crate) const PLAYERS: [Color; 4] = [ACCENT, rgb(0x6c_b6ff), rgb(0x4a_c26b), rgb(0xff_7b72)];
/// A mouse that plays next to trackers.
pub(crate) const MOUSE: Color = FG_STRONG;

/// Text sizes in percent of the screen height.
pub(crate) const CAPTION: f32 = 2.4;
pub(crate) const BODY: f32 = 3.0;
pub(crate) const TITLE: f32 = 7.0;
pub(crate) const HERO: f32 = 14.0;

/// Buttons are shot from across the room, so they are far larger than a mouse needs.
pub(crate) const BUTTON_HEIGHT: f32 = 9.0;
pub(crate) const STEPPER: f32 = 7.0;

#[derive(Resource)]
pub(crate) struct Fonts {
    pub(crate) regular: Handle<Font>,
    pub(crate) semibold: Handle<Font>,
    pub(crate) bold: Handle<Font>,
}

impl FromWorld for Fonts {
    fn from_world(world: &mut World) -> Self {
        let mut fonts = world.resource_mut::<Assets<Font>>();
        let mut add = |bytes: &[u8]| fonts.add(Font::from_bytes(bytes.to_vec()));
        let regular = add(include_bytes!(
            "../../../crates/odyssey-desktop/fonts/Inter-Regular.ttf"
        ));
        let semibold = include_bytes!("../../../crates/odyssey-desktop/fonts/Inter-SemiBold.ttf");
        let bold = add(include_bytes!(
            "../../../crates/odyssey-desktop/fonts/Inter-Bold.ttf"
        ));
        // Text that names no font is invisible without this, because Bevy's own font is left out.
        fonts
            .insert(AssetId::default(), Font::from_bytes(semibold.to_vec()))
            .expect("the default font has a fixed ID");
        Self {
            regular,
            semibold: Handle::default(),
            bold,
        }
    }
}
