//! The requests every state of a legacy board answers the same way, in object mode and in image
//! mode, on USB bulk and on BLE.

use odyssey_protocol::control::device::TransportMode;
use odyssey_protocol::v1::{
    BLE_SDU, Capabilities, ConfigId, ConfigValue, DeviceKind, Error, Hello, Prop, PropId, Request,
    Response, TransportMode as WireTransportMode, UNIT_USB_RX, rpc,
};
use odyssey_protocol::{FirmwareVersion, List};

use crate::platform::Link;
use crate::settings::Settings;

/// What a board needs to answer requests that touch no sensor: identity, settings and the
/// platform hooks.
#[expect(
    missing_debug_implementations,
    reason = "holds the settings and function pointers"
)]
pub struct Control {
    pub(crate) pid: u16,
    pub(crate) device_id: [u8; 8],
    pub(crate) firmware_version_string: &'static str,
    pub(crate) capabilities: Capabilities,
    pub(crate) settings: &'static mut Settings,
    pub(crate) netcore_version: fn() -> FirmwareVersion,
    pub(crate) bootloader_version: fn() -> FirmwareVersion,
    pub(crate) set_ble_name: fn(&str),
    pub(crate) data_mode: fn() -> TransportMode,
    pub(crate) forward: fn(u16, Request, Link) -> bool,
    pub(crate) set_pending_ship_flag: fn() -> bool,
    pub(crate) ota: Option<ota_channel::OtaHandle>,
    pub(crate) usb_negotiated: Option<(u32, bool)>,
    pub(crate) ble_negotiated: Option<(u32, bool)>,
}

/// How a request was answered.
pub(crate) struct Handled {
    /// `None` for a packet without a receipt or when the board's control task answers.
    pub(crate) result: Option<Result<Response, Error>>,
    /// Reset once the answer has gone out.
    pub(crate) reset: bool,
}

impl Handled {
    fn answer(result: Result<Response, Error>) -> Self {
        Self {
            result: Some(result),
            reset: false,
        }
    }
}

