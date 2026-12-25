//! A unit can be reachable over USB control, over a BLE mux for events, or both, and
//! links come and go while the handler runs. These handle the control messages that
//! attach or detach one, and keep the unit's capabilities and transport in step.
//!
//! Firmware with automatic transport selection streams over USB while plugged in and
//! over BLE otherwise, keeping the BLE connection up the whole time. Its handler keeps
//! that BLE link as a standby next to USB, so a cable change only moves where reports
//! come from and never removes the device.

use std::ops::ControlFlow;
use std::sync::Arc;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::events::DeviceEventKind;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::{Hello, TransportMode};
use odyssey_usb::device::{MuxDevice, VmDevice};
use tracing::{info, warn};

use super::{CALL_TIMEOUT, DeviceHandler, SLOW_CALL_TIMEOUT, StandbyLink};
use crate::device_tasks::connection::{firmware_identity, gate, streams_refused};
use crate::device_tasks::messages::Message;
use crate::device_tasks::netcore_probe::spawn_packet_probes;
use crate::device_tasks::sensor_streams::SensorStreams;
use crate::device_tasks::tracking::CameraModels;
use crate::device_tasks::transport_selection::TransportSelection;

fn adopt_components(device: &mut Device, hello: &Hello) {
    device.bootloader_version = hello.bootloader_version.into();
    device.netcore_version = hello.netcore_version.into();
    device.netcore_known = hello.netcore_version.known().is_some();
}

