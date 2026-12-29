//! Control messages that make the unit do something: vendor packets, register and config
//! access, flashing, pairing, bonds, naming and transport mode.

use std::ops::ControlFlow;
use std::pin::pin;
use std::time::Duration;

use odyssey_hub_common::config::ScreenExposurePreset;
use odyssey_hub_common::device::{Device, EventsTransport};
use odyssey_hub_common::events::DeviceEventKind;
use odyssey_protocol::control::ble_address;
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::pag7665::{
    CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure, FRAME_RATE_REGISTER, GAIN_REGISTER,
};
use odyssey_protocol::v1::{Capabilities, ConfigId, ConfigValue, PairingError, TransportMode};
use odyssey_protocol::{Port, ota};
use odyssey_usb::Error as UsbError;
use odyssey_usb::device::VmDevice;
use tracing::{Instrument as _, debug, info, warn};

use super::{CALL_TIMEOUT, DeviceHandler, SLOW_CALL_TIMEOUT, call_over_links, call_with_timeout};
use crate::device_tasks::messages::{
    BondInfo, Message, Reply, SystemPairingOutcome, TaskError, pairing_failure,
};
use crate::device_tasks::native_ble;
use crate::device_tasks::transport_selection::TransportSelection;

/// Reboot is fire-and-forget: the unit disappears before it could acknowledge.
const REBOOT_REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// A setting that clients can read and write by number.
#[derive(Clone, Copy)]
enum Setting {
    ImpactThreshold,
    SuppressMs,
}

impl Setting {
    fn from_kind(kind: u8) -> Result<Self, TaskError> {
        match kind {
            0 => Ok(Self::ImpactThreshold),
            1 => Ok(Self::SuppressMs),
            _ => Err(format!("unknown config kind: {kind}").into()),
        }
    }

    fn id(self) -> ConfigId {
        match self {
            Self::ImpactThreshold => ConfigId::ImpactThreshold,
            Self::SuppressMs => ConfigId::SuppressMs,
        }
    }

    fn with_value(self, value: u8) -> ConfigValue {
        match self {
            Self::ImpactThreshold => ConfigValue::ImpactThreshold(value),
            Self::SuppressMs => ConfigValue::SuppressMs(value),
        }
    }

    fn value_in(self, answer: &ConfigValue) -> Result<u8, TaskError> {
        match (self, answer) {
            (Self::ImpactThreshold, ConfigValue::ImpactThreshold(value))
            | (Self::SuppressMs, ConfigValue::SuppressMs(value)) => Ok(*value),
            _ => Err("the tracker answered with another setting".into()),
        }
    }
}

fn no_control_link() -> TaskError {
    TaskError::not_connected("no control device available")
}

impl DeviceHandler {
    pub(super) async fn on_write_vendor(&mut self, tag: u8, data: &[u8]) {
        debug!(
            "WriteVendor tag={} len={} for {:02x?}",
            tag,
            data.len(),
            self.device.uuid
        );
        let links = self.packet_links();
        if links.is_empty() {
            warn!("Cannot write vendor packet: no events device available");
            return;
        }
        let result = call_over_links(
            &links,
            CALL_TIMEOUT,
            "write_vendor",
            |device: VmDevice| async move { device.write_vendor(tag, data).await },
        )
        .await;
        if let Err(e) = result {
            warn!("Failed to send vendor packet: {}", e);
        }
    }

    pub(super) async fn on_marker_hint(&mut self, hint: MarkerHint) {
        let Some(events) = self.connections.events_device.clone() else {
            return;
        };
        // Older firmware cannot decode the packet.
        if !events
            .hello()
            .capabilities
            .contains(Capabilities::MARKER_HINT)
        {
            return;
        }
        if let Err(e) =
            call_with_timeout(CALL_TIMEOUT, "marker_hint", events.send_marker_hint(hint)).await
        {
            warn!("Failed to send marker hint: {e}");
        }
    }

