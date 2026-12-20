//! Requests of one unit that return a value or an acknowledgement.

use std::time::Duration;

use nusb::DeviceInfo;
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::v1::{
    BondRecord, BondRef, BondSlot, BondedDevice, ConfigId, ConfigValue, PairingStart, Prop, PropId,
    Request, Response, TransportMode, Vendor, VendorData,
};
use odyssey_protocol::{DeviceName, FirmwareVersion, Port, Register, WriteRegister, ota};

use super::VmDevice;
use crate::device::control_transfer::{FLASH_WRITE_REPLY_TIMEOUT, REPLY_TIMEOUT};
use crate::device::general_settings::GeneralSettings;
use crate::{Error, Result};

/// Longest a pairing session can run before the device reports a timeout.
const PAIRING_EVENT_TIMEOUT: Duration = Duration::from_secs(120);
/// How long to wait for the reply to a rename, which writes flash.
const SET_NAME_REPLY_TIMEOUT: Duration = Duration::from_secs(3);

impl VmDevice {
    async fn prop(&self, id: PropId) -> Result<Prop> {
        match self
            .core
            .request_within(Request::ReadProp(id), REPLY_TIMEOUT)
            .await?
        {
            Response::Prop(prop) => Ok(prop),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads the property `id`.
    ///
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    pub async fn read_prop(&self, id: PropId) -> Result<Prop> {
        self.prop(id).await
    }

    /// Reads the net core's full version text, empty when the net core reports none.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-property errors.
    pub async fn read_netcore_version(&self) -> Result<FirmwareVersion> {
        match self.prop(PropId::NetCoreVersion).await? {
            Prop::NetCoreVersion(version) => Ok(version),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads the installed stage2 bootloader's full version text, empty when the bootloader
    /// predates reporting.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-property errors.
    pub async fn read_bootloader_version(&self) -> Result<FirmwareVersion> {
        match self.prop(PropId::BootloaderVersion).await? {
            Prop::BootloaderVersion(version) => Ok(version),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads the complete firmware identity property.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-property errors.
    pub async fn read_firmware_version(&self) -> Result<FirmwareVersion> {
        match self.prop(PropId::FirmwareVersion).await? {
            Prop::FirmwareVersion(version) => Ok(version),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads the unit's hardware UUID.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-property errors.
    pub async fn read_uuid(&self) -> Result<[u8; 6]> {
        match self.prop(PropId::Uuid).await? {
            Prop::Uuid(uuid) => Ok(uuid),
            other => Err(Error::unexpected(&other)),
        }
    }

    async fn transport_mode(&self, request: Request) -> Result<TransportMode> {
        match self.core.request_within(request, REPLY_TIMEOUT).await? {
            Response::TransportMode(mode) => Ok(mode),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads the transport mode the device runs in.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn get_transport_mode(&self) -> Result<TransportMode> {
        self.transport_mode(Request::GetTransportMode).await
    }

    /// Asks the device to switch to `mode` and returns the mode it reports back.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn set_transport_mode(&self, mode: TransportMode) -> Result<TransportMode> {
        self.transport_mode(Request::SetTransportMode(mode)).await
    }

    /// Asks for the transport mode of a device that has no `VmDevice`, connecting for this one
    /// request.
    ///
    /// # Errors
    /// Returns USB errors, [`Error::UpdateRequired`] or [`Error::DesktopUpdateRequired`] for a
    /// unit of another protocol generation, or reply errors.
    pub async fn probe_transport_mode(info: &DeviceInfo) -> Result<TransportMode> {
        Self::connect_usb_any_mode(info.clone())
            .await?
            .into_device()?
            .get_transport_mode()
            .await
    }

    /// Starts pairing mode. The outcome follows; read it with [`Self::wait_pairing_event`].
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn start_pairing(&self, timeout_ms: u32) -> Result<()> {
        // Results of an earlier session are stale.
        let mut events = self.core.pairing.lock().await;
        while events.try_recv().is_ok() {}
        drop(events);
        self.core
            .request_ok_within(
                Request::StartPairing(PairingStart { timeout_ms }),
                REPLY_TIMEOUT,
            )
            .await
    }

    /// Waits for the outcome of the pairing started with [`Self::start_pairing`].
    ///
    /// # Errors
    /// Returns [`Error::Pairing`] when pairing ended without a bond, [`Error::Timeout`] after
    /// two minutes, or [`Error::Closed`].
    pub async fn wait_pairing_event(&self) -> Result<BondedDevice> {
        let mut events = self.core.pairing.lock().await;
        let event = tokio::time::timeout(PAIRING_EVENT_TIMEOUT, events.recv())
            .await
            .map_err(|_elapsed| Error::Timeout(PAIRING_EVENT_TIMEOUT))?
            .ok_or(Error::Closed)?;
        event.result.map_err(Error::Pairing)
    }

    /// Cancels device pairing.
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn cancel_pairing(&self) -> Result<()> {
        self.core
            .request_ok_within(Request::CancelPairing, REPLY_TIMEOUT)
            .await
    }

    /// Clears every stored device bond.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn clear_bond(&self) -> Result<()> {
        self.core
            .request_ok_within(Request::ClearBonds, REPLY_TIMEOUT)
            .await
    }

    /// Lists the stored bonds, at most [`odyssey_protocol::control::MAX_BONDS`].
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn list_bonds(&self) -> Result<Vec<BondSlot>> {
        match self
            .core
            .request_within(Request::ListBonds, REPLY_TIMEOUT)
            .await?
        {
            Response::Bonds(list) => Ok(list.0.into_iter().collect()),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Removes the bond with identity address `addr` (little-endian, as on air), dropping that
    /// host's link if connected.
    ///
    /// # Errors
    /// Returns [`Error::BondNotFound`] when no bond has that address, and transport, timeout,
    /// refusal, or unexpected-reply errors otherwise.
    pub async fn remove_bond(&self, addr: [u8; 6]) -> Result<()> {
        match self
            .core
            .request_ok_within(
                Request::RemoveBond(BondRef { addr }),
                FLASH_WRITE_REPLY_TIMEOUT,
            )
            .await
        {
            Err(Error::Device(odyssey_protocol::v1::Error::InvalidArgument)) => {
                Err(Error::BondNotFound)
            }
            result => result,
        }
    }

    /// Adds a bonded device.
    ///
    /// # Errors
    /// Returns [`Error::Device`] with `Failed` when the bond store is full, plus transport and
    /// timeout errors.
    pub async fn add_bond(&self, bond: BondRecord) -> Result<()> {
        self.core
            .request_ok_within(Request::AddBond(bond), FLASH_WRITE_REPLY_TIMEOUT)
            .await
    }

    /// Reboots the device.
    ///
    /// Returns once the device acknowledges. It resets itself after the ack.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn reboot(&self) -> Result<()> {
        self.core
            .request_ok_within(Request::Reboot, REPLY_TIMEOUT)
            .await
    }

    /// Resets the device into faux-off. Removing VBUS then enters ship mode.
    ///
    /// # Errors
    /// Returns transport, timeout, or unexpected-reply errors.
    pub async fn power_off(&self) -> Result<()> {
        self.core
            .request_ok_within(Request::PowerOff, REPLY_TIMEOUT)
            .await
    }

    /// Sets the device name. A name that does not fit is rejected, not truncated.
    ///
    /// # Errors
    /// Returns [`Error::InvalidArgument`] for a name longer than 32 bytes, plus transport,
    /// timeout, or device-rejection errors.
    pub async fn set_name(&self, name: &str) -> Result<()> {
        // Reject instead of truncating. Silently renaming a device to a prefix of what was
        // asked for is worse than failing.
        let name: heapless::String<32> = name
            .try_into()
            .map_err(|_overlong| Error::InvalidArgument("device name longer than 32 bytes"))?;
        self.core
            .request_ok_within(Request::SetName(DeviceName(name)), SET_NAME_REPLY_TIMEOUT)
            .await
    }

    /// Reads one configuration setting.
    ///
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    pub async fn read_config(&self, id: ConfigId) -> Result<ConfigValue> {
        match self
            .core
            .request_within(Request::ReadConfig(id), REPLY_TIMEOUT)
            .await?
        {
            Response::Config(value) => Ok(value),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Writes one configuration value and waits for the acknowledgement.
    ///
    /// # Errors
    /// Returns transport, timeout, or device-refusal errors.
    pub async fn write_config(&self, value: ConfigValue) -> Result<()> {
        self.core
            .request_ok_within(Request::WriteConfig(value), REPLY_TIMEOUT)
            .await
    }

    /// Reads each configuration section.
    ///
    /// # Errors
    /// Returns the first section-read error.
    pub async fn read_all_config(&self) -> Result<GeneralSettings> {
        GeneralSettings::read_with(|id| self.read_config(id)).await
    }

    /// Reads a sensor register and verifies the reply address.
    ///
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    #[tracing::instrument(skip(self))]
    pub async fn read_register(&self, port: Port, bank: u8, address: u8) -> Result<u8> {
        let reply = self
            .core
            .request(Request::ReadRegister(Register {
                port,
                bank,
                address,
            }))
            .await?;
        let Response::Register(reply) = reply else {
            return Err(Error::unexpected(&reply));
        };
        tracing::info!(data = reply.data);
        if (reply.bank, reply.address) != (bank, address) {
            return Err(Error::unexpected(&reply));
        }
        Ok(reply.data)
    }

    /// Writes a sensor register and waits for the acknowledgement.
    ///
    /// # Errors
    /// Returns transport, timeout, or device-refusal errors.
    pub async fn write_register(&self, port: Port, bank: u8, address: u8, data: u8) -> Result<()> {
        tracing::info!("write_register: port={port:?} bank={bank} addr={address} data={data}");
        self.core
            .request_ok(Request::WriteRegister(WriteRegister {
                port,
                bank,
                address,
                data,
            }))
            .await
    }

    /// Sends a payload under a vendor tag.
    ///
    /// # Errors
    /// Returns [`Error::InvalidArgument`] for an oversized payload, plus transport errors.
    pub async fn write_vendor(&self, tag: u8, data: &[u8]) -> Result<()> {
        if data.len() > VendorData::CAPACITY {
            return Err(Error::InvalidArgument(
                "vendor payload larger than VendorData::CAPACITY",
            ));
        }
        let mut padded = [0; VendorData::CAPACITY];
        padded[..data.len()].copy_from_slice(data);
        self.core
            .request_ok(Request::Vendor(Vendor {
                tag,
                data: VendorData {
                    // At most `VendorData::CAPACITY`, checked above.
                    len: data.len() as u8,
                    data: padded,
                },
            }))
            .await
    }

    /// Sends a marker hint. Callers gate on the `MARKER_HINT` capability.
    ///
    /// # Errors
    /// Returns transport or timeout errors.
    pub async fn send_marker_hint(&self, hint: MarkerHint) -> Result<()> {
        self.core.request_ok(Request::MarkerHint(hint)).await
    }

    /// Runs one OTA request frame (`odyssey_protocol::ota::Request` encoding) and returns the
    /// status in `odyssey_protocol::ota::Status` encoding.
    ///
    /// # Errors
    /// Returns [`Error::InvalidArgument`] for a malformed or oversized frame, plus transport,
    /// timeout, and device-refusal errors.
    pub async fn ota_exchange(&self, frame: &[u8]) -> Result<[u8; ota::STATUS_LEN]> {
        let Response::Ota(status) = self
            .core
            .request_within(self.ota_request(frame)?, FLASH_WRITE_REPLY_TIMEOUT)
            .await?
        else {
            return Err(Error::InvalidArgument("unexpected OTA response"));
        };
        Ok(status)
    }

    /// Writes and executes one Nordic Secure DFU data object.
    ///
    /// # Errors
    /// Returns transport, timeout, and receipt-validation errors.
    pub async fn write_nrf_dfu_object(&self, offset: u32, bytes: &[u8], crc: u32) -> Result<()> {
        use odyssey_protocol::ota::nrf_dfu;

        if bytes.is_empty() || bytes.len() > nrf_dfu::OBJECT_SIZE {
            return Err(Error::InvalidArgument(
                "DFU object size is outside 1..=4096",
            ));
        }
        let length = u32::try_from(bytes.len())
            .map_err(|_too_large| Error::InvalidArgument("DFU object too large"))?;
        let end = offset
            .checked_add(length)
            .ok_or(Error::InvalidArgument("DFU offset overflow"))?;

        if offset == 0 {
            self.nrf_dfu_control(&nrf_dfu::set_prn(nrf_dfu::PRN))
                .await?;
        }
        let initial_crc = match *self.nrf_dfu_control(&nrf_dfu::select()).await? {
            [
                nrf_dfu::RESPONSE,
                nrf_dfu::SELECT,
                nrf_dfu::SUCCESS,
                m0,
                m1,
                m2,
                m3,
                o0,
                o1,
                o2,
                o3,
                c0,
                c1,
                c2,
                c3,
            ] => {
                let max = u32::from_le_bytes([m0, m1, m2, m3]);
                let selected_offset = u32::from_le_bytes([o0, o1, o2, o3]);
                let selected_crc = u32::from_le_bytes([c0, c1, c2, c3]);
                if max as usize != nrf_dfu::OBJECT_SIZE || selected_offset != offset {
                    return Err(Error::InvalidArgument("unexpected DFU Select receipt"));
                }
                if offset == 0 && selected_crc != 0 {
                    return Err(Error::InvalidArgument("unexpected DFU Select CRC"));
                }
                selected_crc
            }
            _ => return Err(Error::InvalidArgument("unexpected DFU Select response")),
        };
        let mut running_crc = ota::Crc32::from_crc(initial_crc);
        self.nrf_dfu_control(&nrf_dfu::create(length)).await?;

        let mut sent = offset;
        for (index, chunk) in bytes.chunks(odyssey_protocol::v1::MAX_OTA_DATA).enumerate() {
            running_crc.update(chunk);
            sent += chunk.len() as u32;
            let mut payload = heapless::Vec::new();
            let _ = payload.push(nrf_dfu::PACKET);
            let _ = payload.extend_from_slice(chunk);
            let request = Request::NrfDfu(payload.into());
            if (index + 1) % usize::from(nrf_dfu::PRN) == 0 {
                let Response::NrfDfu(reply) = self
                    .core
                    .request_within(request, FLASH_WRITE_REPLY_TIMEOUT)
                    .await?
                else {
                    return Err(Error::InvalidArgument("unexpected DFU packet response"));
                };
                if reply != nrf_dfu::checksum(sent, running_crc.finish()) {
                    return Err(Error::InvalidArgument("bad DFU packet receipt"));
                }
            } else {
                self.core.send_detached(request).await?;
            }
        }
        let checksum = self.nrf_dfu_control(&nrf_dfu::CHECKSUM).await?;
        if checksum != nrf_dfu::checksum(end, crc) || running_crc.finish() != crc {
            return Err(Error::InvalidArgument("bad DFU object checksum"));
        }
        self.nrf_dfu_control(&nrf_dfu::EXECUTE).await?;
        Ok(())
    }

    async fn nrf_dfu_control(&self, command: &[u8]) -> Result<ota::nrf_dfu::Reply> {
        use odyssey_protocol::ota::nrf_dfu;

        let mut payload = heapless::Vec::new();
        payload
            .push(nrf_dfu::CONTROL)
            .map_err(|_full| Error::InvalidArgument("DFU command too long"))?;
        payload
            .extend_from_slice(command)
            .map_err(|_full| Error::InvalidArgument("DFU command too long"))?;
        match self
            .core
            .request_within(Request::NrfDfu(payload.into()), FLASH_WRITE_REPLY_TIMEOUT)
            .await?
        {
            Response::NrfDfu(reply)
                if reply.first() == Some(&nrf_dfu::RESPONSE)
                    && reply.get(1) == command.first()
                    && reply.get(2) == Some(&nrf_dfu::SUCCESS) =>
            {
                Ok(reply)
            }
            Response::NrfDfu(_) => Err(Error::InvalidArgument("DFU control command failed")),
            other => Err(Error::unexpected(&other)),
        }
    }

    fn ota_request(&self, frame: &[u8]) -> Result<Request> {
        if self.hello().ota_revision != odyssey_protocol::OTA_PROTOCOL_REVISION {
            return Err(Error::Device(odyssey_protocol::v1::Error::Unsupported));
        }
        ota::Request::decode(frame)
            .map_err(|_code| Error::InvalidArgument("malformed OTA frame"))?;
        let request = heapless::Vec::from_slice(frame)
            .map_err(|_overlong| Error::InvalidArgument("OTA frame too long"))?;
        Ok(Request::Ota(request.into()))
    }
}
