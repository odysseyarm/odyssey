use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::device_tasks::{DongleInfo, DongleTaskMessage};

/// Why a dongle accessory request failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DongleRequestError {
    #[error("Dongle '{0}' unavailable")]
    Unavailable(String),
    #[error("Dongle '{0}' disconnected")]
    Disconnected(String),
    #[error("Dongle '{0}' accessory request timed out")]
    TimedOut(String),
    #[error("{0}")]
    Unexpected(&'static str),
    #[error(transparent)]
    Usb(#[from] odyssey_usb::Error),
}

impl DongleRequestError {
    /// Whether the same request can succeed if sent again shortly: the accessory was not seen
    /// yet, the link dropped during setup, or the dongle was busy. A timeout does not count,
    /// because the request already spent its whole time on the radio.
    pub(crate) fn retryable(&self) -> bool {
        use odyssey_protocol::accessory::Error as Accessory;
        matches!(
            self,
            Self::Usb(
                odyssey_usb::Error::Busy
                    | odyssey_usb::Error::Accessory(
                        Accessory::UnknownPeer | Accessory::Disconnected | Accessory::Busy
                    )
            )
        )
    }
}

type Entry = (DongleInfo, mpsc::Sender<DongleTaskMessage>);

/// The connected dongles, each with the channel that reaches its task.
///
/// Cloning shares the list. Dongles are identified by their USB serial number.
/// No method holds the lock across an await.
#[derive(Clone, Default)]
pub(crate) struct DongleList(Arc<Mutex<Vec<Entry>>>);

impl DongleList {
    pub(crate) fn snapshot(&self) -> Vec<DongleInfo> {
        self.0.lock().iter().map(|(info, _)| info.clone()).collect()
    }

    /// The channel to a dongle's task, if the dongle is listed.
    pub(crate) fn task_sender(&self, id: &str) -> Option<mpsc::Sender<DongleTaskMessage>> {
        let entries = self.0.lock();
        let (_, sender) = entries.iter().find(|(info, _)| info.id == id)?;
        Some(sender.clone())
    }

    /// Sends an accessory command to the task of the dongle with `id` and waits for its
    /// reply. A dongle that is not listed or has gone away fails the request: no other
    /// dongle takes it.
    pub(crate) async fn accessory_request(
        &self,
        id: &str,
        command: odyssey_protocol::accessory::Command,
    ) -> Result<odyssey_protocol::accessory::Reply, DongleRequestError> {
        self.request(id, |reply| DongleTaskMessage::Accessory { command, reply })
            .await
    }

    pub(crate) async fn marker_ota_exchange(
        &self,
        id: &str,
        request: odyssey_protocol::v1::MarkerOtaExchange,
    ) -> Result<odyssey_protocol::v1::MarkerOtaReply, String> {
        let request = Box::new(request);
        self.request(id, |reply| DongleTaskMessage::MarkerOta { request, reply })
            .await
            .map_err(|error| error.to_string())
    }

    /// The marker boards the dongle with `id` is paired with, the oldest pairing first, or `None`
    /// if its firmware can't tell.
    pub(crate) async fn accessory_bonds(
        &self,
        id: &str,
    ) -> Result<Option<Vec<[u8; 6]>>, DongleRequestError> {
        self.request(id, |reply| DongleTaskMessage::ListAccessoryBonds { reply })
            .await
    }

    pub(crate) async fn remove_accessory_bond(
        &self,
        id: &str,
        address: [u8; 6],
    ) -> Result<(), DongleRequestError> {
        self.request(id, |reply| DongleTaskMessage::RemoveAccessoryBond {
            address,
            reply,
        })
        .await
    }

    async fn request<T>(
        &self,
        id: &str,
        command: impl FnOnce(tokio::sync::oneshot::Sender<odyssey_usb::Result<T>>) -> DongleTaskMessage,
    ) -> Result<T, DongleRequestError> {
        let sender = self
            .task_sender(id)
            .ok_or_else(|| DongleRequestError::Unavailable(id.to_owned()))?;
        let (reply, response) = tokio::sync::oneshot::channel();
        let operation = async {
            sender
                .send(command(reply))
                .await
                .map_err(|_closed| DongleRequestError::Disconnected(id.to_owned()))?;
            Ok(response
                .await
                .map_err(|_closed| DongleRequestError::Disconnected(id.to_owned()))??)
        };
        tokio::time::timeout(
            std::time::Duration::from_millis(
                odyssey_protocol::accessory::REQUEST_TIMEOUT_MILLIS + 5_000,
            ),
            operation,
        )
        .await
        .map_err(|_elapsed| DongleRequestError::TimedOut(id.to_owned()))?
    }

    pub(crate) async fn subscribe_accessory_events(
        &self,
        id: &str,
    ) -> Result<tokio::sync::broadcast::Receiver<odyssey_protocol::accessory::Event>, String> {
        let sender = self
            .task_sender(id)
            .ok_or_else(|| format!("Dongle '{id}' unavailable"))?;
        let (reply, response) = tokio::sync::oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            sender
                .send(DongleTaskMessage::SubscribeAccessoryEvents { reply })
                .await
                .map_err(|_closed| format!("Dongle '{id}' disconnected"))?;
            response
                .await
                .map_err(|_closed| format!("Dongle '{id}' disconnected"))?
        })
        .await
        .map_err(|_elapsed| format!("Dongle '{id}' event subscription timed out"))?
    }

    /// Adds a dongle, or replaces the listed one with the same id.
    pub(crate) fn upsert(&self, info: DongleInfo, commands: mpsc::Sender<DongleTaskMessage>) {
        let mut entries = self.0.lock();
        match entries.iter().position(|(listed, _)| listed.id == info.id) {
            Some(index) => entries[index] = (info, commands),
            None => entries.push((info, commands)),
        }
    }

    /// Replaces the listed info of a dongle, keeping its channel. A dongle that
    /// is not listed stays unlisted: only a connect adds one.
    pub(crate) fn update(&self, info: DongleInfo) {
        let mut entries = self.0.lock();
        if let Some((listed, _)) = entries.iter_mut().find(|(listed, _)| listed.id == info.id) {
            *listed = info;
        }
    }

    pub(crate) fn remove(&self, id: &str) {
        self.0.lock().retain(|(info, _)| info.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dongle(id: &str, connected: usize) -> DongleInfo {
        DongleInfo {
            id: id.to_owned(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
            connected_devices: vec![[0; 6]; connected],
            bonded_devices: Vec::new(),
            state: crate::device_tasks::DongleState::Ready,
        }
    }

    #[test]
    fn update_never_adds_and_upsert_replaces() {
        let list = DongleList::default();
        list.update(dongle("a", 1));
        assert!(list.snapshot().is_empty());

        let (commands, _received) = mpsc::channel(1);
        list.upsert(dongle("a", 1), commands.clone());
        list.upsert(dongle("a", 2), commands);
        list.update(dongle("b", 3));

        let snapshot = list.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].connected_devices.len(), 2);
        assert!(list.task_sender("a").is_some());
        assert!(list.task_sender("b").is_none());
    }

    #[test]
    fn remove_drops_only_the_matching_dongle() {
        let list = DongleList::default();
        let (commands, _received) = mpsc::channel(1);
        list.upsert(dongle("a", 0), commands.clone());
        list.upsert(dongle("b", 0), commands);

        list.remove("a");
        list.remove("missing");

        let ids: Vec<_> = list.snapshot().into_iter().map(|info| info.id).collect();
        assert_eq!(ids, ["b"]);
    }

    #[tokio::test]
    async fn unplugged_selection_never_uses_another_radio() {
        let list = DongleList::default();
        let (commands, mut received) = mpsc::channel(1);
        list.upsert(dongle("other", 0), commands);
        let error = list
            .accessory_request(
                "selected",
                odyssey_protocol::accessory::Command::Capabilities(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("selected"));
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn unplug_wakes_in_flight_accessory_wait() {
        let list = DongleList::default();
        let (commands, mut received) = mpsc::channel(1);
        list.upsert(dongle("selected", 0), commands);
        let request_list = list.clone();
        let request = tokio::spawn(async move {
            request_list
                .accessory_request(
                    "selected",
                    odyssey_protocol::accessory::Command::Capabilities(),
                )
                .await
        });
        let in_flight = received.recv().await.unwrap();
        list.remove("selected");
        drop(in_flight);
        drop(received);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), request)
            .await
            .unwrap()
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("disconnected"));
    }

    #[test]
    fn only_passing_accessory_failures_are_retried() {
        use odyssey_protocol::accessory::Error as Accessory;
        let failed = |error| DongleRequestError::Usb(odyssey_usb::Error::Accessory(error));
        assert!(failed(Accessory::UnknownPeer).retryable());
        assert!(failed(Accessory::Disconnected).retryable());
        assert!(!failed(Accessory::Timeout).retryable());
        assert!(!failed(Accessory::Security).retryable());
        assert!(!failed(Accessory::InvalidProfile).retryable());
        assert!(!DongleRequestError::Unavailable("gone".into()).retryable());
    }
}
