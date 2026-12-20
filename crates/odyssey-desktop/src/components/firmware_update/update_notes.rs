//! Notes on a firmware release the unit cannot take yet, because Desktop or the net core is too
//! old.

use gpui::{
    AnyElement, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use crate::theme::Palette;

/// Where Odyssey Desktop releases are published.
pub(super) const DESKTOP_RELEASES_URL: &str = "https://github.com/odysseyarm/odyssey/releases";

/// A firmware release newer than the one on offer that this desktop is too old
/// to install. The user decides whether to update the desktop.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HeldBack {
    pub version: String,
    pub min_desktop: String,
}

pub(super) fn held_back_note(held_back: &HeldBack, p: &Palette) -> AnyElement {
    // Offline mode forbids offering a link to the web.
    let offline = odyssey_hub_server::policy::offline();
    let mut note = div()
        .flex()
        .flex_wrap()
        .min_w_0()
        .gap_1()
        .text_xs()
        .italic()
        .text_color(p.fg_muted)
        .child(format!(
            "Firmware {} needs the Odyssey app {} or newer.",
            held_back.version, held_back.min_desktop
        ));
    note = if offline {
        note.child("Ask your Odyssey provider for a newer version of the Odyssey app.")
    } else {
        note.child(
            div()
                .id("desktop-releases-link")
                .cursor_pointer()
                .not_italic()
                .underline()
                .text_color(p.accent_ink)
                .on_click(|_, _, cx| cx.open_url(DESKTOP_RELEASES_URL))
                .child("Download the newest version"),
        )
    };
    note.into_any_element()
}

/// A newer firmware release this unit cannot take yet because it must first run
/// a newer net core than it does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NetCoreBlocked {
    pub version: String,
}

/// `bridge` is the release on offer that carries the net core, when there is one.
pub(super) fn net_core_blocked_note(
    blocked: &NetCoreBlocked,
    bridge: Option<&str>,
    p: &Palette,
) -> AnyElement {
    let text = match bridge {
        Some(bridge) => format!(
            "Version {} needs an earlier update. Install version {bridge} first.",
            blocked.version
        ),
        None => format!(
            "Version {} needs newer Bluetooth firmware. Contact Odyssey support.",
            blocked.version
        ),
    };
    div()
        .text_xs()
        .italic()
        .text_color(p.fg_muted)
        .child(text)
        .into_any_element()
}
