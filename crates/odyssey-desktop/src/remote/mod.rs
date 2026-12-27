//! Remote control: a phone or laptop on the same private network picks the display and tracker
//! and starts calibration or zeroing from a web page.
//!
//! The HTTPS server runs on the tokio runtime and passes every request to [`Remote`] on the
//! foreground executor, so only Desktop reads or changes its selections. A device pairs with the
//! six-digit code shown in Settings and is approved there.
mod identity;
mod server;

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Context, Entity, Global, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, px,
};
mod web;
use tokio::sync::{mpsc, oneshot};
use web::{Choice, Setup};

use crate::components::ui::{self, ButtonKind, button};
use crate::hub::HubHandle;
use crate::workspace::WorkspaceHandle;
use crate::{runtime, shell, views};

pub(crate) struct RemoteHandle(pub(crate) Entity<Remote>);
impl Global for RemoteHandle {}

pub(crate) fn init(cx: &mut App) {
    let remote = cx.new(|_| Remote::default());
    cx.set_global(RemoteHandle(remote));
}

type Response = oneshot::Sender<Reply>;
enum Request {
    Listening(String, String),
    Pair {
        code: String,
        name: String,
        token: String,
        reply: Response,
    },
    State {
        token: String,
        reply: Response,
    },
    Action {
        token: String,
        action: String,
        id: Option<String>,
        reply: Response,
    },
}

enum Reply {
    Pending,
    Unauthorized,
    Error(String),
    Done,
    State(Setup),
}

struct Client {
    name: String,
    token: String,
}

fn digest(token: &str) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(Sha256::digest(token))
}

fn client_dir() -> std::io::Result<std::path::PathBuf> {
    let root = crate::paths::log_dir()
        .ok_or_else(|| std::io::Error::other("No local application directory"))?
        .with_file_name("remote")
        .join("clients");
    std::fs::create_dir_all(&root)?;
    Ok(root)
}

fn remembered() -> std::io::Result<Vec<Client>> {
    let mut clients = Vec::new();
    for entry in std::fs::read_dir(client_dir()?)? {
        let entry = entry?;
        let token = entry.file_name().to_string_lossy().into_owned();
        if token.len() == 64
            && token.bytes().all(|b| b.is_ascii_hexdigit())
            && entry.file_type()?.is_file()
        {
            clients.push(Client {
                name: std::fs::read_to_string(entry.path())?,
                token,
            });
        }
    }
    Ok(clients)
}
struct Invitation {
    code: String,
    attempts: u8,
    expires: Instant,
    pending: Option<Client>,
}

#[derive(Default)]
pub(crate) struct Remote {
    task: Option<gpui::Task<()>>,
    interfaces: Vec<(String, Ipv4Addr)>,
    address: Option<(String, String)>,
    error: Option<String>,
    invite: Option<Invitation>,
    clients: Vec<Client>,
}

