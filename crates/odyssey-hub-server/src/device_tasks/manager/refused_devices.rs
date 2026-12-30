//! Devices that are plugged in, but that the system doesn't let the hub open. They are listed with
//! the reason, while the hub goes on trying.

use std::collections::HashSet;
use std::time::Duration;

use odyssey_hub_common::device::{Device, DeviceGate};
use odyssey_hub_common::dongle::DongleState;
use odyssey_usb::device::{MuxDevice, Session};
use odyssey_usb::find::UsbDevice;
use odyssey_usb::{Error, Refusal};
use tokio::time::{Instant, sleep};
use tracing::warn;

use super::bootloader_devices::cable_entry;
use super::{SCAN_INTERVAL, UsbDeviceManager, warn_if_slow};
use crate::device_list::Finder;
use crate::device_tasks::context::{DeviceAddress, DeviceTaskContext};
use crate::device_tasks::hub_manager::unserved_dongle;
use crate::device_tasks::messages::Message;

/// How long a device has to stay closed to us before the user hears of it. The system may still be
/// giving us access to one that was just plugged in, and a link of our own may still be closing.
const REFUSAL_GRACE: Duration = Duration::from_secs(1);

/// A device since it was first refused.
pub(super) struct Refused {
    since: Instant,
    listed: Option<Refusal>,
}

impl Default for Refused {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            listed: None,
        }
    }
}

impl Refused {
    /// Whether the device has to be listed now, or listed again with another reason.
    fn is_news(&mut self, refusal: Refusal) -> bool {
        if self.since.elapsed() < REFUSAL_GRACE || self.listed == Some(refusal) {
            return false;
        }
        self.listed = Some(refusal);
        true
    }

    pub(super) fn is_listed(&self) -> bool {
        self.listed.is_some()
    }
}

/// A unit or marker control board, with the UUID it is listed under.
#[derive(Default)]
pub(super) struct RefusedUnit {
    refused: Refused,
    uuid: Option<DeviceAddress>,
}

impl UsbDeviceManager {
    /// Lists a device that the system doesn't let us open. The next scan tries it again.
    pub(super) async fn on_refused_usb_device(
        &mut self,
        device: &UsbDevice,
        usb_id: &str,
        refusal: Refusal,
    ) {
        let mut unit = self.refused.remove(usb_id).unwrap_or_default();
        if unit.refused.is_news(refusal) {
            unit.uuid = self.list_refused(device, usb_id, refusal).await;
        }
        self.refused.insert(usb_id.to_owned(), unit);
    }

    async fn list_refused(
        &self,
        device: &UsbDevice,
        usb_id: &str,
        refusal: Refusal,
    ) -> Option<DeviceAddress> {
        let Some(uuid) = self.bootloader_uuid(device) else {
            warn!("USB device {usb_id} has no usable serial to list it under: {refusal}");
            return None;
        };
        warn!("Device {uuid:02x?} is listed without a connection: {refusal}");
        let entry = Device {
            gate: match refusal {
                Refusal::NoPermission => DeviceGate::NoUsbPermission,
                Refusal::InUse => DeviceGate::UsbInUse,
            },
            ..cable_entry(device, uuid)
        };
        self.context
            .send_message(Message::Found(Finder::RefusedCable, entry))
            .await;
        Some(uuid)
    }

    /// The system let us open the device.
    pub(super) async fn on_usb_device_opened(&mut self, usb_id: &str) {
        let unit = self.refused.remove(usb_id);
        self.unlist_refused(unit).await;
    }

    /// Forgets the devices that aren't plugged in any more.
    pub(super) async fn forget_unplugged_refused(&mut self, plugged: &HashSet<String>) {
        let gone: Vec<_> = self
            .refused
            .extract_if(|usb_id, _| !plugged.contains(usb_id))
            .map(|(_, unit)| unit)
            .collect();
        self.unlist_refused(gone).await;
    }

