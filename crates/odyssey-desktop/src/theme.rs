//! The dark values of `docs/design/tokens.css`, for GPUI views. Desktop is always dark.
//!
//! The token file stays the source of truth. The values below mirror it and
//! must change with it.

use std::borrow::Cow;

use gpui::component::scroll::ScrollbarMode;
use gpui::component::theme::{Theme, ThemeMode};
use gpui::{App, Rgba, SharedString, WindowAppearance, px};

/// The app's font. A window has to ask for it, unless [`gpui::open_window`] opened it.
pub(crate) fn font(cx: &App) -> SharedString {
    Theme::global(cx).font_family.clone()
}

/// Gives the component library's widgets, and the window frames on macOS, the look of the app.
pub(crate) fn apply(cx: &mut App) {
    let has_font = load_ui_font(cx);
    cx.set_window_appearance(Some(WindowAppearance::Dark));
    // Loads the library's own dark theme, which would replace what is set together with it.
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        if has_font {
            theme.font_family = "Inter".into();
        }
        theme.radius = px(RADIUS);
        theme.radius_lg = px(RADIUS_LG);
        // The rest of the time, or where the system hides scrollbars until something
        // scrolls, pointing at the right edge shows the scrollbar.
        if theme.scrollbar_mode == ScrollbarMode::Scrolling {
            theme.scrollbar_mode = ScrollbarMode::Hover;
        }
        let p = &PALETTE;
        let colors = &mut theme.colors;
        colors.background = p.canvas.into();
        colors.foreground = p.fg.into();
        colors.border = p.line.into();
        colors.input = p.fg_faint.into();
        colors.ring = p.accent.into();
        colors.caret = p.accent.into();
        colors.muted = p.control.into();
        colors.muted_foreground = p.fg_muted.into();
        colors.popover = p.surface_hover.into();
        colors.popover_foreground = p.fg.into();
        colors.accent = p.control.into();
        colors.accent_foreground = p.fg_strong.into();
        colors.primary = p.accent.into();
        colors.primary_hover = p.accent_strong.into();
        colors.primary_active = p.accent.into();
        colors.primary_foreground = p.on_accent.into();
        colors.secondary = p.control.into();
        colors.secondary_hover = p.control_hover.into();
        colors.secondary_active = p.control_hover.into();
        colors.secondary_foreground = p.fg_strong.into();
        colors.slider_bar = p.accent.into();
        colors.slider_thumb = p.fg_strong.into();
        colors.switch = p.control_hover.into();
        colors.switch_thumb = p.fg_strong.into();
    });
}

/// Whether the interface font is there.
fn load_ui_font(cx: &App) -> bool {
    // Static faces let GPUI select each weight without variable-axis support.
    // Inter 4.1: https://github.com/rsms/inter/releases/tag/v4.1
    let faces: [&[u8]; 5] = [
        include_bytes!("../fonts/Inter-Regular.ttf"),
        include_bytes!("../fonts/Inter-Medium.ttf"),
        include_bytes!("../fonts/Inter-SemiBold.ttf"),
        include_bytes!("../fonts/Inter-Bold.ttf"),
        include_bytes!("../fonts/Inter-Italic.ttf"),
    ];
    let added = cx
        .text_system()
        .add_fonts(faces.into_iter().map(Cow::Borrowed).collect());
    if let Err(error) = &added {
        tracing::warn!("Could not load bundled Inter fonts: {error:#}");
    }
    added.is_ok()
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
    /// A button, or the chosen option in a row of them.
    pub control: Rgba,
    pub control_hover: Rgba,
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
    pub on_warning: Rgba,
    pub danger: Rgba,
    pub danger_ink: Rgba,
    pub on_danger: Rgba,
    pub info: Rgba,
    pub info_ink: Rgba,
    /// Outline of a drawn object.
    pub art_outline: Rgba,
}

/// Colors of the pistol and the ATS in drawings.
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

/// The zero target: bright paper with a dark center, without color.
pub(crate) struct Target {
    pub paper: Rgba,
    pub line: Rgba,
    pub bull: Rgba,
}

pub(crate) const TARGET: Target = Target {
    paper: rgb(0x00ec_e8e6),
    line: rgb(0x0085_7f7d),
    bull: rgb(0x0012_1111),
};

/// Corner radii from the tokens, in pixels.
pub(crate) const RADIUS_SM: f32 = 6.0;
pub(crate) const RADIUS: f32 = 8.0;
pub(crate) const RADIUS_LG: f32 = 12.0;
pub(crate) const RADIUS_XL: f32 = 16.0;
pub(crate) const MOTION_SPINNER: std::time::Duration = std::time::Duration::from_millis(900);

pub(crate) const PALETTE: Palette = Palette {
    canvas: rgb(0x0012_1111),
    surface: rgb(0x001e_1c1b),
    surface_alt: rgb(0x000b_0a0a),
    surface_hover: rgb(0x002a_2726),
    control: rgb(0x0035_3130),
    control_hover: rgb(0x0042_3d3b),
    line: rgb(0x002a_2726),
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
    on_warning: rgb(0x001c_1917),
    danger: rgb(0x00c4_302b),
    danger_ink: rgb(0x00ff_7b72),
    on_danger: rgb(0x00ff_ffff),
    info: rgb(0x006c_b6ff),
    info_ink: rgb(0x006c_b6ff),
    art_outline: rgb(0x0011_1111),
};
