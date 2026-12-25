//! Serves the page and takes the photos and results, on private IPv4 addresses.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse as _, Json, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::capture::{Capture, Place};
use crate::invite::{Invite, MAX_ADDRESSES};
use crate::link::Link;
use crate::message::MAX_PHOTO_BYTES;
use crate::{Event, MARKERS, PAGE, Report, Screen, Solved};

/// The page asks for nothing from anywhere else.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src blob:; connect-src 'self'; form-action 'none'; \
    frame-ancestors 'none'; base-uri 'none'";

/// Tried first, so that a firewall rule for it keeps working. Any free port does.
const PREFERRED_PORT: u16 = 8766;
/// How often to look for a port that is free for both the page and the link.
const PORT_TRIES: usize = 16;
const MAX_CONNECTIONS: usize = 16;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for one request, from its headers to the answer: a slow upload and the search for the
/// markers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct App {
    capture: Arc<Mutex<Capture>>,
    events: mpsc::Sender<Event>,
    /// The addresses this computer answers at, with the port.
    authorities: Arc<[String]>,
}

/// Waits for a phone to calibrate `screen`, until the receiver of `events` is dropped.
///
/// `addresses` are this computer's own on its private networks. Without any, the page still
/// works, and its result can be typed in as a code.
///
/// # Errors
///
/// Returns why no phone can connect, for the person at the computer.
pub async fn run(
    addresses: Vec<Ipv4Addr>,
    screen: Screen,
    events: mpsc::Sender<Event>,
) -> Result<(), String> {
    let mut listeners = Vec::new();
    let mut sockets = Vec::new();
    let mut own = Vec::new();
    for ip in addresses
        .into_iter()
        .filter(|ip| is_private(*ip))
        .take(MAX_ADDRESSES)
    {
        // One network that fails leaves the others.
        match open_port(ip).await {
            Ok((address, listener, socket)) => {
                own.push(address);
                listeners.push(listener);
                sockets.push((address, socket));
            }
            Err(error) => tracing::warn!("couldn't open a connection on {ip}: {error}"),
        }
    }
    // Short enough to type, and far too many to try while the page is open.
    let key = rand::random::<[u8; 6]>();
    let link = Link::new(key, sockets)?;
    let invite = Invite {
        size_m: screen.size_m,
        aspect: screen.pattern.aspect(),
        whole_picture: screen.whole_picture,
        key,
        fingerprint: link.fingerprint(),
        addresses: own.clone(),
    };
    let key = hex::encode(key);
    let ready = Event::Ready {
        url: invite.url(),
        local_urls: own.iter().map(|a| format!("http://{a}/{key}")).collect(),
    };
    if events.send(ready).await.is_err() {
        return Ok(());
    }

    let size_m = screen.size_m;
    let app = App {
        capture: Arc::new(Mutex::new(Capture::new(screen))),
        events: events.clone(),
        authorities: own.iter().map(ToString::to_string).collect(),
    };
    let page = Router::new()
        .route("/", get(open))
        .route("/progress", get(progress))
        .route("/photo/:place", get(taken).post(photo))
        .route("/markers", post(markers));
    let router = Router::new()
        .nest(&format!("/{key}"), page)
        .layer(DefaultBodyLimit::max(MAX_PHOTO_BYTES))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);

    let mut pages = JoinSet::new();
    for listener in listeners {
        pages.spawn(listen(listener, router.clone()));
    }
    // Dropping `pages` ends them.
    link.run(size_m, events).await;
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
    let mut http = hyper::server::conn::Http::new();
    http.http1_only(true)
        .http1_header_read_timeout(HEADER_TIMEOUT);
    let _ = http.serve_connection(stream, router).await;
}

/// Answers only requests made to this address by its own page, and in time.
async fn guard(State(app): State<App>, request: Request<Body>, next: Next<Body>) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).map(HeaderValue::as_bytes);
    let own_host = app
        .authorities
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

/// Does `job` and tells the computer and the page what came out.
async fn work(
    app: App,
    job: impl FnOnce(&mut Capture) -> (Option<Report>, Option<Solved>) + Send + 'static,
) -> Response {
    // One at a time: each search uses a whole core.
    let mut capture = Arc::clone(&app.capture).lock_owned().await;
    let done = tokio::task::spawn_blocking(move || {
        let (report, solved) = job(&mut capture);
        (report, solved, capture.progress())
    })
    .await;
    let Ok((report, solved, progress)) = done else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if let Some(report) = report {
        let _ = app.events.send(Event::Photo(report)).await;
    }
    if let Some(solved) = solved {
        let _ = app.events.send(Event::Solved(Box::new(solved))).await;
    } else if let Some(problem) = progress.problem() {
        let _ = app.events.send(Event::Refused(problem.to_owned())).await;
    }
    Json(progress).into_response()
}

#[cfg(test)]
mod tests;
