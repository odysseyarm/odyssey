//! A QR code in the window, for a phone that is held up to it.

use gpui::{Bounds, IntoElement, Styled as _, canvas, fill, point, px, rgb, size};
use qrcodegen::{QrCode, QrCodeEcc};

/// Side of one square of the code in pixels.
const MODULE_PX: f32 = 4.0;
/// Readers need this many empty squares around the code.
const BORDER: i32 = 4;

/// `url` as a QR code, dark on white in every theme.
///
/// # Panics
///
/// Panics if `url` has more than 2,331 characters.
pub(crate) fn qr_code(url: &str) -> impl IntoElement + use<> {
    let code = QrCode::encode_text(url, QrCodeEcc::Medium).expect("a short address fits");
    let side = px(MODULE_PX * (code.size() + 2 * BORDER) as f32);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            window.paint_quad(fill(bounds, rgb(0x00ff_ffff)));
            let dark = (0..code.size())
                .flat_map(|y| (0..code.size()).map(move |x| (x, y)))
                .filter(|&(x, y)| code.get_module(x, y));
            for (x, y) in dark {
                let offset = [x, y].map(|at| px(MODULE_PX * (at + BORDER) as f32));
                let at = bounds.origin + point(offset[0], offset[1]);
                let module = Bounds::new(at, size(px(MODULE_PX), px(MODULE_PX)));
                window.paint_quad(fill(module, rgb(0)));
            }
        },
    )
    .size(side)
}
