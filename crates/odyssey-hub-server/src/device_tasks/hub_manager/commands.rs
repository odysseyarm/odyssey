//! Routing of a dongle's commands: accessory requests go to the dongle at once, and pairing
//! and bond commands queue for the hub manager.

use odyssey_hub_server_interface::DonglePairing;
use odyssey_usb::device::{MuxDevice, VmDevice};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::super::messages::{AccessoryReply, DongleTaskMessage, Reply};

pub(super) enum ControlCommand {
    StartPairing {
        timeout_ms: u32,
        reply: Reply<()>,
    },
    CancelPairing {
        reply: Reply<()>,
    },
    PairTracker {
        tracker: VmDevice,
        reply: Reply<DonglePairing>,
    },
    ClearBonds {
        reply: Reply<()>,
    },
}

impl ControlCommand {
    fn reject(self) {
        let error = "Dongle control command queue unavailable".into();
        match self {
            Self::StartPairing { reply, .. }
            | Self::CancelPairing { reply }
            | Self::ClearBonds { reply } => {
                let _ = reply.send(Err(error));
            }
            Self::PairTracker { reply, .. } => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

/// Starts a task that splits a dongle's commands by kind, so tracker setup and control polling
/// cannot delay fresh marker lease commands.
///
/// Accessory and marker OTA requests go to the dongle at once, concurrently. Pairing and bond
/// commands go to the returned channel for the hub manager, and are refused while it is full.
/// Dropping the guard stops the task.
pub(super) fn dispatch(
    hub: MuxDevice,
    mut commands: mpsc::Receiver<DongleTaskMessage>,
) -> (mpsc::Receiver<ControlCommand>, DropGuard) {
    let (control_tx, control_rx) = mpsc::channel(super::DONGLE_COMMAND_CHANNEL_CAPACITY);
    let cancel = CancellationToken::new();
    let lifetime = cancel.clone().drop_guard();
    tokio::spawn(async move {
        let mut requests = JoinSet::new();
        loop {
            let command = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                _ = requests.join_next(), if !requests.is_empty() => continue,
                command = commands.recv() => match command {
                    Some(command) => command,
                    None => break,
                },
            };
            let control = match command {
                DongleTaskMessage::Accessory { command, reply } => {
                    let hub = hub.clone();
                    dispatch_accessory(&mut requests, reply, async move {
                        hub.accessory_request(command).await
                    });
                    continue;
                }
                DongleTaskMessage::MarkerOta { request, reply } => {
                    let hub = hub.clone();
                    dispatch_accessory(&mut requests, reply, async move {
                        hub.marker_ota_exchange(*request).await
                    });
                    continue;
                }
                DongleTaskMessage::ListAccessoryBonds { reply } => {
                    let hub = hub.clone();
                    dispatch_accessory(&mut requests, reply, async move {
                        hub.list_accessory_bonds().await
                    });
                    continue;
                }
                DongleTaskMessage::RemoveAccessoryBond { address, reply } => {
                    let hub = hub.clone();
                    dispatch_accessory(&mut requests, reply, async move {
                        hub.remove_accessory_bond(address).await
                    });
                    continue;
                }
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    let _ = reply.send(Ok(hub.subscribe_accessory_events()));
                    continue;
                }
                DongleTaskMessage::StartPairing { timeout_ms, reply } => {
                    ControlCommand::StartPairing { timeout_ms, reply }
                }
                DongleTaskMessage::CancelPairing { reply } => {
                    ControlCommand::CancelPairing { reply }
                }
                DongleTaskMessage::PairTracker { tracker, reply } => {
                    ControlCommand::PairTracker { tracker, reply }
                }
                DongleTaskMessage::ClearBonds { reply } => ControlCommand::ClearBonds { reply },
            };
            if let Err(error) = control_tx.try_send(control) {
                error.into_inner().reject();
            }
        }
    });
    (control_rx, lifetime)
}

fn dispatch_accessory<T: Send + 'static>(
    requests: &mut JoinSet<()>,
    mut reply: AccessoryReply<T>,
    operation: impl Future<Output = odyssey_usb::Result<T>> + Send + 'static,
) {
    if reply.is_closed() {
        return;
    }
    if requests.len() >= odyssey_protocol::accessory::MAX_PENDING_REQUESTS {
        let _ = reply.send(Err(odyssey_usb::Error::Accessory(
            odyssey_protocol::accessory::Error::Busy,
        )));
        return;
    }
    requests.spawn(async move {
        let result = tokio::select! {
            () = reply.closed() => return,
            result = operation => result,
        };
        let _ = reply.send(result);
    });
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use odyssey_protocol::USB_INTERFACE_PROTOCOL;
    use odyssey_protocol::accessory::{Command, Completion, Error};
    use odyssey_protocol::v1::frame::{Item, Reader, Writer};
    use odyssey_protocol::v1::{
        Capabilities, Channel, DeviceKind, DongleRequest, DongleResponse, DongleToHost, Hello,
        HostToDongle,
    };
    use odyssey_usb::device::Session;
    use tokio::sync::oneshot;

    use super::*;

    const TRANSFER_LIMIT: usize = 512;

    fn transfer(message: &DongleToHost) -> (Channel, Vec<u8>) {
        let mut buffer = [0; TRANSFER_LIMIT];
        let mut writer = Writer::new(&mut buffer, TRANSFER_LIMIT);
        writer
            .push(message)
            .expect("a dongle message fits one transfer");
        (Channel::Control, writer.finish().to_vec())
    }

    async fn request(requests: &mut mpsc::Receiver<Vec<u8>>) -> (u16, DongleRequest) {
        let bytes = requests.recv().await.expect("the host sent a message");
        let Some(Item::Message(HostToDongle::Request { id, body })) =
            Reader::<HostToDongle>::new(Channel::Control, &bytes).next()
        else {
            panic!("expected a dongle request, got {bytes:?}");
        };
        (id, body)
    }

    #[tokio::test]
    async fn blocked_tracker_control_does_not_block_marker_write_ack() {
        let (outgoing, mut requests) = mpsc::channel(8);
        let (replies, incoming) = mpsc::channel(8);
        let connecting = tokio::spawn(MuxDevice::connect_simulated(
            USB_INTERFACE_PROTOCOL,
            outgoing,
            incoming,
        ));
        let (id, body) = request(&mut requests).await;
        assert!(matches!(body, DongleRequest::Hello(_)));
        let hello = Hello::new(
            DeviceKind::Dongle,
            0x5212,
            [9; 6],
            odyssey_protocol::FirmwareVersion::Unknown,
            Capabilities::default(),
            512,
        );
        replies
            .send(transfer(&DongleToHost::Response {
                id,
                key: body.key(),
                result: Ok(DongleResponse::Hello(hello)),
            }))
            .await
            .unwrap();
        let Ok(Session::Ready { device: hub, .. }) = connecting.await.unwrap() else {
            panic!("the simulated dongle connects");
        };
        let (commands_tx, commands_rx) = mpsc::channel(32);
        let (_blocked_tracker_commands, _lifetime) = dispatch(hub, commands_rx);
        for _ in 0..=super::super::DONGLE_COMMAND_CHANNEL_CAPACITY {
            let (reply, _) = oneshot::channel();
            commands_tx
                .send(DongleTaskMessage::StartPairing {
                    timeout_ms: 1000,
                    reply,
                })
                .await
                .unwrap();
        }
        let (abandoned_reply, abandoned_answer) = oneshot::channel();
        drop(abandoned_answer);
        commands_tx
            .send(DongleTaskMessage::Accessory {
                command: Command::MarkerDemand {
                    address: [9; 6],
                    active: true,
                },
                reply: abandoned_reply,
            })
            .await
            .unwrap();
        let (reply, answer) = oneshot::channel();
        commands_tx
            .send(DongleTaskMessage::Accessory {
                command: Command::MarkerDemand {
                    address: [1; 6],
                    active: true,
                },
                reply,
            })
            .await
            .unwrap();
        let proof = async {
            let (id, body) = request(&mut requests).await;
            let key = body.key();
            let DongleRequest::Accessory(sent) = body else {
                panic!("unexpected dongle request: {body:?}");
            };
            assert_eq!(
                sent.command,
                Command::MarkerDemand {
                    address: [1; 6],
                    active: true
                }
            );
            replies
                .send(transfer(&DongleToHost::Response {
                    id,
                    key,
                    result: Ok(DongleResponse::Ok),
                }))
                .await
                .unwrap();
            replies
                .send(transfer(&DongleToHost::AccessoryCompletion(Completion {
                    id: sent.id,
                    result: Err(Error::NotConnected),
                })))
                .await
                .unwrap();
            let error = answer.await.unwrap().unwrap_err();
            assert!(error.to_string().contains("not connected"));
        };
        tokio::time::timeout(std::time::Duration::from_secs(1), proof)
            .await
            .unwrap();
    }
}
