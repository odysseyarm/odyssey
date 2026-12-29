//! Serves the page and takes the photos and results, on private IPv4 addresses.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse as _, Json, Redirect, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use parking_lot::RwLock;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;

use crate::capture::files::{Checked, Chosen};
use crate::capture::{Capture, Place};
#[cfg(feature = "drop-box")]
use crate::drop_box::{DropBox, collect};
use crate::invite::{Invite, MAX_ADDRESSES};
use crate::link::Link;
use crate::message::MAX_PHOTO_BYTES;
use crate::{Event, MARKERS, PAGE, Report, SCRIPTS, Screen, Solved};

/// The page asks for nothing from anywhere else.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'unsafe-inline'; img-src blob:; connect-src 'self'; form-action 'none'; \
    frame-ancestors 'none'; base-uri 'none'";

/// Tried first, so that a firewall rule for it keeps working. Any free port does.
const PREFERRED_PORT: u16 = 8766;
/// How often to look for a port that is free for both the page and the link.
const PORT_TRIES: usize = 16;
const MAX_CONNECTIONS: usize = 16;
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(1);
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for one request, from its headers to the answer: a slow upload and the search for the
/// markers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct App {
    capture: Arc<Mutex<Capture>>,
    events: mpsc::Sender<Event>,
    /// The addresses this computer answers at, with the port.
    authorities: Arc<RwLock<Vec<String>>>,
}

/// How the photos or the result get to this computer.
#[derive(Debug)]
pub struct Reach {
    /// This computer's own addresses on its private networks. It may join or leave one at any
    /// time. Without any, a phone can still use the drop box or show a code to type.
    pub addresses: watch::Receiver<Vec<Ipv4Addr>>,
    /// The page to look for results at, normally [`PAGE_URL`](crate::invite::PAGE_URL). `None` if
    /// this computer must not use the internet.
    pub drop_box: Option<String>,
    /// What the person chooses on this computer.
    pub chosen: mpsc::Receiver<Chosen>,
}

/// Waits for a phone to calibrate `screen`, until the receiver of `events` is dropped.
///
/// # Errors
///
/// Returns why no phone can connect, for the person at the computer.
pub async fn run(screen: Screen, reach: Reach, events: mpsc::Sender<Event>) -> Result<(), String> {
    let Reach {
        mut addresses,
        drop_box,
        chosen,
    } = reach;
    let drop_box = drop_box.filter(|_| cfg!(feature = "drop-box"));
    // Short enough to type, and far too many to try while the page is open.
    let key = rand::random::<[u8; 6]>();
    let link = Link::new(key)?;
    let mut invite = Invite {
        size_m: screen.size_m,
        aspect: screen.pattern.aspect(),
        picture: screen.pattern.picture(),
        whole_picture: screen.whole_picture,
        drop_box: drop_box.is_some(),
        key,
        fingerprint: link.fingerprint(),
        addresses: Vec::new(),
    };
    let key = hex::encode(key);
    let target = screen.target();
    let app = App {
        capture: Arc::new(Mutex::new(Capture::new(screen))),
        events: events.clone(),
        authorities: Arc::default(),
    };
    // The address to type has no slash at the end. The page needs one to find what is next to it.
    let page = Router::new()
        .route("/{file}", get(script))
        .route("/progress", get(progress))
        .route("/photo/{place}", get(taken).post(photo))
        .route("/markers", post(markers));
    let folder = format!("/{key}/");
    let to_folder = Redirect::permanent(&folder);
    let router = Router::new()
        .route(&format!("/{key}"), get(async || to_folder))
        .route(&folder, get(open))
        .nest(&format!("/{key}"), page)
        .layer(DefaultBodyLimit::max(MAX_PHOTO_BYTES))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app.clone());

    // Dropping these ends them. The link is apart, because it says goodbye at the end.
    let mut linked = JoinSet::new();
    let (sockets, new_sockets) = mpsc::unbounded_channel();
    linked.spawn(link.run(target, new_sockets, events.clone()));
    let mut running = JoinSet::new();
    #[cfg(feature = "drop-box")]
    if let Some(website) = drop_box {
        let drop_box = DropBox::new(invite.key, &invite.fingerprint);
        running.spawn(collect(drop_box, website, target, events.clone()));
    }
    running.spawn(take_chosen(app.clone(), chosen));

    let mut opened: Vec<SocketAddrV4> = Vec::new();
    loop {
        let now: Vec<Ipv4Addr> = addresses.borrow_and_update().clone();
        let mut present = Vec::new();
        for ip in now
            .into_iter()
            .filter(|ip| is_private(*ip))
            .take(MAX_ADDRESSES)
        {
            if let Some(address) = opened.iter().find(|address| *address.ip() == ip) {
                present.push(*address);
                continue;
            }
            // One network that fails leaves the others.
            match open_port(ip).await {
                Ok((address, listener, socket)) => {
                    opened.push(address);
                    present.push(address);
                    app.authorities.write().push(address.to_string());
                    running.spawn(listen(listener, router.clone()));
                    let _ = sockets.send((address, socket));
                }
                Err(error) => tracing::warn!("couldn't open a connection on {ip}: {error}"),
            }
        }
        invite.addresses.clone_from(&present);
        let page = |address| format!("http://{address}/{key}");
        let ready = Event::Ready {
            url: invite.url(),
            local_urls: present.iter().map(page).collect(),
        };
        if events.send(ready).await.is_err() {
            return Ok(());
        }
        tokio::select! {
            () = events.closed() => break,
            changed = addresses.changed() => if changed.is_err() {
                events.closed().await;
                break;
            }
        }
    }
    drop(sockets);
    let _ = timeout(GOODBYE_TIMEOUT, linked.join_next()).await;
    Ok(())
}