impl Control {
    /// Answers `request` unless it needs the sensors (registers, streams, image capture,
    /// calibration writes, flash of the sensor settings), which come back as `Err`.
    pub(crate) async fn handle(
        &mut self,
        id: u16,
        request: Request,
        link: Link,
    ) -> Result<Handled, Request> {
        if !matches!(&request, Request::Hello(_))
            && !self.negotiated(link)
            && !(request.allowed_for_update() && self.ota_ready(link))
        {
            return Ok(Handled::answer(Err(Error::Unsupported)));
        }
        Ok(match request {
            Request::SupportedEndpoints => {
                use rpc::{endpoint_key as key, tracker_endpoints as ep};
                let bonds = [
                    key::<ep::ListBondsEp>(),
                    key::<ep::AddBondEp>(),
                    key::<ep::RemoveBondEp>(),
                    key::<ep::ClearBondsEp>(),
                    key::<ep::StartPairingEp>(),
                    key::<ep::CancelPairingEp>(),
                ];
                let mut supported = List::default();
                for endpoint in rpc::TRACKER_ENDPOINT_KEYS {
                    if *endpoint == key::<ep::VendorEp>()
                        || *endpoint == key::<ep::MarkerHintEp>()
                        || *endpoint == key::<ep::GetAutoExposureEp>()
                        || *endpoint == key::<ep::SetAutoExposureEp>()
                        || *endpoint == key::<ep::SetTrackingExposureEp>()
                        || (*endpoint == key::<ep::OtaEp>() && self.ota.is_none())
                        || (*endpoint == key::<ep::NrfDfuEp>()
                            && (self.ota.is_none() || !matches!(link, Link::Usb { .. })))
                        || (*endpoint == key::<ep::PowerOffEp>()
                            && !self.capabilities.contains(Capabilities::DEVICE_CONTROL))
                        || (bonds.contains(endpoint)
                            && !self.capabilities.contains(Capabilities::BOND_MANAGEMENT))
                    {
                        continue;
                    }
                    let _ = supported.0.push(*endpoint);
                }
                Handled::answer(Ok(Response::SupportedEndpoints(supported)))
            }
            Request::Hello(host) => {
                let hello = self.hello(link);
                self.set_negotiated(link, true, host.is_compatible());
                Handled::answer(Ok(Response::Hello(hello)))
            }
            Request::ReadProp(prop) => Handled::answer(self.read_prop(prop).map(Response::Prop)),
            Request::ReadConfig(config) => {
                Handled::answer(self.read_config(config).map(Response::Config))
            }
            Request::SetName(name) => {
                defmt::info!("[control] SetName: {:?}", name.as_str());
                (self.set_ble_name)(name.as_str());
                self.settings.general.name = name.0;
                self.settings.write();
                Handled::answer(Ok(Response::Ok))
            }
            // The transport follows the USB state and cannot be chosen. A set request only
            // learns the current one.
            Request::SetTransportMode(WireTransportMode::Unknown(_)) => {
                Handled::answer(Err(Error::Unsupported))
            }
            Request::GetTransportMode | Request::SetTransportMode(_) => {
                Handled::answer(Ok(Response::TransportMode((self.data_mode)().into())))
            }
            Request::Reboot => Handled {
                result: Some(Ok(Response::Ok)),
                reset: true,
            },
            Request::PowerOff if (self.set_pending_ship_flag)() => Handled {
                result: Some(Ok(Response::Ok)),
                reset: true,
            },
            Request::PowerOff => Handled::answer(Err(Error::Unsupported)),
            Request::Ota(step) => match self.ota {
                Some(ota) => match ota.step(&step).await {
                    Ok((status, reset)) => Handled {
                        result: Some(Ok(Response::Ota(status))),
                        reset,
                    },
                    Err(error) => Handled::answer(Err(error)),
                },
                None => Handled::answer(Err(Error::Unsupported)),
            },
            Request::NrfDfu(step) => match (self.ota, link) {
                (Some(ota), Link::Usb { .. }) => Handled {
                    result: ota
                        .nrf_dfu(&step)
                        .await
                        .map(|reply| reply.map(Response::NrfDfu))
                        .transpose(),
                    reset: false,
                },
                _ => Handled::answer(Err(Error::Unsupported)),
            },
            // Bonds and pairing belong to the board's BLE stack, which answers them itself.
            request @ (Request::ListBonds
            | Request::AddBond(_)
            | Request::RemoveBond(_)
            | Request::ClearBonds
            | Request::StartPairing(_)
            | Request::CancelPairing) => {
                let result = if !self.capabilities.contains(Capabilities::BOND_MANAGEMENT) {
                    Some(Err(Error::Unsupported))
                } else if (self.forward)(id, request, link) {
                    None
                } else {
                    Some(Err(Error::Busy))
                };
                Handled {
                    result,
                    reset: false,
                }
            }
            // Legacy sensors take no marker hints, and there are no vendor messages.
            Request::MarkerHint(_) | Request::Vendor(_) => Handled::answer(Err(Error::Unsupported)),
            Request::GetAutoExposure | Request::SetAutoExposure(_) => {
                Handled::answer(Err(Error::Unsupported))
            }
            Request::SetTrackingExposure(_) => Handled::answer(Err(Error::Unsupported)),
            sensor @ (Request::WriteRegister(_)
            | Request::ReadRegister(_)
            | Request::StreamUpdate(_)
            | Request::ImageCommand(_)
            | Request::WriteConfig(_)
            | Request::FlashSettings) => return Err(sensor),
        })
    }