    pub(super) async fn on_ota_exchange(
        &mut self,
        frame: &[u8],
    ) -> Result<[u8; ota::STATUS_LEN], TaskError> {
        let mut links = self.ota_links();
        if links.is_empty() {
            return Err(TaskError::not_connected(
                "No link to the unit for an update",
            ));
        }
        links.retain(|link| link.hello().ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION);
        if links.is_empty() {
            return Err("The unit's firmware does not take updates from the app".into());
        }
        let frame = frame.to_vec();
        call_over_links(
            &links,
            SLOW_CALL_TIMEOUT,
            "ota_exchange",
            |device: VmDevice| {
                let frame = frame.clone();
                async move { device.ota_exchange(&frame).await }
            },
        )
        .await
    }

    pub(super) async fn on_write_ota_object(
        &mut self,
        total: usize,
        offset: u32,
        bytes: &[u8],
        crc: u32,
    ) -> Result<(), TaskError> {
        let link = self
            .connections
            .events_device
            .as_ref()
            .filter(|_| self.device.events_transport == EventsTransport::Wired)
            .ok_or("Connect the tracker over USB to update it")?;
        crate::firmware::ota::write_ota_object(link, total, offset, bytes, crc).await?;
        Ok(())
    }

    /// The links register access can go over. Register access is a packet-protocol
    /// operation, so it needs a connected events device.
    fn register_access_links(&self) -> Result<Vec<VmDevice>, TaskError> {
        if !self.device.events_connected {
            return Err(TaskError::not_connected("events transport not connected"));
        }
        let links = self.packet_links();
        if links.is_empty() {
            return Err(TaskError::not_connected("events device not available"));
        }
        Ok(links)
    }

    pub(super) async fn on_read_register(
        &mut self,
        port: Port,
        bank: u8,
        address: u8,
        reply: Reply<u8>,
    ) {
        // A group's exposure is in these registers right now. They answer for the tracker's own.
        if port == Port::Wf
            && bank == CONFIGURED_BANK
            && let Some(own) = self.screen_groups.exposure.replaced_own()
        {
            let value = match address {
                EXPOSURE_REGISTER => Some(Exposure::from_micros(own.exposure_us).register()),
                GAIN_REGISTER => Some(own.gain),
                _ => None,
            };
            if let Some(value) = value {
                let _ = reply.send(Ok(value));
                return;
            }
        }
        let links = match self.register_access_links() {
            Ok(links) => links,
            Err(reason) => {
                let _ = reply.send(Err(reason));
                return;
            }
        };
        self.pause_sensor_streams(&links, "ReadRegister").await;
        let result = call_over_links(
            &links,
            CALL_TIMEOUT,
            "read_register",
            |device: VmDevice| async move { device.read_register(port, bank, address).await },
        )
        .await;
        let _ = reply.send(result);
    }

    /// The tracker's own exposure and gain after this register write. `None` if it changes neither,
    /// or if they aren't known, as with firmware that can't use a group's.
    fn own_exposure_after(
        &self,
        port: Port,
        bank: u8,
        address: u8,
        data: u8,
    ) -> Option<ScreenExposurePreset> {
        if port != Port::Nf || bank != 0 {
            return None;
        }
        let own = self.screen_groups.exposure.own()?;
        match address {
            EXPOSURE_REGISTER => Some(ScreenExposurePreset {
                exposure_us: Exposure::from_register(data).micros(),
                ..own
            }),
            GAIN_REGISTER => Some(ScreenExposurePreset { gain: data, ..own }),
            _ => None,
        }
    }