    async fn unlist_refused(&self, units: impl IntoIterator<Item = RefusedUnit>) {
        for uuid in units.into_iter().filter_map(|unit| unit.uuid) {
            self.context
                .send_message(Message::Lost(Finder::RefusedCable, uuid))
                .await;
        }
    }
}

/// Connects to a dongle. While the system doesn't let us open it, lists it and goes on trying.
pub(super) async fn open_dongle<C>(
    connect: impl Fn() -> C,
    serial: &str,
    context: &DeviceTaskContext,
    refused: &mut Refused,
) -> odyssey_usb::Result<Session<MuxDevice>>
where
    C: Future<Output = odyssey_usb::Result<Session<MuxDevice>>>,
{
    let name = format!("Dongle {serial}");
    loop {
        let refusal = match warn_if_slow(&name, connect()).await {
            Err(Error::Refused(refusal)) => refusal,
            connected => return connected,
        };
        if refused.is_news(refusal) {
            warn!("{name} is listed without a connection: {refusal}");
            context
                .send_message(unserved_dongle(serial.to_owned(), refused_state(refusal)))
                .await;
        }
        sleep(SCAN_INTERVAL).await;
    }
}

fn refused_state(refusal: Refusal) -> DongleState {
    match refusal {
        Refusal::NoPermission => DongleState::NoUsbPermission,
        Refusal::InUse => DongleState::UsbInUse,
    }
}

