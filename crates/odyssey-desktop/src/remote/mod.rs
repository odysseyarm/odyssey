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
    Styled as _, Window, div,
};
mod web;
use tokio::sync::{mpsc, oneshot};
use web::{Choice, Setup};

use crate::components::qr::qr_code;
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
                            this.error = Some("This computer isn't on a private network. Connect it to your Wi-Fi or router, then try again.".into());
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
        connected: hub.service.is_some(),
        busy: busy(cx),
        calibrated: selection
            .selected_display()
            .is_some_and(|key| workspace.calibrations.contains_key(&key)),
    }
}

fn perform(action: &str, id: Option<&str>, cx: &mut App) -> Reply {
    if busy(cx) {
        return Reply::Error("Finish the current step on the screen first.".into());
    }
    let workspace = cx.global::<WorkspaceHandle>().0.clone();
    let monitors = workspace.read(cx).monitors.clone();
    let invalid =
        || Reply::Error("That isn't connected anymore. Go back and choose another.".into());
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
                return Reply::Error("Choose a display first.".into());
            };
            if action == "calibrate" {
                views::calibrate::automatic::open(None, cx);
            } else {
                views::zero::open(key, cx);
                if !views::zero::is_open(cx) {
                    return Reply::Error(
                        "Couldn't open Zero tracker. Look at the computer, then try again.".into(),
                    );
                }
            }
        }
        _ => return invalid(),
    }
    Reply::Done
}

impl Render for Remote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &crate::theme::PALETTE;
        let row = |note: &'static str, control: ui::Button| {
            ui::row(p, "Remote control", Some(note.into()), control.small())
        };
        let mut more: Vec<gpui::AnyElement> = Vec::new();
        if self.task.is_none() {
            more.extend(
                self.interfaces
                    .iter()
                    .enumerate()
                    .map(|(index, (name, ip))| {
                        let ip = *ip;
                        let enable = button(
                            ("listen-remote", index),
                            "Turn on",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| this.enable(ip, cx)));
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(format!("{name} · {ip}"))
                            .child(enable)
                            .into_any_element()
                    }),
            );
            more.extend(
                self.error
                    .clone()
                    .map(|error| ui::alert(ui::AlertKind::Danger, p, error).into_any_element()),
            );
            let choose = button(
                "enable-remote",
                if self.interfaces.is_empty() {
                    "Choose network"
                } else {
                    "Refresh networks"
                },
                ButtonKind::Secondary,
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.discover(cx)));
            let note = "Set up and calibrate from a phone or laptop on a network you trust. A browser you allow keeps control until you turn this off or quit Odyssey.";
            return ui::row_with(row(note, choose), more);
        }
        let stop = button("disable-remote", "Turn off", ButtonKind::Secondary, p).on_click(
            cx.listener(|this, _, _, cx| {
                *this = Self::default();
                cx.notify();
            }),
        );
        let row = row("On. Turning it off disconnects every browser.", stop);
        let mut card = div().flex().flex_col().items_start().gap_3();
        let whole = |card: gpui::Div| ui::row_with(row, vec![card.into_any_element()]);
        let Some((url, fingerprint)) = &self.address else {
            return whole(card.child("Starting…"));
        };
        card = card.children(self.error.clone());
        card = card.child(
            div()
                .flex()
                .gap_4()
                .items_center()
                .child(qr_code(url))
                .child(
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
                card =
                    card.child(format!("Allow {} to control this computer?", client.name))
                        .child(
                            button("approve-remote", "Allow", ButtonKind::Primary, p).on_click(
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
                                                this.error = Some(format!(
                                                    "Couldn't allow it. Try again. ({error})"
                                                ));
                                            }
                                        }
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button("deny-remote", "Don't allow", ButtonKind::Secondary, p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.invite = None;
                                    cx.notify();
                                })),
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
                    format!("Disconnect {}", client.name),
                    ButtonKind::Secondary,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    match client_dir().and_then(|dir| std::fs::remove_file(dir.join(&token))) {
                        Ok(()) => {
                            this.clients.retain(|client| client.token != token);
                            this.error = None;
                        }
                        Err(error) => {
                            this.error =
                                Some(format!("Couldn't disconnect it. Try again. ({error})"));
                        }
                    }
                    cx.notify();
                })),
            );
        }
        whole(card)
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
