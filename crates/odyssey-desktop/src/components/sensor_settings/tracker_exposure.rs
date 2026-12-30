//! The exposure and gain an ATS Lite1 uses, and whether it shares them, has custom ones, or leaves
//! them to auto exposure.

use futures::StreamExt as _;
use gpui::Div;
use odyssey_hub_client::client::{Client, DeviceClient};
use odyssey_hub_common::config::{ExposureMode, ScreenExposurePreset, ScreenGroupId};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::screens::{ScreenGroupInfo, ScreensInUse, TrackerScreens};
use odyssey_protocol::defaults::pag7665;
use odyssey_protocol::pag7665::{EXPOSURE_REGISTER, Exposure, GAIN_REGISTER, Gain};

use super::registers::{NEAR_FIELD_PORT, Register, Registers};
use crate::components::ui;
use crate::theme::Palette;

const EXPOSURE: Register = Register::new(0x00, EXPOSURE_REGISTER);
const GAIN: Register = Register::new(0x00, GAIN_REGISTER);

const GROUPS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExposureGain {
    pub(crate) exposure: Exposure,
    pub(crate) gain: Gain,
}

impl ExposureGain {
    /// What a new tracker uses.
    pub(crate) fn shipped() -> Self {
        Self {
            exposure: Exposure::from_register(pag7665::EXPOSURE),
            gain: Gain::new(pag7665::GAIN).expect("trackers ship with a gain they take"),
        }
    }

    /// `None` if no tracker can use what the hub sent.
    pub(crate) fn from_preset(preset: ScreenExposurePreset) -> Option<Self> {
        Some(Self {
            exposure: Exposure::from_exact_micros(preset.exposure_us)?,
            gain: Gain::new(preset.gain)?,
        })
    }
}

impl From<ExposureGain> for ScreenExposurePreset {
    fn from(values: ExposureGain) -> Self {
        Self {
            exposure_us: values.exposure.micros(),
            gain: values.gain.get(),
        }
    }
}

pub(crate) async fn read_live_exposure(client: &DeviceClient) -> eros::Result<ExposureGain> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    let exposure = Exposure::from_register(registers.read(EXPOSURE).await?);
    let gain = registers.read(GAIN).await?;
    let gain = Gain::new(gain).ok_or_else(|| eros::error!("Invalid camera gain: {gain}"))?;
    Ok(ExposureGain { exposure, gain })
}

async fn write_tracker_exposure(client: &DeviceClient, values: ExposureGain) -> eros::Result<()> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    registers
        .write(EXPOSURE, values.exposure.register())
        .await?;
    registers.write(GAIN, values.gain.get()).await?;
    Ok(())
}

/// Where a tracker takes its exposure from. Its firmware has the last word on auto exposure, which
/// can be on without a saved choice. Older firmware can't use a group's exposure, so it has its own
/// when auto exposure is off.
pub(super) fn exposure_mode(reply: &TrackerScreens, auto: Option<bool>) -> ExposureMode {
    if auto == Some(true) {
        ExposureMode::Auto
    } else if reply.presets_supported {
        reply.exposure_mode
    } else {
        ExposureMode::Fixed
    }
}

/// Marks a tracker that doesn't share the exposure of its screen, so nobody has to remember it.
pub(crate) const fn override_label(mode: ExposureMode) -> Option<&'static str> {
    match mode {
        ExposureMode::Group => None,
        ExposureMode::Fixed => Some("Custom exposure"),
        ExposureMode::Auto => Some("Auto exposure"),
    }
}

/// [`override_label`] as a badge.
pub(crate) fn override_badge(p: &Palette, mode: ExposureMode) -> Option<Div> {
    override_label(mode).map(|text| ui::badge(p, text))
}

/// The group a tracker uses, and the exposure it gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SourceGroup {
    pub(super) id: ScreenGroupId,
    pub(super) name: String,
    preset: Option<ExposureGain>,
}

/// Where a tracker's exposure comes from, and what it can come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExposureSource {
    pub(super) mode: ExposureMode,
    /// What the camera used when this was read.
    live: ExposureGain,
    pub(super) group: Option<SourceGroup>,
    from_groups: bool,
    auto: bool,
}

impl ExposureSource {
    /// Empty when the firmware offers no choice.
    pub(super) fn choices(&self) -> &'static [ExposureMode] {
        match (self.from_groups && self.group.is_some(), self.auto) {
            (true, true) => &[ExposureMode::Group, ExposureMode::Fixed, ExposureMode::Auto],
            (true, false) => &[ExposureMode::Group, ExposureMode::Fixed],
            (false, true) => &[ExposureMode::Fixed, ExposureMode::Auto],
            (false, false) => &[],
        }
    }

    /// The group that a new exposure is saved for. `None` saves it for the tracker alone.
    pub(super) fn shared_with(&self) -> Option<&SourceGroup> {
        self.group
            .as_ref()
            .filter(|_| self.mode == ExposureMode::Group)
    }

    /// The group whose exposure the tracker would share, if nobody has set one yet.
    pub(super) fn unset_group(&self) -> Option<&SourceGroup> {
        self.shared_with().filter(|group| group.preset.is_none())
    }

    /// The exposure and gain to show.
    pub(super) fn values(&self) -> ExposureGain {
        self.shared_with()
            .and_then(|group| group.preset)
            .unwrap_or(self.live)
    }

    /// Saves the tracker's own exposure and gain, and has it use them.
    pub(super) async fn save_own(
        &self,
        device: &DeviceClient,
        values: ExposureGain,
    ) -> eros::Result<()> {
        if self.from_groups {
            device.set_tracker_exposure(values.into()).await?;
            return Ok(());
        }
        // Older firmware takes them only through its registers, and keeps them only in flash.
        write_tracker_exposure(device, values).await?;
        device.flash_settings().await?;
        Ok(())
    }
}

