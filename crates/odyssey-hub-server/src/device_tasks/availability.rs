//! Which reports and endpoints a unit's link supports, worked out from its `Hello` and the
//! endpoint list it reports.

use odyssey_hub_common::device::{Availability, DeviceAvailability};
use odyssey_protocol::v1::rpc::{endpoint_key as key, tracker_endpoints as ep};
use odyssey_protocol::v1::{Capabilities, Hello, ReportKind, WireKey};
use odyssey_usb::device::VmDevice;

/// Resolves report and endpoint support for one link. Unknown endpoint support stays
/// unknown when firmware predates endpoint discovery or the query fails.
pub(super) async fn for_link(device: &VmDevice, hello: &Hello) -> DeviceAvailability {
    if !device.control_ready() {
        return DeviceAvailability::default();
    }
    let result = device.supported_endpoints().await;
    if let Err(error) = &result {
        tracing::warn!(%error, "Could not query tracker endpoints");
    }
    resolve(hello, result.ok().flatten())
}

pub(super) fn cached(device: &VmDevice) -> DeviceAvailability {
    if device.control_ready() {
        resolve(device.hello(), device.known_endpoints())
    } else {
        DeviceAvailability::default()
    }
}

fn resolve(hello: &Hello, endpoints: Option<&[WireKey]>) -> DeviceAvailability {
    let endpoint_state = |required: &[WireKey]| {
        let Some(endpoints) = &endpoints else {
            return Availability::Unknown;
        };
        if required.iter().all(|key| endpoints.contains(key)) {
            Availability::Available
        } else {
            Availability::Unavailable
        }
    };
    let markers = super::connection::markers_supported(hello);
    // An ATS VM sends means and an ATS Lite sends batches of samples.
    let imu = hello.supports_report(ReportKind::Imu) && hello.supports_report(ReportKind::ImuBatch);
    let streams = endpoint_state(&[key::<ep::StreamUpdateEp>()]);
    DeviceAvailability {
        tracking: if markers {
            streams
        } else {
            Availability::Unavailable
        },
        alignment: if markers && imu {
            streams
        } else {
            Availability::Unavailable
        },
        rename: endpoint_state(&[key::<ep::SetNameEp>()]),
        camera_settings: endpoint_state(&[
            key::<ep::ReadRegisterEp>(),
            key::<ep::WriteRegisterEp>(),
            key::<ep::ReadConfigEp>(),
            key::<ep::WriteConfigEp>(),
            key::<ep::FlashSettingsEp>(),
        ]),
        battery: if hello.capabilities.contains(Capabilities::BATTERY_STREAM)
            && hello.supports_report(ReportKind::Battery)
        {
            streams
        } else {
            Availability::Unavailable
        },
        firmware_update: endpoint_state(&[key::<ep::OtaEp>(), key::<ep::NrfDfuEp>()]),
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::DeviceKind;

    use super::*;

    #[test]
    fn discovery_failure_is_distinct_from_known_missing_features() {
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            0x5211,
            [0; 6],
            odyssey_protocol::FirmwareVersion::default(),
            Capabilities::BATTERY_STREAM,
            512,
        );
        assert_eq!(resolve(&hello, None).rename, Availability::Unknown);
        let keys = [key::<ep::StreamUpdateEp>()];
        hello.data_schema_hash[0] ^= 1;
        hello.extensions.0[2 + ReportKind::Battery as usize * 4] ^= 1;
        let features = resolve(&hello, Some(&keys));
        assert_eq!(features.rename, Availability::Unavailable);
        assert_eq!(features.battery, Availability::Unavailable);
        assert_eq!(features.tracking, Availability::Available);
        assert_eq!(
            resolve(&hello, Some(&[])).tracking,
            Availability::Unavailable
        );
    }
}
