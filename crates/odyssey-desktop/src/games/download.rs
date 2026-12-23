//! Fetches the games list and a game's zip file.
//!
//! Builds without the `games-download` feature contain no network code here and open no
//! connection.

use std::path::Path;

#[cfg(feature = "games-download")]
pub(super) use net::{archive, list};
use tokio::sync::watch;

use super::failure::{Failure, Reason};
use super::list::Listed;

#[cfg(not(feature = "games-download"))]
fn unsupported() -> Failure {
    Failure::new(Reason::Unreachable, "this build has no downloader")
}

#[cfg(not(feature = "games-download"))]
#[expect(clippy::unused_async, reason = "keeps the same call site")]
pub(super) async fn list() -> Result<Vec<Listed>, Failure> {
    Err(unsupported())
}

#[cfg(not(feature = "games-download"))]
#[expect(clippy::unused_async, reason = "keeps the same call site")]
pub(super) async fn archive(
    _url: &str,
    _size: u64,
    _dest: &Path,
    _progress: watch::Sender<u64>,
) -> Result<(), Failure> {
    Err(unsupported())
}

#[cfg(feature = "games-download")]
mod net {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt as _;

    use super::{Failure, Listed, Path, Reason, watch};
    use crate::games::archive::platform;
    use crate::games::list::parse;

    const LIST_URL: &str = "https://updates.odysseyarm.com/games/games.json";
    const MAX_LIST_BYTES: usize = 1024 * 1024;
    const LIST_TIMEOUT: Duration = Duration::from_secs(10);
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
    /// The longest silence a download survives. It has no overall deadline.
    const STALL_TIMEOUT: Duration = Duration::from_mins(1);
    /// Bytes between progress reports.
    const PROGRESS_STEP: u64 = 1_000_000;

    fn unreachable(error: impl std::fmt::Display) -> Failure {
        Failure::new(Reason::Unreachable, error)
    }

    fn damaged(detail: impl std::fmt::Display) -> Failure {
        Failure::new(Reason::Damaged, detail)
    }

    fn client() -> Result<reqwest::ClientBuilder, Failure> {
        if odyssey_hub_server::policy::offline() {
            return Err(unreachable("offline mode is on"));
        }
        Ok(reqwest::Client::builder()
            .user_agent(concat!("odyssey-desktop/", env!("ODYSSEY_BUILD_VERSION")))
            .https_only(true)
            .connect_timeout(CONNECT_TIMEOUT))
    }

    pub(in crate::games) async fn list() -> Result<Vec<Listed>, Failure> {
        let client = client()?
            .timeout(LIST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(unreachable)?;
        let mut response = client.get(LIST_URL).send().await.map_err(unreachable)?;
        if !response.status().is_success() {
            return Err(unreachable(response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            if chunk.len() > MAX_LIST_BYTES - body.len() {
                return Err(unreachable("the games list is too large"));
            }
            body.extend_from_slice(&chunk);
        }
        parse(&body, &platform()).map_err(unreachable)
    }

    /// Downloads exactly `size` bytes into `dest`. GitHub redirects release downloads, so this
    /// follows redirects, to HTTPS only.
    pub(in crate::games) async fn archive(
        url: &str,
        size: u64,
        dest: &Path,
        progress: watch::Sender<u64>,
    ) -> Result<(), Failure> {
        let client = client()?
            .read_timeout(STALL_TIMEOUT)
            .build()
            .map_err(unreachable)?;
        let response = client
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(unreachable)?;
        save(response, size, dest, progress).await
    }

    async fn save(
        mut response: reqwest::Response,
        size: u64,
        dest: &Path,
        progress: watch::Sender<u64>,
    ) -> Result<(), Failure> {
        let disk = |error| Failure::new(Reason::Disk, error);
        if response
            .content_length()
            .is_some_and(|length| length != size)
        {
            return Err(damaged("the download has an unexpected size"));
        }
        let mut file = tokio::fs::File::create(dest).await.map_err(disk)?;
        let mut received = 0;
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            if chunk.len() as u64 > size - received {
                return Err(damaged(format!("the download is larger than {size} bytes")));
            }
            file.write_all(&chunk).await.map_err(disk)?;
            let before = received / PROGRESS_STEP;
            received += chunk.len() as u64;
            if received / PROGRESS_STEP != before {
                progress.send_replace(received);
            }
        }
        file.flush().await.map_err(disk)?;
        if received != size {
            return Err(damaged(format!(
                "the download has {received} bytes, but {size} were expected"
            )));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::io::{Read as _, Write as _};

        use super::*;

        /// A response from a local server that sends `raw`, then closes.
        async fn response(raw: &'static [u8]) -> reqwest::Response {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                stream.write_all(raw).unwrap();
            });
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{address}/game.zip"))
                .send()
                .await
                .unwrap();
            server.join().unwrap();
            response
        }

        #[tokio::test]
        async fn only_the_listed_number_of_bytes_is_accepted() {
            const CHUNKED: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n";
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("game.zip");
            for (size, ok) in [(3, false), (4, true), (5, false)] {
                let (progress, _) = watch::channel(0);
                let saved = save(response(CHUNKED).await, size, &dest, progress).await;
                assert_eq!(saved.is_ok(), ok, "{size}: {saved:?}");
            }
        }
    }
}
