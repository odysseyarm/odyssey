use std::time::Duration;

use futures::stream::{self, Stream};
#[cfg(not(windows))]
use interprocess::local_socket::tokio::prelude::LocalSocketStream as ClientStream;
use interprocess::local_socket::traits::tokio::Listener as _;
#[cfg(not(windows))]
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, NameType as _, ToFsName as _,
    ToNsName as _,
};
#[cfg(target_os = "windows")]
use interprocess::os::windows::{
    local_socket::ListenerOptionsExt,
    security_descriptor::{AsSecurityDescriptorMutExt, SecurityDescriptor},
};
use odyssey_hub_server_interface::{SOCKET_NAME, SOCKET_PATH};
use tokio::sync::mpsc;

use crate::{LocalSocketStream, Message, ServerError};

/// How long a listener may keep retrying to reclaim a stale socket name.
const RECLAIM_MAX_SPIN_TIME: Duration = Duration::from_millis(500);
/// How long to wait after a connection could not be accepted.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// Whether a hub owns the socket.
#[cfg(not(windows))]
async fn has_owner(name: &Name<'static>, _namespaced: &str) -> bool {
    ClientStream::connect(name.clone()).await.is_ok()
}

/// Whether a hub owns the pipe. A frozen hub leaves it busy, and connecting by name would wait
/// for that hub forever, so this doesn't wait: a busy pipe has an owner.
#[cfg(windows)]
async fn has_owner(_name: &Name<'static>, namespaced: &str) -> bool {
    use interprocess::ConnectWaitMode;
    use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
    use interprocess::os::windows::named_pipe::tokio::DuplexPipeStream;

    let connected = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(
        format!(r"\\.\pipe\{namespaced}"),
        ConnectWaitMode::Timeout(Duration::ZERO),
    )
    .await;
    match connected {
        Ok(_) => true,
        Err(error) => error.kind() == std::io::ErrorKind::TimedOut,
    }
}

/// Claims the hub's local socket and yields the connections made to it.
///
/// Fails with [`ServerError::SocketAlreadyInUse`] when another hub answers on the
/// socket. Every failure is also reported to the app as `Message::ServerInit`.
pub(crate) async fn bind_local_socket(
    app_sender: &mpsc::UnboundedSender<Message>,
) -> Result<
    (
        Name<'static>,
        impl Stream<Item = std::io::Result<LocalSocketStream>>,
    ),
    ServerError,
> {
    let name = if GenericNamespaced::is_supported() {
        SOCKET_NAME
            .to_ns_name::<GenericNamespaced>()
            .map_err(|error| report_error(error, app_sender))?
    } else {
        SOCKET_PATH
            .to_fs_name::<GenericFilePath>()
            .map_err(|error| report_error(error, app_sender))?
    };

    if has_owner(&name, SOCKET_NAME).await {
        let _ = app_sender.send(Message::ServerInit(Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "Another instance is already running",
        ))));
        return Err(ServerError::SocketAlreadyInUse);
    }

    // No hub answered, so the name is free. On Unix bind() still fails with AddrInUse
    // when a hub that crashed or was killed left its socket file behind, and nothing
    // else unlinks it. try_overwrite reclaims such a stale name (unlink and rebind).
    // max_spin_time bounds that retry loop under real contention.
    let listener_opts = ListenerOptions::new()
        .name(name.clone())
        .try_overwrite(true)
        .max_spin_time(RECLAIM_MAX_SPIN_TIME);
    #[cfg(target_os = "windows")]
    #[expect(
        unsafe_code,
        reason = "interprocess exposes DACL setup only as an unsafe fn"
    )]
    let listener_opts = {
        let mut sd = SecurityDescriptor::new().map_err(|error| report_error(error, app_sender))?;
        // SAFETY: set_dacl's contract applies only to a non-null ACL pointer. A null
        // pointer installs a null DACL, which grants every user access to the pipe.
        unsafe {
            sd.set_dacl(std::ptr::null_mut(), false)
                .map_err(|error| report_error(error, app_sender))?;
        }
        listener_opts.security_descriptor(sd)
    };
    let listener = match listener_opts.create_tokio() {
        Ok(listener) => listener,
        Err(error) => return Err(report_error(error, app_sender)),
    };
    let connections = stream::unfold(listener, |listener| async {
        let connection = accepted(|| listener.accept()).await;
        Some((Ok(LocalSocketStream::new(connection)), listener))
    });
    Ok((name, connections))
}

/// The next connection. The server would end with the first error, which can be one that passes,
/// such as too many open files.
async fn accepted<T, F>(accept: impl Fn() -> F) -> T
where
    F: Future<Output = std::io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(connection) => return connection,
            Err(error) => {
                tracing::warn!("Can't accept a connection from an app, trying again: {error}");
                tokio::time::sleep(ACCEPT_RETRY).await;
            }
        }
    }
}

fn report_error(error: std::io::Error, app_sender: &mpsc::UnboundedSender<Message>) -> ServerError {
    let _ = app_sender.send(Message::ServerInit(Err(std::io::Error::new(
        error.kind(),
        error.to_string(),
    ))));
    ServerError::from(error)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_fails_does_not_end_the_server() {
        let failures = Cell::new(3);
        let accept = async || match failures.replace(failures.get() - 1) {
            0 => Ok("connection"),
            _ => Err(std::io::Error::other("too many open files")),
        };
        assert_eq!(accepted(accept).await, "connection");
    }

    /// A frozen hub never accepts, so on Windows its pipe stays busy after the first connection.
    #[tokio::test]
    async fn a_hub_that_never_accepts_still_owns_the_socket() {
        if !GenericNamespaced::is_supported() {
            return;
        }
        let namespaced = format!("@odyhub-test-{}.sock", std::process::id());
        let name = namespaced
            .clone()
            .to_ns_name::<GenericNamespaced>()
            .expect("valid name");
        assert!(!has_owner(&name, &namespaced).await);
        let _frozen = ListenerOptions::new()
            .name(name.clone())
            .create_tokio()
            .expect("binds");
        for _ in 0..3 {
            let owned = tokio::time::timeout(Duration::from_secs(5), has_owner(&name, &namespaced));
            assert!(owned.await.expect("answers without the hub's help"));
        }
    }
}
