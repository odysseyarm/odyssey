//! The exposure and gain an ATS Lite1 uses, and whether it shares them, has custom ones, or leaves
//! them to auto exposure.

use futures::StreamExt as _;
use gpui::Div;
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_server_interface::{ExposureMode, ScreenGroupsReply, TrackingExposurePreset};

use super::registers::{NEAR_FIELD_PORT, Register, Registers};
use crate::components::ui;
use crate::theme::Palette;

const EXPOSURE: Register = Register::new(0x00, 0x67);
const GAIN: Register = Register::new(0x00, 0x68);
/// Register 0x68 accepts 1 to 8, and the sensor amplifies by 4x the value (PixArt, by email).
pub(super) const PAG_GAIN_RANGE: core::ops::RangeInclusive<u8> = 1..=8;

// The exposure register holds 100us units in its low 7 bits and the
// "LED always on" flag in bit 7.
const EXPOSURE_UNIT_US: u16 = 100;
const EXPOSURE_UNITS_MASK: u8 = 0x7F;
const LED_ALWAYS_ON_FLAG: u8 = 0x80;

// The exposure register's 7 bits of 100us units make 12700us the ceiling.
// Anything finer than 100us is truncated by the device.
pub(super) const PAG_MAX_EXPOSURE_US: u16 = 12_700;

/// The sensor exposes 1000 µs for a register value of 0, the same as for 10 (PixArt, by email).
const EXPOSURE_ZERO_US: u16 = 1000;

const GROUPS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExposureGain {
    pub(crate) exposure_us: u16,
    pub(crate) gain: u8,
}

pub(crate) async fn read_live_exposure(client: &DeviceClient) -> eros::Result<ExposureGain> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    let exposure_us = decode_exposure_us(registers.read(EXPOSURE).await?);
    let gain = registers.read(GAIN).await?;
    if !PAG_GAIN_RANGE.contains(&gain) {
        eros::bail!("Invalid camera gain: {gain}");
    }
    Ok(ExposureGain { exposure_us, gain })
}

async fn write_tracker_exposure(client: &DeviceClient, values: ExposureGain) -> eros::Result<()> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    registers
        .write(EXPOSURE, encode_exposure(values.exposure_us))
        .await?;
    registers.write(GAIN, values.gain).await?;
    Ok(())
}

/// Where a tracker takes its exposure from. Its firmware has the last word on auto exposure, which
/// can be on without a saved choice. Older firmware can't use a group's exposure, so it has its own
/// when auto exposure is off.
pub(super) fn exposure_mode(reply: &ScreenGroupsReply, auto: Option<bool>) -> ExposureMode {
    if auto == Some(true) {
        ExposureMode::Auto
    } else if reply.presets_supported {
        ExposureMode::try_from(reply.exposure_mode).unwrap_or(ExposureMode::Group)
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
    pub(super) id: u32,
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
        preset: TrackingExposurePreset,
    ) -> eros::Result<()> {
        if self.from_groups {
            device.set_tracker_exposure(preset).await?;
            return Ok(());
        }
        // Older firmware takes them only through its registers, and keeps them only in flash.
        let values = ExposureGain {
            exposure_us: preset.exposure_us.try_into()?,
            gain: preset.gain.try_into()?,
        };
        write_tracker_exposure(device, values).await?;
        device.flash_settings().await?;
        Ok(())
    }
}

pub(super) async fn exposure_source(client: &DeviceClient) -> eros::Result<ExposureSource> {
    let live = read_live_exposure(client).await?;
    let auto = client.auto_exposure().await.ok();
    let mut updates = client.subscribe_screen_groups().await?;
    let reply = tokio::time::timeout(GROUPS_TIMEOUT, updates.next())
        .await?
        .ok_or_else(|| eros::error!("The hub sent no screen groups"))??;
    Ok(ExposureSource {
        mode: exposure_mode(&reply, auto),
        live,
        group: reply
            .groups
            .iter()
            .find(|group| Some(group.id) == reply.active_group)
            .map(|group| SourceGroup {
                id: group.id,
                name: group.name.clone(),
                preset: group.preset.as_ref().and_then(|preset| {
                    Some(ExposureGain {
                        exposure_us: preset.exposure_us.try_into().ok()?,
                        gain: preset.gain.try_into().ok()?,
                    })
                }),
            }),
        from_groups: reply.presets_supported,
        auto: auto.is_some(),
    })
}

fn decode_exposure_us(raw: u8) -> u16 {
    match raw & EXPOSURE_UNITS_MASK {
        0 => EXPOSURE_ZERO_US,
        units => u16::from(units) * EXPOSURE_UNIT_US,
    }
}

/// Exposure register value for `exposure_us`, with the LED forced on. Below 100 µs it is the
/// shortest exposure, 100 µs, because the register's 0 means 1000 µs.
fn encode_exposure(exposure_us: u16) -> u8 {
    let units = (exposure_us / EXPOSURE_UNIT_US).clamp(1, EXPOSURE_UNITS_MASK.into());
    // Clamped to 7 bits, so the conversion can't fail.
    u8::try_from(units).unwrap_or(EXPOSURE_UNITS_MASK) | LED_ALWAYS_ON_FLAG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracker_offers_and_shows_what_its_firmware_supports() {
        let reply = |presets_supported, mode: ExposureMode| ScreenGroupsReply {
            presets_supported,
            exposure_mode: mode.into(),
            ..ScreenGroupsReply::default()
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

        let (own, bay) = (
            ExposureGain {
                exposure_us: 4000,
                gain: 4,
            },
            ExposureGain {
                exposure_us: 800,
                gain: 2,
            },
        );
        let source = |mode, preset, from_groups, auto| ExposureSource {
            mode,
            live: own,
            group: Some(SourceGroup {
                id: 1,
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
    fn exposure_is_bounded_and_encoded_in_100us_units() {
        for (exposure_us, encoded, decoded_us) in [
            (0, 0x81, 100),
            (99, 0x81, 100),
            (100, 0x81, 100),
            (12_700, 0xFF, 12_700),
        ] {
            assert_eq!(encode_exposure(exposure_us), encoded);
            assert_eq!(decode_exposure_us(encoded), decoded_us);
            assert_eq!(decode_exposure_us(encoded & 0x7F), decoded_us);
        }
        assert_eq!(decode_exposure_us(0x80), 1000, "register 0 exposes 1000 µs");
    }
}
