//! The remote control's HTTPS server, on port 8765 of a private IPv4 address.
//!
//! It accepts only private IPv4 peers and requests for its own host and origin, gives each paired
//! device a token in a cookie, and forwards every request to the UI side as a `Request`.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

const MAX_BODY_BYTES: usize = 4 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause after an error that isn't about one connection, so that a lasting one can't spin.
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
const COOKIE_NAME: &str = "odyssey_remote";

#[derive(Clone)]
struct App {
    tx: tokio::sync::mpsc::Sender<super::Request>,
    authority: String,
}

pub(super) async fn run(
    ip: Ipv4Addr,
    tx: tokio::sync::mpsc::Sender<super::Request>,
) -> Result<(), String> {
    if !ip.is_private() {
        return Err("Choose a private IPv4 network.".into());
    }
    let addr = SocketAddr::from((ip, 8765));
    let (tls, fingerprint) = tokio::task::spawn_blocking(move || load_tls(ip))
        .await
        .map_err(|e| e.to_string())??;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|err| format!("cannot bind remote service to {addr}: {err}"))?;
    let app_state = App {
        tx: tx.clone(),
        authority: addr.to_string(),
    };
    let app = Router::new()
        .route("/", get(state))
        .route("/pair", post(pair))
        .route("/action", post(action))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            app_state.clone(),
            validate_origin,
        ))
        .with_state(app_state);
    let url = format!("https://{addr}");
    if tx
        .send(super::Request::Listening(url, fingerprint))
        .await
        .is_err()
    {
        return Ok(());
    }
    let acceptor = TlsAcceptor::from(tls);
    let mut connections = JoinSet::new();

    loop {
        tokio::select! {
            () = tx.closed() => return Ok(()),
            (stream, peer) = accept(&listener) => {
                if !matches!(peer.ip(), IpAddr::V4(ip) if ip.is_private())
                    || connections.len() >= 32
                {
                    drop(stream);
                    continue;
                }
                let acceptor = acceptor.clone();
                let app = app.clone();
                connections.spawn(async move {
                    serve_connection(stream, acceptor, app).await;
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// Waits for the next connection. A failed one doesn't stop the server: the error is about that
/// connection alone, or about something that can pass, such as too many open files.
async fn accept(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        match listener.accept().await {
            Ok(accepted) => return accepted,
            Err(error) if concerns_one_connection(error.kind()) => {}
            Err(error) => {
                tracing::warn!("The remote control could not accept a connection: {error}");
                tokio::time::sleep(ACCEPT_RETRY).await;
            }
        }
    }
}

fn concerns_one_connection(error: ErrorKind) -> bool {
    matches!(
        error,
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
    )
}

fn load_tls(ip: Ipv4Addr) -> Result<(Arc<ServerConfig>, String), String> {
    let (cert_bytes, key_bytes) = super::identity::load(ip)?;
    let certs = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("cannot parse remote certificate PEM: {err}"))?;
    let leaf = certs
        .first()
        .ok_or_else(|| "remote certificate PEM contains no certificates".to_owned())?;
    let fingerprint = Sha256::digest(leaf.as_ref())
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let key = PrivateKeyDer::from_pem_slice(&key_bytes)
        .map_err(|err| format!("cannot parse remote private key PEM: {err}"))?;
    #[expect(
        deprecated,
        reason = "aws-lc-rs has post-quantum algorithms, but it is C code that has to build for every system"
    )]
    let provider = Arc::new(ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| format!("invalid TLS protocol configuration: {err}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map(Arc::new)
        .map_err(|err| format!("invalid remote TLS certificate or key: {err}"))?;
    Ok((config, fingerprint))
}

async fn serve_connection(stream: TcpStream, acceptor: TlsAcceptor, app: Router) {
    let Ok(Ok(stream)) = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await else {
        return;
    };
    let mut http = hyper::server::conn::Http::new();
    http.http1_header_read_timeout(HEADER_TIMEOUT);
    let _ = http.serve_connection(stream, app).await;
}

async fn validate_origin(
    State(app): State<App>,
    request: Request<Body>,
    next: Next<Body>,
) -> Response {
    let valid_host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        == Some(app.authority.as_str());
    let expected_origin = format!("https://{}", app.authority);
    let valid_origin = match request.headers().get(header::ORIGIN) {
        Some(origin) => origin.as_bytes() == expected_origin.as_bytes(),
        None => request.method() == axum::http::Method::GET,
    };
    if !valid_host || !valid_origin {
        return plain(StatusCode::FORBIDDEN, "invalid host or origin");
    }
    match timeout(REQUEST_TIMEOUT, next.run(request)).await {
        Ok(mut response) => {
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
                .headers_mut()
                .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            response
        }
        Err(_) => plain(StatusCode::GATEWAY_TIMEOUT, "request timed out"),
    }
}

#[derive(Deserialize)]
struct PairBody {
    code: String,
    name: String,
}

async fn pair(State(app): State<App>, Form(pair): Form<PairBody>) -> Response {
    let token = hex::encode(rand::random::<[u8; 32]>());
    let (reply, response) = tokio::sync::oneshot::channel();
    if app
        .tx
        .send(super::Request::Pair {
            code: pair.code,
            name: pair.name,
            token: token.clone(),
            reply,
        })
        .await
        .is_err()
    {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable");
    }
    match timeout(REQUEST_TIMEOUT, response).await {
        Ok(Ok(super::Reply::Pending)) => {
            let mut result = axum::response::Redirect::to("/").into_response();
            let value = format!(
                "{COOKIE_NAME}={token}; Path=/; Max-Age=31536000; Secure; HttpOnly; SameSite=Strict"
            );
            if let Ok(value) = HeaderValue::from_str(&value) {
                result.headers_mut().insert(header::SET_COOKIE, value);
            }
            result
        }
        Ok(Ok(super::Reply::Unauthorized)) => super::web::page(&super::Reply::Error(
            "That code didn't work. Look at the code in Settings on the computer, then try again."
                .into(),
        )),
        Ok(Ok(super::Reply::Error(error))) => plain(StatusCode::BAD_REQUEST, &error),
        Ok(Ok(_)) => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unexpected host response",
        ),
        Ok(Err(_)) => plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable"),
        Err(_) => plain(StatusCode::GATEWAY_TIMEOUT, "host timed out"),
    }
}
async fn state(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(token) = cookie_token(&headers) else {
        return super::web::page(&super::Reply::Unauthorized);
    };
    let (reply, response) = tokio::sync::oneshot::channel();
    if app
        .tx
        .send(super::Request::State { token, reply })
        .await
        .is_err()
    {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable");
    }
    match timeout(REQUEST_TIMEOUT, response).await {
        Ok(Ok(reply)) => super::web::page(&reply),
        Ok(Err(_)) => plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable"),
        Err(_) => plain(StatusCode::GATEWAY_TIMEOUT, "host timed out"),
    }
}

#[derive(Deserialize)]
struct ActionBody {
    action: String,
    id: Option<String>,
}

async fn action(
    State(app): State<App>,
    headers: HeaderMap,
    Form(action): Form<ActionBody>,
) -> Response {
    let Some(token) = cookie_token(&headers) else {
        return plain(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let (reply, response) = tokio::sync::oneshot::channel();
    if app
        .tx
        .send(super::Request::Action {
            token,
            action: action.action,
            id: action.id,
            reply,
        })
        .await
        .is_err()
    {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable");
    }
    match timeout(REQUEST_TIMEOUT, response).await {
        Ok(Ok(super::Reply::Done | super::Reply::Unauthorized)) => {
            axum::response::Redirect::to("/").into_response()
        }
        Ok(Ok(error @ super::Reply::Error(_))) => super::web::page(&error),
        Ok(Ok(_)) => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unexpected host response",
        ),
        Ok(Err(_)) => plain(StatusCode::SERVICE_UNAVAILABLE, "host unavailable"),
        Err(_) => plain(StatusCode::GATEWAY_TIMEOUT, "host timed out"),
    }
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, value)| {
            (name.trim() == COOKIE_NAME && is_token(value.trim())).then(|| value.trim().to_owned())
        })
}

fn is_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn plain(status: StatusCode, message: &str) -> Response {
    (status, message.to_owned()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_that_breaks_early_does_not_pause_the_server() {
        assert!(concerns_one_connection(ErrorKind::ConnectionReset));
        assert!(concerns_one_connection(ErrorKind::ConnectionAborted));
        assert!(!concerns_one_connection(ErrorKind::Other));
    }
}
