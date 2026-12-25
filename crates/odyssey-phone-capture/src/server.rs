//! Serves the page and takes the photos, on a private IPv4 address.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse as _, Json, Response};
use axum::routing::{get, post};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::capture::{Capture, MARKERS, Place};
use crate::{Event, Report, Screen, Solved};

const PAGE: &str = include_str!("page.html");
/// The page asks for nothing from anywhere else.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src blob:; connect-src 'self'; form-action 'none'; \
    frame-ancestors 'none'; base-uri 'none'";

/// Tried first, so that a firewall rule for it keeps working. Any free port does.
const PREFERRED_PORT: u16 = 8766;
/// The page sends photos of about 2 MB.
const MAX_PHOTO_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 16;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Time for one request, from its headers to the answer: a slow upload and the search for the
/// markers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct App {
    capture: Arc<Mutex<Capture>>,
    events: mpsc::Sender<Event>,
    authority: Arc<str>,
}

/// Serves the page for `screen` on `ip` until the receiver of `events` is dropped.
///
/// # Errors
///
/// Returns why the page can't be served, for the person at the computer.
pub async fn run(ip: Ipv4Addr, screen: Screen, events: mpsc::Sender<Event>) -> Result<(), String> {
    if !ip.is_private() && !ip.is_loopback() {
        return Err("Choose a private network.".into());
    }
    let listener = match TcpListener::bind((ip, PREFERRED_PORT)).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind((ip, 0))
            .await
            .map_err(|error| format!("Couldn't open a connection on {ip}: {error}"))?,
    };
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    // Short enough to type, and far too many to try while the page is open.
    let key = hex::encode(rand::random::<[u8; 6]>());
    let ready = Event::Ready {
        url: format!("http://{address}/{key}"),
    };
    if events.send(ready).await.is_err() {
        return Ok(());
    }

    let app = App {
        capture: Arc::new(Mutex::new(Capture::new(screen))),
        events: events.clone(),
        authority: address.to_string().into(),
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

    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = events.closed() => return Ok(()),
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

/// Whether `peer` is on a private network.
fn is_near(peer: SocketAddr) -> bool {
    matches!(peer.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_loopback())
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
    let own_host = headers
        .get(header::HOST)
        .is_some_and(|host| host.as_bytes() == app.authority.as_bytes());
    let own_origin = headers.get(header::ORIGIN).is_none_or(|origin| {
        origin.as_bytes().strip_prefix(b"http://") == Some(app.authority.as_bytes())
    });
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