#[cfg(all(test, feature = "sim", target_os = "linux"))]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use odyssey_protocol::{ProductId, USB_VENDOR_ID};
    use odyssey_sim::{Command, DONGLE_UUID, Simulator, Target, UNIT_UUID};
    use odyssey_usb::find::made_up::MadeUp;
    use tokio::sync::{broadcast, mpsc, oneshot};

    use super::*;
    use crate::device_tasks::context::SavedSettings;
    use crate::device_tasks::device_handles::DeviceHandles;
    use crate::device_tasks::manager::direct_usb::{Probed, probe_session};
    use crate::device_tasks::manager::{serve_dongle, usb_id};

    fn context() -> (DeviceTaskContext, mpsc::Receiver<Message>) {
        let (message_channel, messages) = mpsc::channel(64);
        let events = broadcast::channel(16).0;
        let context = DeviceTaskContext::new(message_channel, events, SavedSettings::default());
        (context, messages)
    }

    fn tracker() -> UsbDevice {
        let device = MadeUp {
            vendor_id: USB_VENDOR_ID,
            product_id: ProductId::AtsPro as u16,
            serial: Some("010203040506"),
            address: 1,
            dfu_protocol: Some(1),
        };
        UsbDevice::from_info(device.info().expect("it is written")).expect("it is ours")
    }

    /// What a scan does with a tracker that it can't open.
    async fn refuse(manager: &mut UsbDeviceManager, tracker: &UsbDevice, refusal: Refusal) {
        let probed = Probed::Unconnectable {
            device: tracker.clone(),
            error: refusal.into(),
        };
        manager.on_probed(usb_id(tracker), probed).await;
        tokio::time::advance(SCAN_INTERVAL).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_tracker_that_stays_closed_is_listed_once_per_reason_until_it_is_unplugged() {
        let (context, mut messages) = context();
        let mut manager = UsbDeviceManager::new(context);
        let tracker = tracker();
        let mut listed = Vec::new();
        for refusal in [
            // One refusal can be a permission that comes late.
            Refusal::NoPermission,
            Refusal::NoPermission,
            Refusal::NoPermission,
            Refusal::InUse,
            Refusal::InUse,
        ] {
            refuse(&mut manager, &tracker, refusal).await;
            while let Ok(message) = messages.try_recv() {
                let Message::Found(Finder::RefusedCable, device) = message else {
                    panic!("it is only listed");
                };
                assert_eq!(device.uuid, [1, 2, 3, 4, 5, 6]);
                assert_eq!(device.product_id, ProductId::AtsPro as u16);
                listed.push(device.gate);
            }
            listed.push(DeviceGate::None);
        }
        assert_eq!(
            listed,
            [
                DeviceGate::None,
                DeviceGate::NoUsbPermission,
                DeviceGate::None,
                DeviceGate::None,
                DeviceGate::UsbInUse,
                DeviceGate::None,
                DeviceGate::None,
            ]
        );

        manager.scan(&[]).await;
        assert!(matches!(
            messages.try_recv(),
            Ok(Message::Lost(Finder::RefusedCable, [1, 2, 3, 4, 5, 6]))
        ));
        manager.scan(&[]).await;
        assert!(messages.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_tracker_that_can_be_opened_after_all_is_served() {
        let simulator = Simulator::new();
        simulator
            .handle()
            .execute(Command::UnitUsb { plugged: true })
            .await
            .unwrap();
        let (context, mut messages) = context();
        let mut manager = UsbDeviceManager::new(context);
        let tracker = tracker();
        for _ in 0..2 {
            refuse(&mut manager, &tracker, Refusal::NoPermission).await;
        }
        assert!(matches!(messages.try_recv(), Ok(Message::Found(..))));

        let unit = probe_session(simulator.connect_unit_usb(UNIT_UUID).await).await;
        manager.on_probed(usb_id(&tracker), unit).await;
        assert!(matches!(messages.try_recv(), Ok(Message::Connect(..))));
        assert!(matches!(
            messages.try_recv(),
            Ok(Message::Lost(Finder::RefusedCable, [1, 2, 3, 4, 5, 6]))
        ));
        assert!(manager.refused.is_empty());
    }

    async fn dongle_states(
        messages: &mut mpsc::Receiver<Message>,
        count: usize,
    ) -> Vec<DongleState> {
        let mut states = Vec::new();
        while states.len() < count {
            match messages.recv().await.expect("the dongle is served") {
                Message::DongleConnect(dongle, _) => states.push(dongle.state),
                Message::DongleDisconnect(_) => panic!("it is still plugged in"),
                _ => {}
            }
        }
        states
    }

    #[tokio::test(start_paused = true)]
    async fn a_dongle_that_can_be_opened_after_all_is_served() {
        const REFUSED: u32 = 3;

        let simulator = Simulator::new();
        simulator
            .handle()
            .execute_on(
                Target::dongle(DONGLE_UUID),
                Command::DongleUsb { plugged: true },
            )
            .await
            .unwrap();
        let (context, mut messages) = context();
        let (_shutdown, shutdown_rx) = oneshot::channel();
        tokio::spawn(async move {
            let attempts = AtomicU32::new(0);
            let connect = async || {
                if attempts.fetch_add(1, Ordering::Relaxed) < REFUSED {
                    return Err(Refusal::InUse.into());
                }
                simulator.connect_dongle(DONGLE_UUID).await
            };
            let handles = DeviceHandles::default();
            serve_dongle(connect, "serial".to_owned(), context, handles, shutdown_rx).await;
        });
        assert_eq!(
            dongle_states(&mut messages, 2).await,
            [DongleState::UsbInUse, DongleState::Ready]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_dongle_that_stays_closed_is_listed_until_it_is_unplugged() {
        let (context, mut messages) = context();
        let (shutdown, shutdown_rx) = oneshot::channel();
        let connect = || std::future::ready(Err(Refusal::NoPermission.into()));
        let handles = DeviceHandles::default();
        let task = tokio::spawn(serve_dongle(
            connect,
            "serial".to_owned(),
            context,
            handles,
            shutdown_rx,
        ));
        assert_eq!(
            dongle_states(&mut messages, 1).await,
            [DongleState::NoUsbPermission]
        );
        sleep(SCAN_INTERVAL * 5).await;
        assert!(messages.is_empty());
        shutdown.send(()).expect("the task goes on trying");
        assert!(matches!(
            messages.recv().await,
            Some(Message::DongleDisconnect(id)) if id == "serial"
        ));
        task.await.expect("the task ends");
    }
}
