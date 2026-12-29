use tokio::sync::broadcast;

use super::*;
use crate::device_tasks::context::SavedSettings;

const WAIT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn an_unserved_dongle_is_listed_without_a_live_channel_until_it_is_unplugged() {
    let (message_channel, mut messages) = mpsc::channel(8);
    let context = DeviceTaskContext::new(
        message_channel,
        broadcast::channel(8).0,
        SavedSettings::default(),
    );
    let (shutdown, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(list_unserved_dongle(
        context,
        "serial".to_owned(),
        DongleState::UpdateRequired,
        shutdown_rx,
    ));

    let message = tokio::time::timeout(WAIT, messages.recv())
        .await
        .expect("the dongle is listed");
    let Some(Message::DongleConnect(info, commands)) = message else {
        panic!("expected DongleConnect");
    };
    assert_eq!(info.id, "serial");
    assert_eq!(info.state, DongleState::UpdateRequired);
    assert!(commands.is_closed(), "no command may reach the dongle");

    shutdown.send(()).expect("the task is waiting");
    let message = tokio::time::timeout(WAIT, messages.recv())
        .await
        .expect("the dongle is unlisted");
    assert!(matches!(message, Some(Message::DongleDisconnect(id)) if id == "serial"));
    task.await.expect("the task ends");
}

#[cfg(feature = "sim")]
mod served {
    use std::sync::atomic::{AtomicBool, Ordering};

    use odyssey_protocol::v1::frame::{Item, Reader, Writer};
    use odyssey_protocol::v1::{
        BondedDevice, Capabilities, Channel, DeviceKind, DongleRequest, DongleResponse,
        DongleToHost, Error as WireError, Hello, HostToDongle,
    };
    use odyssey_protocol::{DeviceName, FirmwareVersion, List};
    use odyssey_usb::device::Session;
    use tokio_util::task::AbortOnDropHandle;

    use super::*;

    const TRANSFER_LIMIT: usize = 512;
    const SILENT_UNIT: DeviceAddress = [8; 6];
    const NO_UNITS: [DeviceAddress; 0] = [];

    /// A dongle that reports the units a test gives it. None of them answers. It has a bond
    /// with [`SILENT_UNIT`].
    #[derive(Clone)]
    struct FakeDongle {
        replies: mpsc::Sender<(Channel, Vec<u8>)>,
        /// Whether it fails at everything to do with its bonds.
        bonds_fail: Arc<AtomicBool>,
    }

    impl FakeDongle {
        async fn connect() -> (Self, MuxDevice) {
            let (outgoing, mut transfers) = mpsc::channel::<Vec<u8>>(64);
            let (replies, incoming) = mpsc::channel(64);
            let dongle = Self {
                replies,
                bonds_fail: Arc::default(),
            };
            let answers = dongle.clone();
            tokio::spawn(async move {
                while let Some(transfer) = transfers.recv().await {
                    for item in Reader::<HostToDongle>::new(Channel::Control, &transfer) {
                        let Item::Message(HostToDongle::Request { id, body }) = item else {
                            continue;
                        };
                        let key = body.key();
                        let result = answers.answer(&body);
                        answers
                            .send(&DongleToHost::Response { id, key, result })
                            .await;
                    }
                }
            });
            let session = MuxDevice::connect_simulated(
                odyssey_protocol::USB_INTERFACE_PROTOCOL,
                outgoing,
                incoming,
            )
            .await;
            let Ok(Session::Ready { device, .. }) = session else {
                panic!("the dongle connects");
            };
            (dongle, device)
        }

        async fn send(&self, message: &DongleToHost) {
            let mut buffer = [0; TRANSFER_LIMIT];
            let mut writer = Writer::new(&mut buffer, TRANSFER_LIMIT);
            writer.push(message).expect("fits one transfer");
            let transfer = writer.finish().to_vec();
            let _ = self.replies.send((Channel::Control, transfer)).await;
        }

        async fn reports(&self, units: &[DeviceAddress]) {
            let units = List(heapless::Vec::from_slice(units).expect("they fit"));
            self.send(&DongleToHost::DevicesChanged(units)).await;
        }

        fn answer(&self, request: &DongleRequest) -> Result<DongleResponse, WireError> {
            match request {
                DongleRequest::Hello(_) => Ok(DongleResponse::Hello(Hello::new(
                    DeviceKind::Dongle,
                    odyssey_protocol::ProductId::Mux as u16,
                    [9; 6],
                    FirmwareVersion::default(),
                    Capabilities::default(),
                    TRANSFER_LIMIT as u16,
                ))),
                DongleRequest::ListDevices => Ok(DongleResponse::Devices(List::default())),
                DongleRequest::ListBonds | DongleRequest::ClearBonds
                    if self.bonds_fail.load(Ordering::Relaxed) =>
                {
                    Err(WireError::Failed)
                }
                DongleRequest::ListBonds => {
                    let bond = BondedDevice {
                        addr: SILENT_UNIT,
                        name: DeviceName::default(),
                    };
                    let bonds = heapless::Vec::from_slice(&[bond]).expect("one fits");
                    Ok(DongleResponse::Bonds(List(bonds)))
                }
                DongleRequest::ClearBonds | DongleRequest::SubscribeDevices => {
                    Ok(DongleResponse::Ok)
                }
                _ => Err(WireError::Unsupported),
            }
        }
    }

    async fn next(messages: &mut mpsc::Receiver<Message>) -> Message {
        tokio::time::timeout(Duration::from_secs(60), messages.recv())
            .await
            .expect("the hub manager reports")
            .expect("the hub manager runs")
    }

    /// The dongle's next entry in the dongle list.
    async fn updated(messages: &mut mpsc::Receiver<Message>) -> DongleInfo {
        loop {
            if let Message::DongleUpdate(dongle) = next(messages).await {
                return dongle;
            }
        }
    }

    fn bonded(dongle: &DongleInfo) -> Vec<DeviceAddress> {
        let trackers = dongle.bonded_trackers.iter();
        trackers.map(|tracker| tracker.address).collect()
    }

    fn init(hub: MuxDevice) -> (HubManagerInit, mpsc::Receiver<Message>, oneshot::Sender<()>) {
        let (message_channel, messages) = mpsc::channel(64);
        let (shutdown, shutdown_rx) = oneshot::channel();
        let context = DeviceTaskContext::new(
            message_channel,
            broadcast::channel(8).0,
            SavedSettings::default(),
        );
        let init = HubManagerInit {
            hub,
            serial: "serial".to_owned(),
            context,
            device_handles: DeviceHandles::default(),
            shutdown: shutdown_rx,
        };
        (init, messages, shutdown)
    }

    #[tokio::test(start_paused = true)]
    async fn a_unit_that_cannot_be_served_is_listed_while_the_dongle_reaches_it() {
        let (dongle, hub) = FakeDongle::connect().await;
        let (init, mut messages, shutdown) = init(hub);
        let task = tokio::spawn(HubManager::serve(init));
        assert!(matches!(
            next(&mut messages).await,
            Message::DongleConnect(..)
        ));
        assert_eq!(updated(&mut messages).await.connected_devices, NO_UNITS);

        dongle.reports(&[SILENT_UNIT]).await;
        assert!(matches!(next(&mut messages).await,
            Message::Found(_, unit) if unit.uuid == SILENT_UNIT));
        assert_eq!(
            updated(&mut messages).await.connected_devices,
            [SILENT_UNIT]
        );
        dongle.reports(&[]).await;
        assert!(matches!(next(&mut messages).await,
            Message::Lost(_, uuid) if uuid == SILENT_UNIT));
        assert_eq!(updated(&mut messages).await.connected_devices, NO_UNITS);

        dongle.reports(&[SILENT_UNIT]).await;
        assert_eq!(
            updated(&mut messages).await.connected_devices,
            [SILENT_UNIT]
        );
        shutdown.send(()).expect("the dongle is served");
        assert!(matches!(
            next(&mut messages).await,
            Message::DongleDisconnect(_)
        ));
        assert!(matches!(next(&mut messages).await,
            Message::Lost(_, uuid) if uuid == SILENT_UNIT));
        task.await.expect("the task ends");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dongle_that_fails_to_list_its_bonds_keeps_the_ones_it_had() {
        let (dongle, hub) = FakeDongle::connect().await;
        let (init, mut messages, _shutdown) = init(hub);
        let _task = AbortOnDropHandle::new(tokio::spawn(HubManager::serve(init)));
        let Message::DongleConnect(connected, commands) = next(&mut messages).await else {
            panic!("expected DongleConnect");
        };
        assert_eq!(bonded(&connected), [SILENT_UNIT]);
        let clear_bonds = async || {
            let (reply, answer) = oneshot::channel();
            let sent = commands.send(DongleTaskMessage::ClearBonds { reply }).await;
            sent.expect("the hub manager runs");
            answer.await.expect("the hub manager answers")
        };
        assert_eq!(bonded(&updated(&mut messages).await), [SILENT_UNIT]);

        dongle.bonds_fail.store(true, Ordering::Relaxed);
        dongle.reports(&[]).await;
        assert_eq!(bonded(&updated(&mut messages).await), [SILENT_UNIT]);
        clear_bonds().await.expect_err("the dongle fails");
        dongle.reports(&[]).await;
        assert_eq!(bonded(&updated(&mut messages).await), [SILENT_UNIT]);

        dongle.bonds_fail.store(false, Ordering::Relaxed);
        clear_bonds().await.expect("the dongle clears them");
        assert_eq!(bonded(&updated(&mut messages).await), NO_UNITS);
        dongle.bonds_fail.store(true, Ordering::Relaxed);
        dongle.reports(&[]).await;
        assert_eq!(bonded(&updated(&mut messages).await), NO_UNITS);
    }
}
