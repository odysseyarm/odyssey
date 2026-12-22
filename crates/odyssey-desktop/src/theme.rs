//! The brand palette from `docs/design/tokens.css`, for GPUI views.
//!
//! The token file stays the source of truth. The values below mirror it and
//! must change with it. The palette follows the system appearance, like the
//! stylesheet's `prefers-color-scheme` rule.

use std::borrow::Cow;

use gpui::{App, Global, Rgba, WindowAppearance};

pub(crate) fn load_ui_font(cx: &mut App) {
    // Static faces let GPUI select each weight without variable-axis support.
    // Inter 4.1: https://github.com/rsms/inter/releases/tag/v4.1
    let faces: [&[u8]; 5] = [
        include_bytes!("../fonts/Inter-Regular.ttf"),
        include_bytes!("../fonts/Inter-Medium.ttf"),
        include_bytes!("../fonts/Inter-SemiBold.ttf"),
        include_bytes!("../fonts/Inter-Bold.ttf"),
        include_bytes!("../fonts/Inter-Italic.ttf"),
    ];
    match cx
        .text_system()
        .add_fonts(faces.into_iter().map(Cow::Borrowed).collect())
    {
        Ok(()) => gpui::component::Theme::update(cx, |theme| {
            theme.font_family = "Inter".into();
        }),
        Err(error) => tracing::warn!("Could not load bundled Inter fonts: {error:#}"),
    }
}

/// `gpui::rgb` is not `const`, and the palettes below are.
const fn rgb(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    pub canvas: Rgba,
    pub surface: Rgba,
    pub surface_alt: Rgba,
    pub surface_hover: Rgba,
    pub line: Rgba,
    pub line_strong: Rgba,
    pub fg: Rgba,
    pub fg_strong: Rgba,
    pub fg_muted: Rgba,
    pub fg_faint: Rgba,
    pub accent: Rgba,
    pub accent_strong: Rgba,
    pub accent_ink: Rgba,
    pub accent_soft: Rgba,
    pub on_accent: Rgba,
    pub success: Rgba,
    pub success_ink: Rgba,
    pub success_soft: Rgba,
    pub warning: Rgba,
    pub warning_ink: Rgba,
    pub warning_soft: Rgba,
    pub on_warning: Rgba,
    pub danger: Rgba,
    pub danger_ink: Rgba,
    pub danger_soft: Rgba,
    pub on_danger: Rgba,
    pub info: Rgba,
    pub info_ink: Rgba,
    pub info_soft: Rgba,
    /// Outline of a drawn object.
    pub art_outline: Rgba,
}

/// Colors of the pistol and the ATS in drawings. Objects keep their color in both themes.
pub(crate) struct Art {
    pub slide: Rgba,
    pub frame: Rgba,
    pub grip: Rgba,
    pub recess: Rgba,
    pub tracker: Rgba,
    pub screw: Rgba,
    pub glass: Rgba,
}

pub(crate) const ART: Art = Art {
    slide: rgb(0x007a_7270),
    frame: rgb(0x00cf_c7c3),
    grip: rgb(0x00a8_a09c),
    recess: rgb(0x002b_2828),
    tracker: rgb(0x0045_403f),
    screw: rgb(0x0077_7170),
    glass: rgb(0x0086_9296),
};

/// Corner radii from the tokens, in pixels.
pub(crate) const RADIUS_SM: f32 = 6.0;
pub(crate) const RADIUS: f32 = 10.0;
pub(crate) const RADIUS_LG: f32 = 14.0;
pub(crate) const RADIUS_XL: f32 = 22.0;
/// Duration for brief interaction feedback, in milliseconds.
pub(crate) const MOTION_FEEDBACK: std::time::Duration = std::time::Duration::from_millis(200);
pub(crate) const MOTION_MOVEMENT: std::time::Duration = std::time::Duration::from_millis(300);
pub(crate) const MOTION_STATUS_PULSE: std::time::Duration = std::time::Duration::from_secs(2);
pub(crate) const MOTION_SPINNER: std::time::Duration = std::time::Duration::from_millis(900);

impl Palette {
    const LIGHT: Self = Self {
        canvas: rgb(0x00fa_f8f7),
        surface: rgb(0x00ff_ffff),
        surface_alt: rgb(0x00f1_eeed),
        surface_hover: rgb(0x00e9_e5e4),
        line: rgb(0x00e5_e0df),
        line_strong: rgb(0x00cf_c9c8),
        fg: rgb(0x002b_2727),
        fg_strong: rgb(0x0011_1111),
        fg_muted: rgb(0x005f_5957),
        fg_faint: rgb(0x0085_7f7e),
        accent: rgb(0x00ff_a44f),
        accent_strong: rgb(0x00ff_b36b),
        accent_ink: rgb(0x0099_4a00),
        accent_soft: rgb(0x00ff_e4c9),
        on_accent: rgb(0x0011_1111),
        success: rgb(0x001a_7f37),
        success_ink: rgb(0x0017_6f30),
        success_soft: rgb(0x00e3_f6e8),
        warning: rgb(0x00fb_bf24),
        warning_ink: rgb(0x008a_5a00),
        warning_soft: rgb(0x00ff_f4d6),
        on_warning: rgb(0x001c_1917),
        danger: rgb(0x00c4_302b),
        danger_ink: rgb(0x00b4_2823),
        danger_soft: rgb(0x00fd_e8e7),
        on_danger: rgb(0x00ff_ffff),
        info: rgb(0x000b_5cad),
        info_ink: rgb(0x000b_5cad),
        info_soft: rgb(0x00e5_f1ff),
        art_outline: rgb(0x002b_2727),
    };
    const DARK: Self = Self {
        canvas: rgb(0x0027_2525),
        surface: rgb(0x002f_2c2c),
        surface_alt: rgb(0x001f_1d1d),
        surface_hover: rgb(0x003a_3636),
        line: rgb(0x0045_403f),
        line_strong: rgb(0x005f_5957),
        fg: rgb(0x00e5_e0df),
        fg_strong: rgb(0x00ff_ffff),
        fg_muted: rgb(0x00b5_b0af),
        fg_faint: rgb(0x0085_7f7e),
        accent: rgb(0x00ff_a44f),
        accent_strong: rgb(0x00ff_b36b),
        accent_ink: rgb(0x00ff_a44f),
        accent_soft: rgb(0x003d_2510),
        on_accent: rgb(0x0011_1111),
        success: rgb(0x002e_a043),
        success_ink: rgb(0x004a_c26b),
        success_soft: rgb(0x0016_301e),
        warning: rgb(0x00fb_bf24),
        warning_ink: rgb(0x00fb_bf24),
        warning_soft: rgb(0x003a_2e10),
        on_warning: rgb(0x001c_1917),
        danger: rgb(0x00c4_302b),
        danger_ink: rgb(0x00ff_7b72),
        danger_soft: rgb(0x003d_1a19),
        on_danger: rgb(0x00ff_ffff),
        info: rgb(0x006c_b6ff),
        info_ink: rgb(0x006c_b6ff),
        info_soft: rgb(0x0015_263b),
        art_outline: rgb(0x0011_1111),
    };

    pub(crate) fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::DARK,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::LIGHT,
        }
    }
}

/// Holds the palette for the system appearance. Views read it with
/// [`palette`], and the shell refreshes it when the appearance changes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ActivePalette(pub Palette);

impl Global for ActivePalette {}

/// A copy of the active palette, so a view holding it can still use its context mutably.
pub(crate) fn palette(cx: &App) -> Palette {
    cx.global::<ActivePalette>().0
}