/// Opens the same port for the page and for the link.
async fn open_port(ip: Ipv4Addr) -> std::io::Result<(SocketAddrV4, TcpListener, UdpSocket)> {
    let mut port = PREFERRED_PORT;
    let mut tries = 0;
    loop {
        let opened = async {
            let listener = TcpListener::bind((ip, port)).await?;
            let address = SocketAddrV4::new(ip, listener.local_addr()?.port());
            let socket = UdpSocket::bind(address).await?;
            Ok((address, listener, socket))
        };
        match opened.await {
            Err(_) if tries < PORT_TRIES => {
                tries += 1;
                port = 0;
            }
            done => return done,
        }
    }
}

async fn listen(listener: TcpListener, router: Router) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        tracing::warn!("a phone couldn't connect: {error}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                if is_near(peer) && connections.len() < MAX_CONNECTIONS {
                    connections.spawn(serve(stream, router.clone()));
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

fn is_private(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback()
}

/// Whether `peer` is on a private network.
pub(crate) fn is_near(peer: SocketAddr) -> bool {
    matches!(peer.ip(), IpAddr::V4(ip) if is_private(ip))
}

async fn serve(stream: TcpStream, router: Router) {
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}

/// Answers only requests made to this address by its own page, and in time.
async fn guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).map(HeaderValue::as_bytes);
    let own_host = app
        .authorities
        .read()
        .iter()
        .any(|own| host == Some(own.as_bytes()));
    let own_origin = headers
        .get(header::ORIGIN)
        .is_none_or(|origin| origin.as_bytes().strip_prefix(b"http://") == host);
    if !own_host || !own_origin {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(mut response) = timeout(REQUEST_TIMEOUT, next.run(request)).await else {
        return StatusCode::REQUEST_TIMEOUT.into_response();
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        // With `no-referrer`, a browser may send `Origin: null` with a photo.
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn open(State(app): State<App>) -> Html<&'static str> {
    let _ = app.events.send(Event::Opened).await;
    Html(PAGE)
}

/// A part of the page.
async fn script(Path(file): Path<String>) -> Response {
    match SCRIPTS.iter().find(|(name, _)| *name == file) {
        Some((_, content)) => {
            ([(header::CONTENT_TYPE, "text/javascript")], *content).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn progress(State(app): State<App>) -> Response {
    Json(app.capture.lock().await.progress()).into_response()
}

/// A photo that was sent before, for a page that was opened again.
async fn taken(State(app): State<App>, Path(place): Path<Place>) -> Response {
    match app.capture.lock().await.jpeg(place) {
        Some(jpeg) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn photo(State(app): State<App>, Path(place): Path<Place>, jpeg: Bytes) -> Response {
    work(app, move |capture| {
        let (report, solved) = capture.add(place, jpeg);
        (Some(report), solved)
    })
    .await
}

/// Takes the lights that a person chose as the markers.
async fn markers(State(app): State<App>, Json(chosen): Json<[usize; MARKERS]>) -> Response {
    work(app, move |capture| (None, capture.choose(chosen))).await
}

/// Measures with the photos and the markers that the person chooses on this computer.
async fn take_chosen(app: App, mut chosen: mpsc::Receiver<Chosen>) {
    while let Some(chosen) = chosen.recv().await {
        let mut capture = Arc::clone(&app.capture).lock_owned().await;
        let done = tokio::task::spawn_blocking(move || match chosen {
            Chosen::Photos(paths) => capture.add_files(&paths),
            Chosen::Markers(markers) => capture.choose_here(markers),
        })
        .await;
        let checked = match done {
            Ok(checked) => checked,
            Err(error) => {
                tracing::error!("checking the chosen photos failed: {error}");
                let checked = app.capture.lock().await.checked(Vec::new(), None);
                let problem = "Couldn't check the photos. Choose them again.".to_owned();
                Checked {
                    problem: Some(problem),
                    ..checked
                }
            }
        };
        let _ = app.events.send(Event::Checked(checked)).await;
    }
}

/// Does `job` and tells the computer and the page what came out.
async fn work(
    app: App,
    job: impl FnOnce(&mut Capture) -> (Option<Report>, Option<Solved>) + Send + 'static,
) -> Response {
    // On its own, because this future ends when the phone drops the connection, such as when it
    // goes to sleep. The computer has to hear about the photo anyway.
    let done = tokio::spawn(async move {
        // One at a time: each search uses a whole core.
        let mut capture = Arc::clone(&app.capture).lock_owned().await;
        let (report, solved, progress) = tokio::task::spawn_blocking(move || {
            let (report, solved) = job(&mut capture);
            (report, solved, capture.progress())
        })
        .await?;
        if let Some(report) = report {
            let _ = app.events.send(Event::Photo(report)).await;
        }
        if let Some(solved) = solved {
            let _ = app.events.send(Event::Solved(Box::new(solved))).await;
        } else if let Some(problem) = progress.problem() {
            let _ = app.events.send(Event::Refused(problem.to_owned())).await;
        }
        Ok::<_, JoinError>(progress)
    });
    match done.await {
        Ok(Ok(progress)) => Json(progress).into_response(),
        Ok(Err(error)) | Err(error) => {
            tracing::error!("checking a photo failed: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