    fn hello(&self, link: Link) -> Hello {
        let max_message = match link {
            Link::Usb { .. } => UNIT_USB_RX,
            Link::Ble { .. } => BLE_SDU,
        };
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            self.pid,
            self.device_id[..6]
                .try_into()
                .expect("device id is 8 bytes"),
            self.firmware_version_string
                .parse()
                .unwrap_or(FirmwareVersion::Unknown),
            self.capabilities,
            u16::try_from(max_message).expect("transfer limits fit u16"),
        );
        if self.ota.is_some() {
            hello.bootloader_version = (self.bootloader_version)();
            hello.netcore_version = (self.netcore_version)();
        } else {
            hello.ota_revision = 0;
        }
        hello
    }
    pub(crate) fn negotiated(&self, link: Link) -> bool {
        match link {
            Link::Usb { generation } => self.usb_negotiated == Some((generation, true)),
            Link::Ble { session } => self.ble_negotiated == Some((session, true)),
        }
    }

    pub(crate) fn ota_ready(&self, link: Link) -> bool {
        let negotiated = match link {
            Link::Usb { generation } => self.usb_negotiated.is_some_and(|(id, _)| id == generation),
            Link::Ble { session } => self.ble_negotiated.is_some_and(|(id, _)| id == session),
        };
        negotiated && self.ota.is_some()
    }

    fn set_negotiated(&mut self, link: Link, valid: bool, selected: bool) {
        match link {
            Link::Usb { generation } => {
                self.usb_negotiated = valid.then_some((generation, selected))
            }
            Link::Ble { session } => self.ble_negotiated = valid.then_some((session, selected)),
        }
    }

    fn read_prop(&self, prop: PropId) -> Result<Prop, Error> {
        Ok(match prop {
            PropId::Uuid => Prop::Uuid(
                self.device_id[..6]
                    .try_into()
                    .expect("device id is 8 bytes"),
            ),
            PropId::ProductId => Prop::ProductId(self.pid),
            PropId::Name => Prop::Name(self.settings.general.name.clone().into()),
            PropId::NetCoreVersion => Prop::NetCoreVersion((self.netcore_version)()),
            PropId::BootloaderVersion => Prop::BootloaderVersion((self.bootloader_version)()),
            PropId::FirmwareVersion => Prop::FirmwareVersion(
                self.firmware_version_string
                    .parse()
                    .unwrap_or(FirmwareVersion::Unknown),
            ),
            PropId::Unknown(_) => return Err(Error::Unsupported),
        })
    }

    fn read_config(&self, config: ConfigId) -> Result<ConfigValue, Error> {
        let general = &self.settings.general;
        Ok(match config {
            ConfigId::ImpactThreshold => ConfigValue::ImpactThreshold(general.impact_threshold),
            ConfigId::SuppressMs => ConfigValue::SuppressMs(general.suppress_ms),
            ConfigId::Accel => ConfigValue::Accel(general.accel_config.into()),
            ConfigId::Gyro => ConfigValue::Gyro(general.gyro_config.into()),
            ConfigId::CameraNf => ConfigValue::CameraNf(general.camera_model_nf.clone().into()),
            ConfigId::CameraWf => ConfigValue::CameraWf(general.camera_model_wf.clone().into()),
            ConfigId::StereoIso => ConfigValue::StereoIso(general.stereo_iso.clone().into()),
            ConfigId::Unknown(_) => return Err(Error::Unsupported),
        })
    }
}

#[cfg(test)]
mod tests {
    use embassy_futures::block_on;
    use odyssey_protocol::v1::HostHello;

    use super::*;

    const USB: Link = Link::Usb { generation: 1 };

    fn control(capabilities: Capabilities, forward: fn(u16, Request, Link) -> bool) -> Control {
        let mut control = Control {
            pid: 0x5210,
            device_id: [0; 8],
            firmware_version_string: "1.0.0",
            capabilities,
            settings: Settings::for_test(),
            netcore_version: || FirmwareVersion::Unknown,
            bootloader_version: || FirmwareVersion::Unknown,
            set_ble_name: |_| {},
            data_mode: || TransportMode::Usb,
            forward,
            set_pending_ship_flag: || false,
            ota: None,
            usb_negotiated: None,
            ble_negotiated: None,
        };
        let hello = answer(&mut control, Request::Hello(HostHello::CURRENT));
        assert!(matches!(hello, Some(Ok(Response::Hello(_)))));
        control
    }

    fn answer(control: &mut Control, request: Request) -> Option<Result<Response, Error>> {
        block_on(control.handle(1, request, USB))
            .unwrap_or_else(|_| panic!("not a sensor request"))
            .result
    }

    #[test]
    fn a_bond_request_that_the_board_cannot_take_gets_an_answer() {
        let mut full = control(Capabilities::BOND_MANAGEMENT, |_, _, _| false);
        let refused = answer(&mut full, Request::ListBonds);
        assert!(matches!(refused, Some(Err(Error::Busy))));

        let mut taken = control(Capabilities::BOND_MANAGEMENT, |_, _, _| true);
        assert!(answer(&mut taken, Request::ListBonds).is_none());

        let mut without_ble = control(Capabilities::BATTERY_STREAM, |_, _, _| false);
        let refused = answer(&mut without_ble, Request::ListBonds);
        assert!(matches!(refused, Some(Err(Error::Unsupported))));
    }
}