    pub(super) async fn on_write_register(
        &mut self,
        port: Port,
        bank: u8,
        address: u8,
        data: u8,
        reply: Reply<()>,
    ) {
        // A group's exposure can be in these registers. Only the tracker's own may change here.
        if port == Port::Nf
            && bank == 0
            && matches!(address, EXPOSURE_REGISTER | GAIN_REGISTER)
            && self.register_access_links().is_ok()
            && let Err(error) = self.learn_exposure().await
        {
            let _ = reply.send(Err(error));
            return;
        }
        let own = self.own_exposure_after(port, bank, address, data);
        if let Some(own) = own
            && self.screen_groups.exposure.replaced_own().is_some()
        {
            let _ = reply.send(self.keep_own_exposure(own).await);
            return;
        }
        if port == Port::Nf
            && bank == 0
            && matches!(
                address,
                FRAME_RATE_REGISTER | EXPOSURE_REGISTER | GAIN_REGISTER
            )
            && self.screen_groups.exposure.is_on_group()
        {
            let _ = reply.send(Err(TaskError::SharedExposure));
            return;
        }
        let links = match self.register_access_links() {
            Ok(links) => links,
            Err(reason) => {
                let _ = reply.send(Err(reason));
                return;
            }
        };
        self.pause_sensor_streams(&links, "WriteRegister").await;
        let result = call_over_links(
            &links,
            CALL_TIMEOUT,
            "write_register",
            |device: VmDevice| async move {
                device
                    .write_register(port, bank, address, data)
                    .await
            },
        )
        .await;
        if result.is_ok() {
            self.screen_groups.settings_changed();
        }
        let kept = match own {
            // The tracker gets the kept pair back when it connects, so it has to match.
            Some(own) => self.wrote_own_exposure(own, result.is_ok()).await,
            None => Ok(()),
        };
        let _ = reply.send(result.and(kept));
    }

