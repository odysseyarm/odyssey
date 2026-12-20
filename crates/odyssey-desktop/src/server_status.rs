//! Follows the in-process hub server's status messages and turns them into [`ShellMessage`]s.
//!
//! A second app instance finds the hub socket taken, asks the running instance to raise its
//! window, and exits.

use std::io::ErrorKind;

use odyssey_hub_client::client::Client;
use odyssey_hub_common::config::ConfigCorruptionEvent;
use odyssey_hub_server::Message;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

/// Why the status stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServerExit {
    /// Another app instance owns the hub socket, so this one should close.
    AnotherInstanceRunning,
    /// The server stopped, failed to start, or hung up.
    Stopped,
}

/// What the shell has to act on, from the tokio side to the UI.
#[derive(Debug)]
pub(crate) enum ShellMessage {
    /// Config files that could not be read at startup.
    ConfigCorruptions(Vec<ConfigCorruptionEvent>),
    /// Another instance asked this one to raise its window.
    BringToFront,
    /// The status stream ended.
    Exit(ServerExit),
}

/// Asks the instance that already owns the hub socket to raise its window.
async fn bring_existing_instance_to_front() {
    let Ok(client) = Client::connect().await else {
        return;
    };
    if client.bring_to_front().await.is_ok() {
        tracing::info!("Successfully brought existing instance to front");
    } else {
        tracing::warn!("Failed to bring existing instance to front");
    }
}

fn report_corruptions(corruptions: &[ConfigCorruptionEvent]) {
    tracing::warn!(
        "Server started with {} corrupted config file(s)",
        corruptions.len()
    );
    for corruption in corruptions {
        tracing::warn!(
            "Config file corrupted: {:?} at '{}': {}. Using default values.",
            corruption.file_type,
            corruption.file_path,
            corruption.error_message
        );
    }
}

/// Applies the hub server's status messages until it stops. `server_ready`
/// turns true once the server listens, and every other outcome goes to `shell`.
pub(crate) async fn handle_server_status(
    mut receiver: UnboundedReceiver<Message>,
    shell: tokio::sync::mpsc::UnboundedSender<ShellMessage>,
    server_ready: watch::Sender<bool>,
) -> ServerExit {
    loop {
        match receiver.recv().await {
            Some(Message::ServerInit(Ok(corruptions))) => {
                if corruptions.is_empty() {
                    tracing::info!("Server started successfully");
                } else {
                    report_corruptions(&corruptions);
                    // A non-empty list opens the config-corruption dialog.
                    let _ = shell.send(ShellMessage::ConfigCorruptions(corruptions));
                }
                let _ = server_ready.send(true);
            }
            Some(Message::ServerInit(Err(e))) => {
                if e.kind() == ErrorKind::AddrInUse {
                    tracing::warn!("Another instance is already running. Bringing it to front...");
                    bring_existing_instance_to_front().await;
                    return ServerExit::AnotherInstanceRunning;
                }
                tracing::error!("Server start error: {}", e);
                return ServerExit::Stopped;
            }
            Some(Message::BringToFront) => {
                tracing::info!("Received BringToFront request");
                let _ = shell.send(ShellMessage::BringToFront);
            }
            Some(Message::Stop) => {
                tracing::info!("Server stopped");
                return ServerExit::Stopped;
            }
            None => {
                tracing::info!("Server channel closed");
                return ServerExit::Stopped;
            }
        }
    }
}