impl Remote {
    fn discover(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.interfaces.clear();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { if_addrs::get_if_addrs() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.task = None;
                match result {
                    Ok(interfaces) => {
                        for interface in interfaces {
                            if let std::net::IpAddr::V4(ip) = interface.ip()
                                && ip.is_private()
                            {
                                this.interfaces.push((interface.name, ip));
                            }
                        }
                        if this.interfaces.is_empty() {
                            this.error = Some("Connect to a private IPv4 network first.".into());
                        }
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn enable(&mut self, ip: Ipv4Addr, cx: &mut Context<Self>) {
        match remembered() {
            Ok(clients) => self.clients = clients,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        }
        let (tx, mut rx) = mpsc::channel(16);
        let server = tokio_util::task::AbortOnDropHandle::new(runtime::spawn(server::run(ip, tx)));
        self.error = None;
        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some(request) = rx.recv().await {
                if this
                    .update(cx, |remote, cx| remote.handle(request, cx))
                    .is_err()
                {
                    return;
                }
            }
            let error = match server.await {
                Ok(Err(error)) => error,
                _ => "Remote server stopped".into(),
            };
            let _ = this.update(cx, |remote, cx| {
                *remote = Self {
                    error: Some(error),
                    ..Self::default()
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn invite(&mut self, cx: &mut Context<Self>) {
        let duration = Duration::from_secs(120);
        let expires = Instant::now() + duration;
        self.invite = Some(Invitation {
            code: rand::random_range(100_000..=999_999).to_string(),
            attempts: 5,
            expires,
            pending: None,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |remote, cx| {
                if remote.invite.as_ref().is_some_and(|i| i.expires == expires) {
                    remote.invite = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn pair(&mut self, code: &str, client: Client) -> Reply {
        let Some(invite) = &mut self.invite else {
            return Reply::Unauthorized;
        };
        if invite.pending.is_some() || Instant::now() >= invite.expires {
            return Reply::Unauthorized;
        }
        if code != invite.code
            || client.name.trim().is_empty()
            || client.name.len() > 80
            || client.name.chars().any(char::is_control)
        {
            invite.attempts -= 1;
            if invite.attempts == 0 {
                self.invite = None;
            }
            return Reply::Unauthorized;
        }
        invite.pending = Some(client);
        Reply::Pending
    }

    fn authorized(&self, token: &str) -> bool {
        let hash = digest(token);
        self.clients.iter().any(|client| client.token == hash)
    }

    fn handle(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Listening(url, fingerprint) => {
                self.address = Some((url, fingerprint));
                self.invite(cx);
            }
            Request::Pair {
                code,
                name,
                token,
                reply,
            } => {
                let _ = reply.send(self.pair(
                    &code,
                    Client {
                        name,
                        token: digest(&token),
                    },
                ));
                cx.notify();
            }
            Request::State { token, reply } => {
                let response = if self.authorized(&token) {
                    Reply::State(state(cx))
                } else if self
                    .invite
                    .as_ref()
                    .and_then(|i| i.pending.as_ref())
                    .is_some_and(|p| p.token == digest(&token))
                {
                    Reply::Pending
                } else {
                    Reply::Unauthorized
                };
                let _ = reply.send(response);
            }
            Request::Action {
                token,
                action,
                id,
                reply,
            } => {
                if !reply.is_closed() {
                    let _ = reply.send(if self.authorized(&token) {
                        perform(&action, id.as_deref(), cx)
                    } else {
                        Reply::Unauthorized
                    });
                }
            }
        }
    }
}

fn busy(cx: &App) -> bool {
    shell::calibrating(cx) || views::zero::is_open(cx)
}

fn state(cx: &App) -> Setup {
    let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
    let selection = workspace.monitors.read(cx);
    let hub = cx.global::<HubHandle>().0.read(cx);
    let displays = selection
        .monitors()
        .iter()
        .enumerate()
        .map(|(index, m)| Choice {
            id: u64::from(m.id).to_string(),
            label: format!("{} {} · {}", m.display_name(), index + 1, m.resolution()),
            selected: Some(index) == selection.selected(),
        })
        .collect();
    let trackers = hub
        .devices
        .iter()
        .map(|device| Choice {
            id: hex::encode(device.uuid),
            label: views::device_label_in(device, &hub.devices),
            selected: workspace.selected_device == Some(device.uuid),
        })
        .collect();
    Setup {
        displays,
        trackers,
        connected: hub.client.is_some(),
        busy: busy(cx),
        calibrated: selection
            .selected_display()
            .is_some_and(|key| workspace.calibrations.contains_key(&key)),
    }
}

fn perform(action: &str, id: Option<&str>, cx: &mut App) -> Reply {
    if busy(cx) {
        return Reply::Error("Finish the active workflow on the TV first.".into());
    }
    let workspace = cx.global::<WorkspaceHandle>().0.clone();
    let monitors = workspace.read(cx).monitors.clone();
    let invalid = || Reply::Error("Selection unavailable. Refresh and try again.".into());
    match (action, id) {
        ("display", Some(key)) => {
            let Some(index) = monitors
                .read(cx)
                .monitors()
                .iter()
                .position(|m| u64::from(m.id).to_string() == key)
            else {
                return invalid();
            };
            monitors.update(cx, |selection, cx| selection.select(index, cx));
        }
        ("tracker", Some(id)) => {
            let Some(device) = cx
                .global::<HubHandle>()
                .0
                .read(cx)
                .devices
                .iter()
                .find(|device| hex::encode(device.uuid) == id)
            else {
                return invalid();
            };
            let uuid = device.uuid;
            workspace.update(cx, |workspace, cx| workspace.select_device(uuid, cx));
        }
        ("calibrate" | "zero", None) => {
            let Some(key) = monitors.read(cx).selected_display() else {
                return invalid();
            };
            if action == "calibrate" {
                views::calibrate::automatic::open(None, cx);
            } else {
                views::zero::open(key, cx);
                if !views::zero::is_open(cx) {
                    return Reply::Error("Could not open Zero on TV.".into());
                }
            }
        }
        _ => return invalid(),
    }
    Reply::Done
}

fn qr(url: &str) -> impl IntoElement {
    use gpui::{Bounds, canvas, fill, point, rgb, size};
    let code = qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium)
        .expect("IPv4 URL fits QR code");
    let side = px(4.0 * (code.size() + 8) as f32);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            window.paint_quad(fill(bounds, rgb(0x00ff_ffff)));
            for y in 0..code.size() {
                for x in 0..code.size() {
                    if code.get_module(x, y) {
                        let at = bounds.origin
                            + point(px(4.0 * (x + 4) as f32), px(4.0 * (y + 4) as f32));
                        window.paint_quad(fill(Bounds::new(at, size(px(4.0), px(4.0))), rgb(0)));
                    }
                }
            }
        },
    )
    .size(side)
}

impl Render for Remote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &crate::theme::palette(cx);
        let mut card = ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "Remote control"));
        if self.task.is_none() {
            card = card
                .child(div().text_sm().text_color(p.fg_muted).child(
                    "Set up and calibrate from a phone or laptop. Choose a trusted private network. Approved browsers can control Setup until you disable remote control or quit Desktop.",
                ))
                .children(self.error.clone());
            for (index, (name, ip)) in self.interfaces.iter().enumerate() {
                let ip = *ip;
                card = card.child(
                    button(
                        ("listen-remote", index),
                        format!("Enable on {name} · {ip}"),
                        ButtonKind::Secondary,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.enable(ip, cx))),
                );
            }
            return card.child(
                div().flex().child(
                    button(
                        "enable-remote",
                        if self.interfaces.is_empty() {
                            "Choose network"
                        } else {
                            "Refresh networks"
                        },
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.discover(cx))),
                ),
            );
        }
        card = card.child(
            div().flex().child(
                button(
                    "disable-remote",
                    "Disable and disconnect all",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    *this = Self::default();
                    cx.notify();
                })),
            ),
        );
        let Some((url, fingerprint)) = &self.address else {
            return card.child("Starting HTTPS…");
        };
        card = card.children(self.error.clone());
        card = card.child(
            div().flex().gap_4().items_center().child(qr(url)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(url.clone())
                    .child("Certificate SHA-256")
                    .children(fingerprint.as_bytes().chunks(48).map(|line| {
                        div()
                            .text_xs()
                            .child(String::from_utf8_lossy(line).into_owned())
                    })),
            ),
        );
        if let Some(invite) = &self.invite {
            if let Some(client) = &invite.pending {
                card = card
                    .child(format!("Allow {} to control this PC?", client.name))
                    .child(
                        button("approve-remote", "Approve", ButtonKind::Primary, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(invite) = this.invite.take()
                                    && Instant::now() < invite.expires
                                    && let Some(client) = invite.pending
                                {
                                    match client_dir().and_then(|dir| {
                                        std::fs::write(dir.join(&client.token), &client.name)
                                    }) {
                                        Ok(()) => {
                                            this.error = None;
                                            this.clients.push(client);
                                        }
                                        Err(error) => {
                                            this.error =
                                                Some(format!("Could not approve: {error}"));
                                        }
                                    }
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        button("deny-remote", "Deny", ButtonKind::Secondary, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.invite = None;
                                cx.notify();
                            }),
                        ),
                    );
            } else {
                card = card.child(format!(
                    "Pairing code: {} · valid for two minutes",
                    invite.code
                ));
            }
        } else {
            card = card.child(
                button(
                    "invite-remote",
                    "New pairing code",
                    ButtonKind::Secondary,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| this.invite(cx))),
            );
        }
        for (index, client) in self.clients.iter().enumerate() {
            let token = client.token.clone();
            card = card.child(
                button(
                    ("revoke-remote", index),
                    format!("Revoke {}", client.name),
                    ButtonKind::Secondary,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    match client_dir().and_then(|dir| std::fs::remove_file(dir.join(&token))) {
                        Ok(()) => {
                            this.clients.retain(|client| client.token != token);
                            this.error = None;
                        }
                        Err(error) => this.error = Some(format!("Could not revoke: {error}")),
                    }
                    cx.notify();
                })),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_pairing_cannot_control_or_be_replaced() {
        let mut remote = Remote {
            invite: Some(Invitation {
                code: "123456".into(),
                attempts: 5,
                expires: Instant::now() + Duration::from_secs(120),
                pending: None,
            }),
            ..Default::default()
        };
        let client = |token: &str| Client {
            name: "Phone".into(),
            token: digest(token),
        };
        assert!(matches!(
            remote.pair("123456", client("first")),
            Reply::Pending
        ));
        assert!(!remote.authorized("first"));
        assert!(matches!(
            remote.pair("123456", client("second")),
            Reply::Unauthorized
        ));
        assert_eq!(
            remote.invite.unwrap().pending.unwrap().token,
            digest("first")
        );
    }

    #[cfg(feature = "ui-automation")]
    #[gpui::test]
    fn the_phone_hears_that_zero_opens(cx: &mut gpui::TestAppContext) {
        crate::test_app::start(cx);
        cx.update(|cx| {
            assert!(matches!(perform("zero", None, cx), Reply::Done));
            // The window is still opening, and a second request must not disturb it.
            assert!(matches!(perform("zero", None, cx), Reply::Error(_)));
        });
    }
}