    pub(super) async fn on_read_config(&mut self, kind: u8, reply: Reply<u8>) {
        let setting = match Setting::from_kind(kind) {
            Ok(setting) => setting,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        // read_config is a packet-protocol call and works over BLE and USB alike. Only
        // read_all_config (bulk camera data) needs USB transport mode.
        let links = self.packet_or_control_links();
        self.pause_sensor_streams(&links, "ReadConfig").await;
        let result = call_over_links(
            &links,
            CALL_TIMEOUT,
            "read_config",
            |device: VmDevice| async move { device.read_config(setting.id()).await },
        )
        .await
        .and_then(|answer| setting.value_in(&answer));
        let _ = reply.send(result);
    }

    pub(super) async fn on_write_config(&mut self, kind: u8, value: u8, reply: Reply<()>) {
        let config = match Setting::from_kind(kind) {
            Ok(setting) => setting.with_value(value),
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let links = self.packet_or_control_links();
        self.pause_sensor_streams(&links, "WriteConfig").await;
        let result = call_over_links(
            &links,
            CALL_TIMEOUT,
            "write_config",
            |device: VmDevice| async move { device.write_config(config).await },
        )
        .await;
        let _ = reply.send(result);
    }

    pub(super) async fn on_flash_settings(&mut self, reply: Reply<()>) {
        if let Err(error) = self.prepare_saving().await {
            let _ = reply.send(Err(error));
            return;
        }
        let result = call_over_links(
            &self.packet_or_control_links(),
            SLOW_CALL_TIMEOUT,
            "flash_settings",
            |device: VmDevice| async move { device.flash_settings().await },
        )
        .await;
        self.end_saving().await;
        let _ = reply.send(result);
    }

    pub(super) async fn on_start_pairing(&mut self, timeout_ms: u32, reply: Reply<()>) {
        let uuid = self.device.uuid;
        let device = match self.pairing_link() {
            Ok(device) => device,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        info!("StartPairing: sending start_pairing({timeout_ms}ms) to device {uuid:02x?}");
        let result = call_with_timeout(
            SLOW_CALL_TIMEOUT,
            "start_pairing",
            device.start_pairing(timeout_ms),
        )
        .await;
        info!("StartPairing result for {uuid:02x?}: {result:?}");
        if result.is_ok() {
            self.spawn_pairing_result_watcher(device);
        }
        let _ = reply.send(result);
    }

    /// Reports the outcome of a pairing attempt as a `PairingResult` event once the unit
    /// settles it. An attempt that a newer one replaces reports nothing.
    ///
    /// Detached on purpose: it only waits for one answer from the unit and broadcasts it,
    /// and it ends on its own when the link drops.
    fn spawn_pairing_result_watcher(&self, device: VmDevice) {
        let context = self.context.clone();
        let reporting_device = self.device.clone();
        tokio::spawn(
            async move {
                let (success, paired_address, paired_name, error) =
                    match device.wait_pairing_event().await {
                        Ok(bonded) => (true, bonded.addr, bonded.name.to_string(), String::new()),
                        // The newer attempt has a watcher of its own.
                        Err(UsbError::PairingReplaced) => return,
                        Err(UsbError::Pairing(error)) => {
                            (false, [0; 6], String::new(), pairing_failure(error).into())
                        }
                        Err(e) => (false, [0; 6], String::new(), e.to_string()),
                    };
                context.emit_device_event(
                    &reporting_device,
                    DeviceEventKind::PairingResult {
                        success,
                        paired_address,
                        paired_name,
                        error,
                    },
                );
            }
            .in_current_span(),
        );
    }

    pub(super) async fn on_cancel_pairing(&mut self, reply: Reply<()>) {
        let uuid = self.device.uuid;
        let Some(device) = self.connections.control_device.as_ref() else {
            warn!("CancelPairing: no control device for {uuid:02x?}");
            let _ = reply.send(Err(no_control_link()));
            return;
        };
        info!("CancelPairing: sending cancel to device {uuid:02x?}");
        let result =
            call_with_timeout(CALL_TIMEOUT, "cancel_pairing", device.cancel_pairing()).await;
        info!("CancelPairing result for {uuid:02x?}: {result:?}");
        let _ = reply.send(result);
    }

    /// The unit's USB cable. Pairing drops its Bluetooth link, so the outcome would never get here
    /// over that one, and the next link to the bonded unit would end the pairing.
    pub(super) fn pairing_link(&self) -> Result<VmDevice, TaskError> {
        if self.control_over_radio() {
            return Err(TaskError::not_connected(
                "the tracker is connected over Bluetooth, plug it in over USB to pair it",
            ));
        }
        self.connections
            .control_device
            .clone()
            .ok_or_else(no_control_link)
    }

    /// The control link, once the unit lists `ListBonds` and `RemoveBond` support.
    fn bond_management_link(&mut self) -> Result<VmDevice, TaskError> {
        let device = self
            .connections
            .control_device
            .clone()
            .ok_or_else(no_control_link)?;
        if !device
            .hello()
            .capabilities
            .contains(Capabilities::BOND_MANAGEMENT)
        {
            return Err("firmware too old to manage individual bonds; update the unit".into());
        }
        Ok(device)
    }

    pub(super) async fn on_list_bonds(&mut self, reply: Reply<Vec<BondInfo>>) {
        let result = async {
            let device = self.bond_management_link()?;
            let slots = call_with_timeout(CALL_TIMEOUT, "list_bonds", device.list_bonds()).await?;
            let adapters = native_ble::adapter_addresses().await;
            Ok::<_, TaskError>(
                slots
                    .into_iter()
                    .map(|slot| BondInfo {
                        bd_addr: slot.addr,
                        connected: slot.connected,
                        this_computer: adapters.contains(&slot.addr),
                    })
                    .collect(),
            )
        }
        .await;
        let _ = reply.send(result);
    }

    pub(super) async fn on_remove_bond(&mut self, bd_addr: [u8; 6], reply: Reply<()>) {
        let result = async {
            let device = self.bond_management_link()?;
            call_with_timeout(
                SLOW_CALL_TIMEOUT,
                "remove_bond",
                device.remove_bond(bd_addr),
            )
            .await
        }
        .await;
        info!(
            "RemoveBond {bd_addr:02x?} for {:02x?}: {result:?}",
            self.device.uuid
        );
        let _ = reply.send(result);
    }

    /// Pairs this computer's Bluetooth adapter with the unit on a detached task.
    ///
    /// Detached so the handler keeps serving while the pairing runs. The reply sender
    /// moves into the task, so a task that dies shows up as a dropped reply.
    pub(super) fn on_pair_system_bluetooth(
        &mut self,
        timeout_ms: u32,
        reply: Reply<SystemPairingOutcome>,
    ) {
        let Some(device) = self.connections.control_device.clone() else {
            let _ = reply.send(Err(no_control_link()));
            return;
        };
        // The adapter is already linked to a unit reached over Bluetooth, and a second
        // link would end that one.
        if self.control_over_radio() {
            let _ = reply.send(Err(
                "this computer is already linked to the unit over Bluetooth".into(),
            ));
            return;
        }
        // `native_ble::pair` derives the unit's BLE address from its uuid.
        let unit = self.device.uuid;
        tokio::spawn(
            async move {
                let _ = reply.send(pair_system_bluetooth(&device, unit, timeout_ms).await);
            }
            .in_current_span(),
        );
    }

    pub(super) async fn on_clear_bond(&mut self, reply: Reply<()>) {
        let uuid = self.device.uuid;
        let Some(device) = self.connections.control_device.as_ref() else {
            warn!("ClearBond: no control device for {uuid:02x?}");
            let _ = reply.send(Err(no_control_link()));
            return;
        };
        info!("ClearBond: sending clear to device {uuid:02x?}");
        let result = call_with_timeout(SLOW_CALL_TIMEOUT, "clear_bond", device.clear_bond()).await;
        info!("ClearBond result for {uuid:02x?}: {result:?}");
        let _ = reply.send(result);
    }

    /// With a manual transport, ends the handler whether or not the switch worked: the
    /// unit is rebooted, and reconnects through the USB scan. Firmware that picks its
    /// transport itself is not asked at all. The reply is the link in use.
    pub(super) async fn on_set_transport_mode(
        &mut self,
        usb_mode: bool,
        reply: Reply<bool>,
    ) -> ControlFlow<()> {
        let uuid = self.device.uuid;
        if self.transport_selection() == TransportSelection::Automatic {
            let usb_carries_events = self.device.events_transport == EventsTransport::Wired;
            info!(
                "SetTransportMode(usb_mode={usb_mode}) for {uuid:02x?} not sent: the firmware picks its transport, USB in use: {usb_carries_events}"
            );
            let _ = reply.send(Ok(usb_carries_events));
            return ControlFlow::Continue(());
        }
        let Some(device) = self.connections.control_device.clone() else {
            warn!("SetTransportMode: no control device for {uuid:02x?}");
            let _ = reply.send(Err(no_control_link()));
            return ControlFlow::Continue(());
        };
        info!("SetTransportMode: usb_mode={usb_mode} for device {uuid:02x?}");
        let result = call_with_timeout(
            CALL_TIMEOUT,
            "set_transport_mode",
            device.set_transport_mode(if usb_mode {
                TransportMode::Usb
            } else {
                TransportMode::Ble
            }),
        )
        .await
        .map(|mode| matches!(mode, TransportMode::Usb));
        info!("SetTransportMode result for {uuid:02x?}: {result:?}");
        // The firmware's SetTransportMode handler persists the mode itself
        // (persist_transport_mode), so no FlashSettings follows. Sending one would
        // corrupt legacy board settings: atslite-common's GeneralSettings has a
        // different CBOR field layout from common's (transport_mode is field #0 vs #7).
        // The caller gets its reply before the reboot.
        let _ = reply.send(result);
        // The reboot brings the unit back in the new mode. Not waiting for the full ack
        // timeout makes the device leave the UI before the reboot completes, so stale
        // RPCs (e.g. ReadRegister) do not hit it while it resets.
        info!("Rebooting device {uuid:02x?} to apply transport mode change");
        let _ = tokio::time::timeout(REBOOT_REQUEST_TIMEOUT, device.reboot()).await;
        ControlFlow::Break(())
    }

    pub(super) async fn on_set_device_name(&mut self, name: String, reply: Reply<()>) {
        let uuid = self.device.uuid;
        info!("SetDeviceName: name={name:?} for device {uuid:02x?}");
        let result = self.write_device_name(&name).await;
        info!("SetDeviceName result for {uuid:02x?}: {result:?}");
        if result.is_ok() {
            // Without a dongle to tell, firmware can advertise with either of the two.
            let addresses = match &self.hub_device {
                Some((_, address)) => vec![*address],
                None => vec![uuid, ble_address(uuid)],
            };
            self.device.name = Device::name_bytes(&name);
            self.context
                .bond_names
                .lock()
                .await
                .extend(addresses.into_iter().map(|address| (address, name.clone())));
            if let Some((hub, address)) = &self.hub_device {
                let bond_name = odyssey_protocol::DeviceName::from_str_lossy(&name);
                if let Err(e) = hub.update_bond_name(*address, bond_name).await {
                    warn!("update_bond_name failed for {uuid:02x?}: {e}");
                }
            }
            self.context
                .send_message(Message::UpdateName(uuid, name))
                .await;
        }
        let _ = reply.send(result);
    }

    async fn write_device_name(&mut self, name: &str) -> Result<(), TaskError> {
        if let Some(device) = self.connections.control_device.as_ref() {
            // The control device first. With a standby link, a failure falls back to the
            // packet links.
            let result =
                call_with_timeout(SLOW_CALL_TIMEOUT, "set_device_name", device.set_name(name))
                    .await;
            if result.is_ok() || self.standby.is_none() {
                return result;
            }
        }
        let links = self.packet_links();
        if links.is_empty() {
            warn!("SetDeviceName: no device for {:02x?}", self.device.uuid);
            return Err("no device available".into());
        }
        call_over_links(
            &links,
            SLOW_CALL_TIMEOUT,
            "set_device_name",
            |device: VmDevice| async move { device.set_name(name).await },
        )
        .await
    }
}

fn pairing_outcome(error: &UsbError) -> Option<SystemPairingOutcome> {
    match error {
        UsbError::Pairing(PairingError::BondsFull) => Some(SystemPairingOutcome::BondsFull),
        UsbError::Pairing(PairingError::Timeout) => Some(SystemPairingOutcome::Timeout),
        UsbError::Pairing(PairingError::Cancelled) => Some(SystemPairingOutcome::Cancelled),
        UsbError::Pairing(PairingError::NotBleMode) => Some(SystemPairingOutcome::NotBleMode),
        _ => None,
    }
}

/// Puts the unit in pairing mode over USB, pairs the system adapter with it and
/// settles on the unit's verdict. A unit with no free slot reports `BondsFull` right
/// after acknowledging, before the adapter could connect, so the unit's verdict is
/// watched while the adapter pairs.
async fn pair_system_bluetooth(
    device: &VmDevice,
    unit: [u8; 6],
    timeout_ms: u32,
) -> Result<SystemPairingOutcome, TaskError> {
    call_with_timeout(
        SLOW_CALL_TIMEOUT,
        "start_pairing",
        device.start_pairing(timeout_ms),
    )
    .await?;
    let mut verdict = pin!(device.wait_pairing_event());
    let mut adapter = pin!(native_ble::pair(unit));
    let result = tokio::select! {
        result = &mut verdict => {
            if result.is_ok() {
                // BlueZ cancels a bond whose requesting D-Bus session goes away, so the
                // adapter must finish storing its keys before its future may be dropped.
                if let Err(error) = adapter.await {
                    return Err(format!("pairing the system Bluetooth adapter failed: {error}").into());
                }
            }
            result
        }
        paired = &mut adapter => {
            if let Err(error) = paired {
                let _ = call_with_timeout(CALL_TIMEOUT, "cancel_pairing", device.cancel_pairing()).await;
                return Err(format!("pairing the system Bluetooth adapter failed: {error}").into());
            }
            verdict.await
        }
    };
    match result {
        Ok(_) => Ok(SystemPairingOutcome::Paired),
        Err(error) => pairing_outcome(&error).ok_or_else(|| error.into()),
    }
}