impl DeviceHandler {
    pub(super) async fn on_add_events_device(
        &mut self,
        events_device: VmDevice,
        hub: MuxDevice,
        address: [u8; 6],
        owner: Arc<()>,
    ) {
        let uuid = self.device.uuid;
        self.hub_device = Some((hub, address));
        if !events_device.control_ready() {
            if self.connections.control_device.is_none() {
                adopt_components(&mut self.device, events_device.hello());
                self.connections.events_device = Some(events_device);
                self.events_owner = Some(owner);
                self.device.gate = DeviceGate::UpdateRequired;
                self.device.events_connected = false;
                self.device.events_transport = EventsTransport::Bluetooth;
                self.sensors.stop();
                self.send_device_update().await;
                self.emit_state_changed();
            } else {
                self.attach_standby(events_device, owner).await;
            }
            return;
        }
        let previous_gate = self.device.gate;
        self.device.gate = gate(events_device.hello());
        let gate_changed = self.device.gate != previous_gate;
        if TransportSelection::for_hello(events_device.hello()) == TransportSelection::Automatic {
            self.set_transport_selection(TransportSelection::Automatic);
        }
        if self.transport_selection() == TransportSelection::Automatic
            && self.connections.control_device.is_some()
            && self.device.events_transport == EventsTransport::Wired
        {
            self.attach_standby(events_device, owner).await;
            if gate_changed {
                self.send_device_update().await;
                self.emit_state_changed();
            }
            return;
        }
        if self.image_session.is_some() && self.device.events_transport == EventsTransport::Wired {
            // An image session owns the wired events endpoint even though its
            // normal object subscriptions are deliberately stopped.
            if gate_changed {
                self.send_device_update().await;
                self.emit_state_changed();
            }
            return;
        }
        // Repeated snapshots must not restart active streams, but a different
        // dongle must replace the old BLE endpoint even if it is still draining.
        let same_owner = self
            .events_owner
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &owner));
        if self.sensors.is_running()
            && (same_owner || self.device.events_transport == EventsTransport::Wired)
        {
            info!(
                "AddEventsDevice for {uuid:02x?}: already streaming, ignoring redundant snapshot"
            );
            if gate_changed {
                self.send_device_update().await;
                self.emit_state_changed();
            }
            return;
        }

        info!("AddEventsDevice - adding BLE mux events device for {uuid:02x?}");
        if self.connections.control_device.is_none() {
            adopt_components(&mut self.device, events_device.hello());
        }
        self.connections.events_device = Some(events_device.clone());
        self.events_owner = Some(owner);
        self.stream_timers.paused = false;
        self.stream_timers.resume_armed = false;
        self.sensors = if self.image_reboot_required {
            SensorStreams::stopped()
        } else {
            self.screen_groups
                .restore(
                    Some(&events_device),
                    self.held_exposure.is_some(),
                    &mut self.tracker,
                    &self.context.screen_groups,
                )
                .await;
            SensorStreams::start(&events_device, uuid).await
        };

        // A unit that started in BLE mode has no config yet, so this is where it gets one.
        info!("Reading device config from BLE mux device for {uuid:02x?}");
        if !self.image_reboot_required {
            match tokio::time::timeout(SLOW_CALL_TIMEOUT, events_device.read_all_config()).await {
                Ok(Ok(settings)) => {
                    info!("Updating device config for {uuid:02x?} from BLE mux");
                    self.tracker
                        .set_cameras(CameraModels::from_settings(&settings));
                }
                Ok(Err(e)) => warn!("Failed to read device config from BLE mux {uuid:02x?}: {e}"),
                Err(_) => warn!("read_all_config timed out for BLE mux {uuid:02x?}"),
            }
        }

        self.device.events_transport = EventsTransport::Bluetooth;
        self.device.events_connected = true;

        self.emit_state_changed();
        self.send_device_update().await;

        // A unit with no cable has no USB control to read the net core
        // through, so ask over the packet stream instead.
        if self.connections.control_device.is_none()
            && (self.device.netcore_version.known().is_none()
                || self.device.bootloader_version.known().is_none())
        {
            spawn_packet_probes(&self.self_tx, &events_device);
        }

        info!(
            "BLE mux events device added successfully for {uuid:02x?}, has_sensor_streams: {}",
            self.sensors.is_running()
        );
    }

    /// Keeps the BLE link of a unit that streams over USB, with its streams subscribed, for
    /// when the cable comes out.
    async fn attach_standby(&mut self, link: VmDevice, owner: Arc<()>) {
        let uuid = self.device.uuid;
        let same_owner = self
            .events_owner
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &owner));
        if same_owner && self.standby.is_some() {
            info!("AddEventsDevice for {uuid:02x?}: standby BLE link already attached");
            return;
        }
        if let Some(mut old) = self.standby.take() {
            detach_streams(&old.device, &mut old.sensors);
        }
        info!("AddEventsDevice - keeping BLE link of {uuid:02x?} as standby next to USB");
        self.events_owner = Some(owner);
        let sensors = if !link.control_ready()
            || self.image_session.is_some()
            || self.image_reboot_required
        {
            SensorStreams::stopped()
        } else {
            SensorStreams::start(&link, uuid).await
        };
        self.standby = Some(StandbyLink {
            device: link,
            sensors,
        });
    }

    pub(super) async fn on_add_control_device(
        &mut self,
        control_device: VmDevice,
        dfu: bool,
        transport_selection: TransportSelection,
    ) {
        let uuid = self.device.uuid;
        info!(
            "AddControlDevice - adding USB control device for {uuid:02x?} ({transport_selection:?} transport)"
        );

        // A unit that answered `Hello` on the cable is not stuck in image-only recovery,
        // which answers with RebootRequired instead, so a mere cable reconnect cannot clear
        // the flag but this can.
        self.image_reboot_required = false;
        self.adopt_hello(&control_device);
        self.set_transport_selection(transport_selection);
        match transport_selection {
            TransportSelection::Automatic => {
                self.take_usb_events(&control_device).await;
            }
            TransportSelection::Manual => {
                if let Some(mode) = read_control_transport_mode(&control_device, uuid).await {
                    self.apply_transport_mode(mode);
                    if mode == TransportMode::Usb {
                        // A reboot or DFU may have replaced the old wired endpoint, or this
                        // handler may have started over BLE. The USB link probed last is
                        // current.
                        self.sensors.stop();
                        self.connections.events_device = Some(control_device.clone());
                        self.sensors = if self.image_reboot_required {
                            SensorStreams::stopped()
                        } else {
                            self.screen_groups
                                .restore(
                                    Some(&control_device),
                                    self.held_exposure.is_some(),
                                    &mut self.tracker,
                                    &self.context.screen_groups,
                                )
                                .await;
                            SensorStreams::start(&control_device, uuid).await
                        };
                    }
                }
            }
        }
        let over_radio = self.control_over_radio();
        let replaced = self.connections.control_device.replace(control_device);
        if over_radio {
            self.radio_control = replaced;
        }
        self.device.control = true;
        self.device.dfu = if dfu {
            DfuMode::Application
        } else {
            DfuMode::None
        };
        // With USB control attached, USB is the unit's primary transport.
        self.device.transport = Transport::Usb;

        self.send_device_update().await;
        self.emit_state_changed();

        info!("USB control device added successfully for {uuid:02x?}");
    }

    /// Makes USB the events device of a unit that picks its own transport.
    ///
    /// A BLE events device becomes the standby link with its streams left running, because
    /// the firmware may already be sending over USB or may still send a last few reports
    /// over BLE.
    async fn take_usb_events(&mut self, usb: &VmDevice) {
        let uuid = self.device.uuid;
        let previous = self.connections.events_device.take();
        let previous_sensors = std::mem::replace(&mut self.sensors, SensorStreams::stopped());
        match previous {
            Some(ble) if self.device.events_transport == EventsTransport::Bluetooth => {
                if let Some(mut old) = self.standby.take() {
                    detach_streams(&old.device, &mut old.sensors);
                }
                info!("Device {uuid:02x?} streams over USB, BLE link kept as standby");
                self.standby = Some(StandbyLink {
                    device: ble,
                    sensors: previous_sensors,
                });
            }
            // A wired events device from before a reboot or re-enumeration is dead.
            Some(stale_usb) => {
                let mut sensors = previous_sensors;
                detach_streams(&stale_usb, &mut sensors);
            }
            None => {}
        }
        self.connections.events_device = Some(usb.clone());
        self.sensors = if self.image_reboot_required {
            SensorStreams::stopped()
        } else {
            self.screen_groups
                .restore(
                    Some(usb),
                    self.held_exposure.is_some(),
                    &mut self.tracker,
                    &self.context.screen_groups,
                )
                .await;
            SensorStreams::start(usb, uuid).await
        };
        self.device.events_transport = EventsTransport::Wired;
        self.device.events_connected = true;
    }

    /// The cable came out: the standby BLE link, if any, becomes the events device. Its
    /// streams are already subscribed, so reports keep flowing without a round trip.
    fn promote_standby(&mut self) {
        let Some(standby) = self.standby.take() else {
            return;
        };
        info!(
            "Device {:02x?} lost USB, events continue over the standby BLE link",
            self.device.uuid
        );
        if let Some(usb) = self.connections.events_device.take() {
            detach_streams(&usb, &mut self.sensors);
        }
        self.device.events_connected = standby.device.control_ready();
        if !self.device.events_connected {
            self.device.gate = DeviceGate::UpdateRequired;
        }
        self.connections.events_device = Some(standby.device);
        self.sensors = standby.sensors;
        self.device.events_transport = EventsTransport::Bluetooth;
    }

    /// Takes the firmware version and schema state from the `Hello` of a freshly attached USB
    /// control device: after DFU the handler still holds the version from before the update.
    fn adopt_hello(&mut self, control_device: &VmDevice) {
        let uuid = self.device.uuid;
        let hello = control_device.hello();
        if self.device.firmware_version == hello.firmware_version.core() {
            info!(
                "Firmware version of {uuid:02x?} from USB control: {}",
                hello.firmware_version
            );
        } else {
            info!(
                "Updating firmware version for {uuid:02x?}: {:?} -> {}",
                self.device.firmware_version, hello.firmware_version
            );
        }
        self.device.firmware_version = hello.firmware_version.core();
        adopt_components(&mut self.device, hello);
        if let Some(identity) = firmware_identity(hello) {
            self.device.firmware_identity = identity;
        }
        self.device.gate = gate(hello);
    }

    /// Makes `events_transport` and `events_connected` reflect the firmware's current mode.
    fn apply_transport_mode(&mut self, mode: TransportMode) {
        let is_usb = mode == TransportMode::Usb;
        self.device.events_transport = if is_usb {
            EventsTransport::Wired
        } else {
            EventsTransport::Bluetooth
        };
        if is_usb {
            // USB transport mode: events come over USB, BLE is not needed.
            self.device.events_connected = true;
        } else if self.connections.events_device.is_none() {
            self.device.events_connected = false;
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

    /// Ends the handler unless BLE events can carry on without the cable.
    pub(super) async fn on_remove_control_device(&mut self) -> ControlFlow<()> {
        let uuid = self.device.uuid;
        if self.control_over_radio() {
            info!("RemoveControlDevice - {uuid:02x?} lost its USB link before");
            return ControlFlow::Continue(());
        }
        info!("RemoveControlDevice - removing USB control for {uuid:02x?}");

        self.connections.control_device = None;
        self.device.control = false;
        // The DFU interface is only reachable over USB.
        self.device.dfu = DfuMode::None;
        self.promote_standby();

        // Events over an active BLE connection survive the cable going away. A purely
        // wired unit's events went with the control connection, so the handler ends.
        let has_independent_ble_events = self.connections.events_device.is_some()
            && self.device.events_transport == EventsTransport::Bluetooth
            && (self.device.events_connected || self.device.gate == DeviceGate::UpdateRequired);
        if !has_independent_ble_events {
            // The wired events device is stale, so ending makes the device leave the UI.
            self.connections.events_device = None;
            self.sensors.stop();
            info!("Device {uuid:02x?} has no independent events after USB disconnect, exiting");
            return ControlFlow::Break(());
        }

        self.device.transport = Transport::UsbMux;
        self.connections.control_device = self.radio_control.take();
        self.device.control = self.connections.control_device.is_some();
        if let Some(events) = &self.connections.events_device {
            adopt_components(&mut self.device, events.hello());
            if events.control_ready() {
                spawn_packet_probes(&self.self_tx, events);
            }
        }
        // USB control is gone, so this is not a direct-USB handler any more. The next
        // USB re-plug must send AddControlDevice.
        self.context
            .direct_usb_handler_uuids
            .lock()
            .await
            .remove(&uuid);
        self.send_device_update().await;
        self.emit_state_changed();
        info!("Device {uuid:02x?} continuing with BLE events only after USB disconnect");
        ControlFlow::Continue(())
    }

    /// Ends the handler unless USB control can carry on without the BLE events.
    pub(super) async fn on_remove_events_device(&mut self, owner: Arc<()>) -> ControlFlow<()> {
        // A unit may already have moved to another dongle while the old manager
        // finishes shutting down. Only that link's owner can detach its events.
        if self
            .events_owner
            .as_ref()
            .is_some_and(|current| !Arc::ptr_eq(current, &owner))
        {
            return ControlFlow::Continue(());
        }
        self.events_owner = None;
        self.hub_device = None;
        self.radio_control = None;
        if let Some(mut standby) = self.standby.take() {
            info!(
                "RemoveEventsDevice - dropping standby BLE link of {:02x?}",
                self.device.uuid
            );
            detach_streams(&standby.device, &mut standby.sensors);
            return ControlFlow::Continue(());
        }
        // A mux may have reported a unit that was already streaming over USB. Its
        // AddEventsDevice was ignored, so losing that mux must not drop wired events.
        if self.device.events_transport != EventsTransport::Bluetooth {
            return ControlFlow::Continue(());
        }
        let uuid = self.device.uuid;
        info!("RemoveEventsDevice - removing BLE mux events for {uuid:02x?}");

        self.connections.events_device = None;
        self.sensors.stop();
        self.device.events_connected = false;

        if self.control_over_radio() {
            // The control device was the BLE link that just went away.
            self.connections.control_device = None;
            self.device.control = false;
        }
        if self.connections.control_device.is_none() {
            info!("Device {uuid:02x?} has no control device, exiting");
            return ControlFlow::Break(());
        }

        info!("Device {uuid:02x?} has USB control, continuing without events");
        // Without BLE events the unit is not reached through the mux.
        if self.device.transport == Transport::UsbMux {
            self.device.transport = Transport::Usb;
        }
        self.send_device_update().await;
        self.emit_state_changed();
        ControlFlow::Continue(())
    }

    /// Keeps the published availability in step with the links' cached reports, so the
    /// published state never advertises streams the schema gate refuses.
    fn settle_schema_state(&mut self) {
        use crate::device_tasks::availability::cached;
        let control = self.connections.control_device.as_ref();
        let events = self.connections.events_device.as_ref();
        if let Some(link) = control.or(events) {
            self.device.availability = cached(link);
        }
        if let (Some(_), Some(link)) = (control, events)
            && self.device.events_transport == EventsTransport::Bluetooth
        {
            let reports = cached(link);
            self.device.availability.tracking = reports.tracking;
            self.device.availability.alignment = reports.alignment;
            self.device.availability.battery = reports.battery;
        }
        if events.is_some_and(|link| streams_refused(link.hello())) {
            self.device.events_connected = false;
        }
    }

    fn emit_state_changed(&mut self) {
        self.settle_schema_state();
        self.context
            .emit_device_event(&self.device, DeviceEventKind::StateChanged);
    }

    /// Tells the server's device list about the unit's new metadata.
    async fn send_device_update(&mut self) {
        self.settle_schema_state();
        self.context
            .send_message(Message::UpdateDevice(self.device.clone()))
            .await;
    }
}

/// Re-reads the transport mode from a freshly attached control device so
/// `events_transport` and `events_connected` match the firmware's current state.
async fn read_control_transport_mode(
    control_device: &VmDevice,
    uuid: [u8; 6],
) -> Option<TransportMode> {
    match tokio::time::timeout(CALL_TIMEOUT, control_device.get_transport_mode()).await {
        Ok(Ok(mode)) => {
            info!("AddControlDevice: transport mode for {uuid:02x?} = {mode:?}");
            Some(mode)
        }
        Ok(Err(e)) => {
            warn!("AddControlDevice: failed to read transport mode for {uuid:02x?}: {e}");
            None
        }
        Err(_) => {
            warn!("AddControlDevice: get_transport_mode timed out for {uuid:02x?}");
            None
        }
    }
}

/// Stops a detached link's streams without the per-stream Disable their drop would send.
///
/// A unit that picks its own transport shares one set of subscriptions between its links,
/// and the link that stays still needs them.
fn detach_streams(link: &VmDevice, sensors: &mut SensorStreams) {
    link.forget_streams();
    sensors.stop();
}
