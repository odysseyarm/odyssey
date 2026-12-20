//! The remote control's web page, rendered on the server with Dioxus for each reply.

use axum::response::{Html, IntoResponse as _, Response};
use dioxus::prelude::*;

use super::Reply;

pub(super) struct Setup {
    pub displays: Vec<Choice>,
    pub trackers: Vec<Choice>,
    pub connected: bool,
    pub calibrated: bool,
    pub busy: bool,
}

pub(super) struct Choice {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

fn choices(title: &str, action: &str, options: &[Choice], busy: bool) -> Element {
    rsx! {
        section {
            h2 { {title} }
            if options.is_empty() { p { "None connected" } }
            form { action: "/action", method: "post",
                input { r#type: "hidden", name: "action", value: action }
                for item in options {
                    button { name: "id", value: "{item.id}", disabled: busy, aria_pressed: "{item.selected}",
                        "{item.label}"
                    }
                }
            }
        }
    }
}

fn controls(state: &Setup) -> Element {
    let disabled = state.busy || !state.displays.iter().any(|display| display.selected);
    rsx! {
        p {
            if state.connected { "Hub connected" } else { "Hub offline" }
            " · "
            if state.calibrated { "Display calibrated" } else { "Display not calibrated" }
        }
        {choices("Displays", "display", &state.displays, state.busy)}
        {choices("Trackers", "tracker", &state.trackers, state.busy)}
        section {
            h2 { "On the TV" }
            if state.busy { p { "Finish the current step on the TV to continue." } }
            form { action: "/action", method: "post",
                button { name: "action", value: "calibrate", disabled, "Calibrate screen" }
                button { class: "primary", name: "action", value: "zero", disabled, "Zero tracker" }
            }
        }
    }
}

pub(super) fn page(reply: &Reply) -> Response {
    let content = match reply {
        Reply::Unauthorized => rsx! {
            section {
                h2 { "Pair this device" }
                p { "Enter the code from Settings → Remote control on the TV." }
                form { method: "post", action: "/pair",
                    label { "Device name" input { name: "name", required: true, maxlength: "40", placeholder: "Booth laptop" } }
                    label { "Pairing code" input { name: "code", inputmode: "numeric", autocomplete: "one-time-code", pattern: "[0-9]{{6}}", required: true } }
                    button { class: "primary", "Request approval" }
                }
            }
        },
        Reply::Pending => {
            rsx! { section { h2 { "Waiting for approval" } p { "Approve this device in Settings on the TV." } } }
        }
        Reply::State(state) => controls(state),
        Reply::Error(message) => {
            rsx! { section { p { {message.as_str()} } a { href: "/", "Return to Remote" } } }
        }
        Reply::Done => unreachable!(),
    };
    let refresh = matches!(reply, Reply::Pending | Reply::State(_));
    let html = dioxus::ssr::render_element(rsx! {
            head {
                meta { charset: "utf-8" }
                meta { name: "viewport", content: "width=device-width, initial-scale=1" }
                title { "Odyssey Remote" }
                style { dangerous_inner_html: include_str!("remote.css") }
            }
            body {
                main {
                    header { "Odyssey" span { "Remote" } }
                    {content}
                }
                if refresh {
                    script { dangerous_inner_html: include_str!("refresh.js") }
                }
            }
    });
    Html(format!("<!doctype html><html lang=\"en\">{html}</html>")).into_response()
}