/// The group with this id. The list can be a moment behind the tracker.
async fn listed_group(client: &Client, id: ScreenGroupId) -> eros::Result<ScreenGroupInfo> {
    let mut lists = client.subscribe_screen_group_list().await?;
    while let Some(list) = lists.next().await {
        let mut groups = list?.groups.into_iter();
        if let Some(group) = groups.find(|group| group.id == id) {
            return Ok(group);
        }
    }
    Err(eros::error!("The hub has no screen group {}", id.get()))
}

pub(super) async fn exposure_source(
    client: &Client,
    device: Device,
) -> eros::Result<ExposureSource> {
    let tracker = client.device(device);
    let live = read_live_exposure(&tracker).await?;
    let auto = tracker.auto_exposure().await.ok();
    let mut updates = tracker.subscribe_tracker_screens().await?;
    let reply = tokio::time::timeout(GROUPS_TIMEOUT, updates.next())
        .await?
        .ok_or_else(|| eros::error!("The hub sent no screens for the tracker"))??;
    let mode = exposure_mode(&reply, auto);
    let group = match reply.uses {
        Some(ScreensInUse::Group(id)) => {
            Some(tokio::time::timeout(GROUPS_TIMEOUT, listed_group(client, id)).await??)
        }
        Some(ScreensInUse::Chosen(chosen)) => Some(chosen),
        None => None,
    };
    Ok(ExposureSource {
        mode,
        live,
        group: group.map(|group| SourceGroup {
            id: group.id,
            preset: group.exposure.and_then(ExposureGain::from_preset),
            name: group.name,
        }),
        from_groups: reply.presets_supported,
        auto: auto.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracker_offers_and_shows_what_its_firmware_supports() {
        let reply = |presets_supported, mode: ExposureMode| TrackerScreens {
            presets_supported,
            exposure_mode: mode,
            ..TrackerScreens::default()
        };
        for (supported, saved, auto, shown) in [
            (true, ExposureMode::Group, Some(false), ExposureMode::Group),
            (true, ExposureMode::Fixed, Some(false), ExposureMode::Fixed),
            (true, ExposureMode::Group, Some(true), ExposureMode::Auto),
            (false, ExposureMode::Group, Some(true), ExposureMode::Auto),
            (false, ExposureMode::Group, None, ExposureMode::Fixed),
        ] {
            assert_eq!(exposure_mode(&reply(supported, saved), auto), shown);
        }

        let values = |exposure_us, gain| {
            ExposureGain::from_preset(ScreenExposurePreset { exposure_us, gain }).unwrap()
        };
        let (own, bay) = (values(4000, 4), values(800, 2));
        let source = |mode, preset, from_groups, auto| ExposureSource {
            mode,
            live: own,
            group: Some(SourceGroup {
                id: 1.into(),
                name: "Bay 1".to_owned(),
                preset,
            }),
            from_groups,
            auto,
        };
        assert_eq!(
            source(ExposureMode::Group, Some(bay), true, true).values(),
            bay
        );
        assert_eq!(source(ExposureMode::Group, None, true, true).values(), own);
        assert_eq!(
            source(ExposureMode::Auto, Some(bay), true, true).values(),
            own
        );
        assert_eq!(
            source(ExposureMode::Fixed, None, false, false).choices(),
            []
        );
        assert_eq!(
            source(ExposureMode::Fixed, None, false, true).choices(),
            [ExposureMode::Fixed, ExposureMode::Auto],
            "older firmware can't use a group's",
        );
        let mut alone = source(ExposureMode::Fixed, None, true, true);
        alone.group = None;
        assert_eq!(
            alone.choices(),
            [ExposureMode::Fixed, ExposureMode::Auto],
            "there is no group to follow",
        );
    }

    #[test]
    fn a_shared_exposure_that_no_tracker_can_use_counts_as_none() {
        for (exposure_us, gain) in [(4050, 4), (0, 4), (u16::MAX, 4), (4000, 0), (4000, 9)] {
            let preset = ScreenExposurePreset { exposure_us, gain };
            assert_eq!(ExposureGain::from_preset(preset), None);
        }
        let preset = ScreenExposurePreset {
            exposure_us: 12_700,
            gain: 8,
        };
        let values = ExposureGain::from_preset(preset).unwrap();
        assert_eq!(ScreenExposurePreset::from(values), preset);
    }
}
