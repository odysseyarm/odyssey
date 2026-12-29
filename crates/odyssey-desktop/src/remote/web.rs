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

fn choices(title: &str, none: &str, action: &str, options: &[Choice], busy: bool) -> Element {
    rsx! {
        section {
            h2 { {title} }
            if options.is_empty() {
                p { {none} }
            } else {
                form { action: "/action", method: "post",
                    input { r#type: "hidden", name: "action", value: action }
                    for item in options {
                        button { class: "option", name: "id", value: "{item.id}", disabled: busy, aria_pressed: "{item.selected}",
                            "{item.label}"
                        }
                    }
                }
            }
        }
    }
}

/// What a person came to do is at the top, and zeroing is what they do most.
fn controls(state: &Setup) -> Element {
    let disabled = state.busy || !state.displays.iter().any(|display| display.selected);
    let (kind, status) = if !state.connected {
        ("status warn", "Odyssey is still starting on the computer.")
    } else if state.busy {
        (
            "status warn",
            "Finish the current step on the screen first.",
        )
    } else if disabled {
        ("status warn", "Choose a display first.")
    } else if state.calibrated {
        ("status good", "The display is calibrated.")
    } else {
        ("status warn", "The display isn't calibrated yet.")
    };
    let [zero, calibrate] = if state.calibrated {
        ["main primary", "main"]
    } else {
        ["main", "main primary"]
    };
    rsx! {
        section {
            p { class: kind, {status} }
            form { action: "/action", method: "post",
                button { class: zero, name: "action", value: "zero", disabled, "Zero tracker" }
                button { class: calibrate, name: "action", value: "calibrate", disabled, "Calibrate" }
            }
        }
        {choices("Display", "No display found.", "display", &state.displays, state.busy)}
        {choices("Tracker", "No tracker connected.", "tracker", &state.trackers, state.busy)}
    }
}

pub(super) fn page(reply: &Reply) -> Response {
    let content = match reply {
        Reply::Unauthorized => rsx! {
            section {
                h2 { "Pair with Odyssey" }
                p { "On the computer, the code is in Settings under Remote control." }
                form { method: "post", action: "/pair",
                    label { "Device name" input { name: "name", required: true, maxlength: "40", placeholder: "Booth laptop" } }
                    label { "Code" input { name: "code", inputmode: "numeric", autocomplete: "one-time-code", pattern: "[0-9]{{6}}", required: true } }
                    button { class: "main primary", "Pair" }
                }
            }
        },
        Reply::Pending => {
            rsx! { section { h2 { "Waiting for the computer" } p { "In Settings on the computer, select Allow." } } }
        }
        Reply::State(state) => controls(state),
        Reply::Error(message) => {
            rsx! { section { p { class: "bad", {message.as_str()} } a { href: "/", "Go back" } } }
        }
        Reply::Done => unreachable!(),
    };
    let refresh = matches!(reply, Reply::Pending | Reply::State(_));
    let html = dioxus::ssr::render_element(rsx! {
            head {
                meta { charset: "utf-8" }
                meta { name: "viewport", content: "width=device-width, initial-scale=1" }
                title { "Odyssey remote control" }
                style { dangerous_inner_html: include_str!("remote.css") }
            }
            body {
                main {
                    h1 { "Remote control" }
                    {content}
                }
                if refresh {
                    script { dangerous_inner_html: include_str!("refresh.js") }
                }
            }
    });
    Html(format!("<!doctype html><html lang=\"en\">{html}</html>")).into_response()
}
