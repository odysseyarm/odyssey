//! The calls to one device.

use futures::stream::BoxStream;
use nalgebra::{Point2, Translation3};
use odyssey_hub_common::bond::{Bond, SystemPairingResult};
use odyssey_hub_common::config::{ExposureMode, ScreenExposurePreset};
use odyssey_hub_common::dongle::DonglePairing;
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_common::screens::TrackerScreens;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_protocol::image::ImageStreamConfig;
use odyssey_protocol::v1::{ShotDetectionMode, ShotDetectionModes};
use odyssey_protocol::{Port, ota};
use tokio::sync::watch;

use super::error::{HubError, Task};
use super::service::{HubService, updates};
use super::task_sender::TaskSender;
use crate::device_tasks::image_stream::ImageFrames;
use crate::device_tasks::{DeviceTaskMessage, DongleTaskMessage, ImpactSetting};

/// Shot lookback a device falls back to when reset.
const DEFAULT_SHOT_LOOKBACK_MS: u16 = 0;

/// One device of the hub. Every call fails while it isn't connected, except for the shot lookback.
#[derive(Clone, Debug)]
pub struct HubDevice {
    hub: HubService,
    uuid: [u8; 6],
}

#[expect(
    clippy::missing_errors_doc,
    reason = "every call fails the same way, which the type says"
)]
impl HubDevice {
    pub(super) fn new(hub: HubService, uuid: [u8; 6]) -> Self {
        Self { hub, uuid }
    }

    /// The command channel of the device's task. `call` is for the log.
    pub(super) fn task(
        &self,
        call: &'static str,
    ) -> Result<TaskSender<DeviceTaskMessage>, HubError> {
        let Some(sender) = self.hub.device_list.task_sender(self.uuid) else {
            let uuid = self.uuid;
            tracing::warn!("{call}: device {uuid:02x?} not found in device list");
            return Err(HubError::NotFound(Task::Device));
        };
        Ok(TaskSender::new(Task::Device, sender))
    }

    /// Zeroes on `target`, a place in 0..1 of the screen. `sight` is where the sight line starts on
    /// the tracker in meters, or `None` to keep it. `aim` is what the user aimed with, or `None` for
    /// where the tracker is now.
    pub async fn zero(
        &self,
        sight: Option<Translation3<f32>>,
        target: Point2<f32>,
        aim: Option<TrackingEvent>,
    ) -> Result<ZeroOutcome, HubError> {
        self.task("zero")?
            .request(|reply| DeviceTaskMessage::Zero {
                translation: sight,
                target,
                tracking_event: aim,
                reply,
            })
            .await
    }

    /// Keeps the zero for the next start.
    pub async fn save_zero(&self) -> Result<ZeroOutcome, HubError> {
        self.task("save_zero")?
            .request(DeviceTaskMessage::SaveZero)
            .await
    }

    /// Goes back to the saved zero.
    pub async fn reset_zero(&self) -> Result<ZeroOutcome, HubError> {
        self.task("reset_zero")?
            .request(DeviceTaskMessage::ResetZero)
            .await
    }

    /// Removes the zero.
    pub async fn clear_zero(&self) -> Result<ZeroOutcome, HubError> {
        self.task("clear_zero")?
            .request(DeviceTaskMessage::ClearZero)
            .await
    }

    /// Puts back the zero that the last [`Self::reset_zero`] or [`Self::clear_zero`] replaced.
    pub async fn undo_zero_change(&self) -> Result<ZeroOutcome, HubError> {
        self.task("undo_zero_change")?
            .request(DeviceTaskMessage::UndoZeroChange)
            .await
    }

    /// Where the sight line starts on the tracker in meters. `None` while the default is assumed.
    pub async fn sight_offset(&self) -> Result<Option<[f32; 2]>, HubError> {
        self.task("sight_offset")?
            .request(DeviceTaskMessage::GetSightOffset)
            .await
    }

    /// The shot lookback in milliseconds.
    pub async fn shot_lookback(&self) -> u16 {
        if let Some(ms) = self.hub.shot_lookbacks.get(self.uuid) {
            return ms;
        }
        crate::tracker_settings::saved_shot_lookback(self.uuid)
            .await
            .unwrap_or(DEFAULT_SHOT_LOOKBACK_MS)
    }

    pub(crate) async fn watch_shot_lookback(&self) -> watch::Receiver<u16> {
        let current = self.shot_lookback().await;
        self.hub.shot_lookbacks.subscribe(self.uuid, current)
    }

