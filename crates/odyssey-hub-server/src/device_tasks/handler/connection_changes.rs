//! A unit is reached over a USB cable, over Bluetooth, or both, and links come and go while the
//! handler runs. These handle the control messages that attach or detach one. A cable change only
//! moves where the reports come from and never removes the device.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use odyssey_hub_common::events::DeviceEventKind;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::Hello;
use odyssey_usb::device::{MuxDevice, VmDevice};
use tracing::info;

use super::{DeviceHandler, Link, Owner, Radio, read_settings};
use crate::device_tasks::connection::firmware_identity;
use crate::device_tasks::messages::Message;
use crate::device_tasks::netcore_probe::spawn_packet_probes;
use crate::device_tasks::sensor_streams::SensorStreams;
use crate::device_tasks::tracking::CameraModels;

impl DeviceHandler {
    /// A dongle reached the unit.
    pub(super) async fn on_add_radio(
        &mut self,
        device: VmDevice,
        hub: MuxDevice,
        address: [u8; 6],
        owner: Owner,
    ) {
        let uuid = self.device.uuid;
        let is_streaming = self.links.radio().is_some_and(|radio| {
            Arc::ptr_eq(&radio.owner, &owner) && radio.link.sensors.is_running()
        });
        if is_streaming {
            info!("AddRadio for {uuid:02x?}: already streaming, ignoring redundant snapshot");
            return;
        }
        let ready = device.control_ready();
        let has_cable = self.links.cable().is_some();
        let mut link = Link::new(device.clone());
        if has_cable && ready && !self.is_in_image_mode() {
            // Never waits for this link while the cable works: the unit may be out of the
            // dongle's reach.
            link.sensors = SensorStreams::start_when_polled(device.clone(), uuid);
        }
        let replaced = self.links.add_radio(Radio {
            link,
            owner,
            controls: false,
            dongle: Some((hub, address)),
        });
        if let Some(old) = replaced {
            old.detach();
        }
        if has_cable {
            info!("AddRadio - keeping the BLE link of {uuid:02x?} next to its cable");
            return;
        }

        info!("AddRadio - {uuid:02x?} is reached over its BLE link");
        self.adopt_hello(device.hello());
        if ready {
            self.stream_timers.end_pause();
            self.follow_link(&device).await;
            if !self.image_reboot_required {
                // It may have been calibrated while it was away.
                self.read_cameras(&device).await;
            }
        }
        self.publish_state().await;
        self.probe_unknown_versions();
    }

    /// The unit was plugged in.
    pub(super) async fn on_add_cable(&mut self, device: VmDevice, dfu: bool) {
        let uuid = self.device.uuid;
        info!("AddCable - {uuid:02x?} is reached over its cable");

        // A unit that answered `Hello` on the cable is not stuck in image-only recovery,
        // which answers with RebootRequired instead, so a mere cable reconnect cannot clear
        // the flag but this can.
        self.image_reboot_required = false;
        self.adopt_hello(device.hello());
        if let Some(old) = self.links.add_cable(Link::new(device.clone()), dfu) {
            old.detach();
        }
        self.follow_link(&device).await;
        if !self.tracker.has_cameras() {
            self.read_cameras(&device).await;
        }
        // The scan set this when it queued the cable. A removal queued before it cleared it again.
        self.cable_in_use.store(true, Ordering::Relaxed);
        self.publish_state().await;
    }

    /// Follows the reports of `link`, which just became the one in use.
    async fn follow_link(&mut self, link: &VmDevice) {
        if self.image_reboot_required {
            return;
        }
        self.restore_exposure(link).await;
        self.start_streams_in_use().await;
    }

    /// Reads the camera calibration. Without one there is no aim, so the retry timer asks again
    /// after a read that failed.
    pub(super) async fn read_cameras(&mut self, link: &VmDevice) {
        if let Some(settings) = read_settings(link, self.device.uuid).await {
            self.tracker
                .set_cameras(CameraModels::from_settings(&settings));
        }
    }

    /// Takes the versions from the `Hello` of a link that just became the one in use: after a
    /// firmware update the handler still holds the ones from before.
    fn adopt_hello(&mut self, hello: &Hello) {
        let device = &mut self.device;
        if device.firmware_version != hello.firmware_version.core() {
            info!(
                "Updating the firmware version of {:02x?}: {:?} -> {}",
                device.uuid, device.firmware_version, hello.firmware_version
            );
        }
        device.firmware_version = hello.firmware_version.core();
        if let Some(identity) = firmware_identity(hello) {
            device.firmware_identity = identity;
        }
        device.bootloader_version = hello.bootloader_version.into();
        device.netcore_version = hello.netcore_version.into();
        device.netcore_known = hello.netcore_version.known().is_some();
    }

    /// Asks for the versions that a unit without a cable didn't say when it connected. With a
    /// cable, the scan asks.
    fn probe_unknown_versions(&self) {
        let is_unknown = self.device.netcore_version.known().is_none()
            || self.device.bootloader_version.known().is_none();
        if let Some(link) = self.links.in_use()
            && link.device.control_ready()
            && is_unknown
        {
            spawn_packet_probes(&self.self_tx, &link.device);
        }
    }

    pub(super) async fn on_net_core_version(&mut self, version: FirmwareVersion) {
        if self.device.netcore_version == version && self.device.netcore_known {
            return;
        }
        info!(
            "Net core of {:02x?} reports version {version}",
            self.device.uuid
        );
        self.device.netcore_version = version;
        self.device.netcore_known = true;
        self.send_device_update().await;
    }

    pub(super) async fn on_bootloader_version(&mut self, version: FirmwareVersion) {
        if self.device.bootloader_version == version {
            return;
        }
        info!(
            "Bootloader of {:02x?} reports version {version}",
            self.device.uuid
        );
        self.device.bootloader_version = version;
        self.send_device_update().await;
    }

    /// Ends the handler unless the unit is also reached over Bluetooth, where the streams are
    /// subscribed already, so reports keep flowing without a round trip.
    pub(super) async fn on_remove_cable(&mut self) -> ControlFlow<()> {
        let uuid = self.device.uuid;
        let Some(cable) = self.links.remove_cable() else {
            info!("RemoveCable - {uuid:02x?} lost its USB link before");
            return ControlFlow::Continue(());
        };
        cable.detach();
        if self.links.is_empty() {
            info!("RemoveCable - {uuid:02x?} has no other link, exiting");
            return ControlFlow::Break(());
        }
        info!("RemoveCable - {uuid:02x?} goes on over its BLE link");
        self.cable_in_use.store(false, Ordering::Relaxed);
        self.publish_state().await;
        self.probe_unknown_versions();
        ControlFlow::Continue(())
    }

    /// Ends the handler unless the unit is reached another way.
    pub(super) fn on_remove_radio(&mut self, owner: &Owner) -> ControlFlow<()> {
        let uuid = self.device.uuid;
        if let Some(radio) = self.links.remove_radio(owner) {
            info!("RemoveRadio - {uuid:02x?} lost its BLE link");
            radio.detach();
        }
        if self.links.is_empty() {
            info!("RemoveRadio - {uuid:02x?} has no other link, exiting");
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    /// Tells the device list and the event subscribers that the unit's links changed.
    async fn publish_state(&mut self) {
        self.send_device_update().await;
        self.context
            .emit_device_event(&self.device, DeviceEventKind::StateChanged);
    }

    /// Tells the server's device list about the unit's new metadata.
    async fn send_device_update(&mut self) {
        self.links.describe(&mut self.device);
        self.context
            .send_message(Message::UpdateDevice(self.device.clone()))
            .await;
    }
}