    /// Uses a shot lookback until the hub closes. [`Self::save_shot_lookback`] keeps it.
    pub fn set_shot_lookback(&self, ms: u16) {
        self.hub.shot_lookbacks.set(self.uuid, ms);
    }

    /// Uses the default shot lookback, and returns it.
    pub fn reset_shot_lookback(&self) -> u16 {
        self.set_shot_lookback(DEFAULT_SHOT_LOOKBACK_MS);
        DEFAULT_SHOT_LOOKBACK_MS
    }

    pub async fn save_shot_lookback(&self) -> Result<(), HubError> {
        let current = self.shot_lookback().await;
        crate::tracker_settings::save_shot_lookback(self.uuid, current)
            .await
            .map_err(|error| HubError::Failed(format!("failed to save the shot lookback: {error}")))
    }

    /// Which screens the tracker uses and where it takes its exposure from, now and after every
    /// change.
    pub async fn subscribe_tracker_screens(
        &self,
    ) -> Result<BoxStream<'static, TrackerScreens>, HubError> {
        let screens = self
            .task("subscribe_tracker_screens")?
            .request(DeviceTaskMessage::SubscribeTrackerScreens)
            .await?;
        Ok(updates(screens, |screens| screens))
    }

    /// Forgets which screens the tracker has seen, and retries its group's exposure if that failed.
    pub async fn check_screens(&self) -> Result<(), HubError> {
        self.task("check_screens")?
            .request(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
            .await
    }

    /// Chooses where the tracker takes its exposure from. Saved for the tracker.
    pub async fn set_exposure_mode(&self, mode: ExposureMode) -> Result<(), HubError> {
        self.task("set_exposure_mode")?
            .request(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
            .await
    }

    /// Gives the tracker an exposure and gain of its own and has it use them.
    pub async fn set_tracker_exposure(&self, preset: ScreenExposurePreset) -> Result<(), HubError> {
        self.task("set_tracker_exposure")?
            .request(|reply| DeviceTaskMessage::SetOwnExposure { preset, reply })
            .await
    }

    /// Whether the tracker's experimental auto exposure is on. Fails on firmware without it.
    pub async fn auto_exposure(&self) -> Result<bool, HubError> {
        self.task("auto_exposure")?
            .request(|reply| DeviceTaskMessage::GetAutoExposure { reply })
            .await
    }

    pub async fn read_register(&self, port: Port, bank: u8, address: u8) -> Result<u8, HubError> {
        self.task("read_register")?
            .request(|reply| DeviceTaskMessage::ReadRegister {
                port,
                bank,
                address,
                reply,
            })
            .await
    }

    pub async fn write_register(
        &self,
        port: Port,
        bank: u8,
        address: u8,
        data: u8,
    ) -> Result<(), HubError> {
        self.task("write_register")?
            .request(|reply| DeviceTaskMessage::WriteRegister {
                port,
                bank,
                address,
                data,
                reply,
            })
            .await
    }

    pub async fn impact_setting(&self, setting: ImpactSetting) -> Result<u8, HubError> {
        self.task("impact_setting")?
            .request(|reply| DeviceTaskMessage::ReadConfig { setting, reply })
            .await
    }

    pub async fn set_impact_setting(
        &self,
        setting: ImpactSetting,
        value: u8,
    ) -> Result<(), HubError> {
        self.task("set_impact_setting")?
            .request(|reply| DeviceTaskMessage::WriteConfig {
                setting,
                value,
                reply,
            })
            .await
    }

    /// The shot detection modes of the tracker, and the one it uses.
    pub async fn shot_detection_modes(&self) -> Result<ShotDetectionModes, HubError> {
        self.task("shot_detection_modes")?
            .request(|reply| DeviceTaskMessage::GetShotDetectionModes { reply })
            .await
    }

    pub async fn set_shot_detection_mode(&self, mode: ShotDetectionMode) -> Result<(), HubError> {
        self.task("set_shot_detection_mode")?
            .request(|reply| DeviceTaskMessage::SetShotDetectionMode { mode, reply })
            .await
    }

    /// Has the device keep its settings when it is turned off.
    pub async fn flash_settings(&self) -> Result<(), HubError> {
        self.task("flash_settings")?
            .request(|reply| DeviceTaskMessage::FlashSettings { reply })
            .await
    }

    /// Sends a vendor packet. Nothing says whether it arrived.
    pub(crate) fn write_vendor(&self, tag: u8, data: Vec<u8>) -> Result<(), HubError> {
        self.task("write_vendor")?
            .send_now(DeviceTaskMessage::WriteVendor(tag, data))
    }

    /// Sends one frame of a firmware update and returns the device's answer.
    pub async fn exchange_ota(&self, frame: Vec<u8>) -> Result<[u8; ota::STATUS_LEN], HubError> {
        self.task("exchange_ota")?
            .request(|reply| DeviceTaskMessage::OtaExchange { frame, reply })
            .await
    }

    /// Writes one part of a tracker's radio firmware, with the check sum of everything up to its end.
    pub async fn write_ota_object(
        &self,
        total: u32,
        offset: u32,
        bytes: Vec<u8>,
        crc: u32,
    ) -> Result<(), HubError> {
        self.task("write_ota_object")?
            .request(|reply| DeviceTaskMessage::WriteOtaObject {
                total,
                offset,
                bytes,
                crc,
                reply,
            })
            .await
    }

    /// Restarts the device. That it took the request doesn't mean that it tracks again.
    pub async fn reboot(&self) -> Result<(), HubError> {
        self.task("reboot")?
            .request(|reply| DeviceTaskMessage::Reboot { reply })
            .await
    }

    /// The pictures of one of the tracker's cameras, over its USB cable. Dropping them stops the
    /// camera. An older tracker has to be restarted after that before it tracks again.
    pub async fn stream_images(&self, config: ImageStreamConfig) -> Result<ImageFrames, HubError> {
        let started = self
            .task("stream_images")?
            .request(|reply| DeviceTaskMessage::StartImages { config, reply })
            .await?;
        Ok(started?)
    }

    pub async fn rename(&self, name: String) -> Result<(), HubError> {
        // The firmware stores the name in flash and updates its BLE advertising.
        self.task("rename")?
            .request(|reply| DeviceTaskMessage::SetDeviceName {
                name: name.clone(),
                reply,
            })
            .await
            .inspect_err(|error| tracing::warn!("rename: {error}"))?;
        self.hub.device_list.rename(self.uuid, &name);
        self.hub.device_list_change_sender.send_replace(());
        Ok(())
    }

    /// The Bluetooth pairings that the tracker keeps. Needs its USB cable.
    pub async fn bonds(&self) -> Result<Vec<Bond>, HubError> {
        self.task("bonds")?
            .request(|reply| DeviceTaskMessage::ListBonds { reply })
            .await
    }

    /// Has the tracker forget one host. Needs its USB cable.
    pub async fn remove_bond(&self, host: [u8; 6]) -> Result<(), HubError> {
        tracing::info!("remove_bond for device {:02x?}: {host:02x?}", self.uuid);
        self.task("remove_bond")?
            .request(|reply| DeviceTaskMessage::RemoveBond {
                bd_addr: host,
                reply,
            })
            .await
    }

    /// Has the tracker forget every host.
    pub async fn clear_bonds(&self) -> Result<(), HubError> {
        tracing::info!("clear_bonds for device {:02x?}", self.uuid);
        self.task("clear_bonds")?
            .request(|reply| DeviceTaskMessage::ClearBond { reply })
            .await
    }

    /// Pairs the tracker with this computer's Bluetooth. Needs its USB cable, and returns once the
    /// pairing is settled.
    pub async fn pair_system_bluetooth(
        &self,
        timeout_ms: u32,
    ) -> Result<SystemPairingResult, HubError> {
        tracing::info!("pair_system_bluetooth for device {:02x?}", self.uuid);
        self.task("pair_system_bluetooth")?
            .request(|reply| DeviceTaskMessage::PairSystemBluetooth { timeout_ms, reply })
            .await
    }

    /// Pairs the tracker with a dongle. Both are plugged into this computer, so it takes no pairing
    /// mode and no waiting. The dongle forgets the tracker it had.
    pub async fn pair_with_dongle(&self, dongle: &str) -> Result<DonglePairing, HubError> {
        let uuid = self.uuid;
        tracing::info!("pair_with_dongle for device {uuid:02x?} and dongle {dongle}");
        let dongle = self.hub.dongle_task(dongle)?;
        let tracker = self
            .task("pair_with_dongle")?
            .request(|reply| DeviceTaskMessage::PairingLink { reply })
            .await?;
        dongle
            .request(|reply| DongleTaskMessage::PairTracker { tracker, reply })
            .await
    }
}
