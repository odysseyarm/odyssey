//! The exposure and gain saved in an ATS Lite1, and what uses them. The tracker's settings edit
//! them and the Screens page shows them.

use futures::StreamExt as _;
use gpui::Div;
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_server_interface::{ExposureMode, ScreenGroupsReply};

use super::product_ids::SensorFamily;
use super::registers::{NEAR_FIELD_PORT, Register, Registers, WIDE_FIELD_PORT};
use crate::components::ui;
use crate::theme::Palette;

const EXPOSURE: Register = Register::new(0x00, 0x67);
const GAIN: Register = Register::new(0x00, 0x68);
const CONFIGURED_EXPOSURE: Register = Register::new(0xff, 0x67);
const CONFIGURED_GAIN: Register = Register::new(0xff, 0x68);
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

/// What a tracker does without a group's exposure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrackerExposure {
    /// The values someone set. Older firmware can't tell them from the ones in use.
    pub(crate) set: ExposureGain,
    /// The values in use when they were read. Auto exposure moves them.
    pub(crate) live: ExposureGain,
    /// Whether the firmware's auto exposure is on, or `None` when it has none.
    pub(crate) auto: Option<bool>,
}

/// Whether the tracker has one exposure and gain to set. The two-camera models keep their own
/// values for each camera in their settings.
pub(crate) fn has_tracker_exposure(product_id: u16) -> bool {
    SensorFamily::for_product(product_id) == Some(SensorFamily::Pag)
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

pub(super) async fn configured(client: &DeviceClient) -> eros::Result<ExposureGain> {
    let registers = Registers::new(client, WIDE_FIELD_PORT);
    let raw = registers.read(CONFIGURED_EXPOSURE).await?;
    let gain = registers.read(CONFIGURED_GAIN).await?;
    if raw & EXPOSURE_UNITS_MASK == 0 || !PAG_GAIN_RANGE.contains(&gain) {
        eros::bail!("Invalid configured exposure or gain");
    }
    Ok(ExposureGain {
        exposure_us: decode_exposure_us(raw),
        gain,
    })
}

pub(crate) async fn read_tracker_exposure(client: &DeviceClient) -> eros::Result<TrackerExposure> {
    let live = read_live_exposure(client).await?;
    Ok(TrackerExposure {
        set: configured(client).await.unwrap_or(live),
        live,
        auto: client.auto_exposure().await.ok(),
    })
}

/// Writes the tracker's own exposure and gain. While a screen group sets the exposure, the hub
/// keeps them until the tracker leaves the group's.
pub(super) async fn write_tracker_exposure(
    client: &DeviceClient,
    values: ExposureGain,
) -> eros::Result<()> {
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
pub(crate) fn exposure_mode(reply: &ScreenGroupsReply, auto: Option<bool>) -> ExposureMode {
    if auto == Some(true) {
        ExposureMode::Auto
    } else if reply.presets_supported {
        ExposureMode::try_from(reply.exposure_mode).unwrap_or(ExposureMode::Group)
    } else {
        ExposureMode::Fixed
    }
}

pub(crate) const fn mode_name(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Group => "From group",
        ExposureMode::Fixed => "From tracker",
        ExposureMode::Auto => "Auto",
    }
}

/// Marks a tracker that doesn't take its exposure from its group, so nobody has to remember it.
pub(crate) fn override_badge(p: &Palette, mode: ExposureMode) -> Option<Div> {
    let text = match mode {
        ExposureMode::Group => return None,
        ExposureMode::Fixed => "Exposure from tracker",
        ExposureMode::Auto => "Auto exposure",
    };
    Some(ui::badge(p, text))
}

/// Where a tracker's exposure comes from, and what it can come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExposureSource {
    pub(super) mode: ExposureMode,
    /// What the camera used when this was read.
    pub(super) live: ExposureGain,
    /// The group the tracker follows, and whether it has a saved exposure.
    pub(super) group: Option<(String, bool)>,
    from_groups: bool,
    auto: bool,
}

impl ExposureSource {
    /// Empty when the firmware offers no choice.
    pub(super) fn choices(&self) -> &'static [ExposureMode] {
        match (self.from_groups, self.auto) {
            (true, true) => &[ExposureMode::Group, ExposureMode::Fixed, ExposureMode::Auto],
            (true, false) => &[ExposureMode::Group, ExposureMode::Fixed],
            (false, true) => &[ExposureMode::Fixed, ExposureMode::Auto],
            (false, false) => &[],
        }
    }

    /// Whether the tracker's own exposure and gain are the ones to edit. While something else sets
    /// them, a second pair of numbers only confuses.
    pub(super) fn shows_own(&self) -> bool {
        self.mode == ExposureMode::Fixed || self.choices().is_empty()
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
            .map(|group| (group.name.clone(), group.preset.is_some())),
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

        let source = |mode, group, from_groups, auto| ExposureSource {
            mode,
            live: ExposureGain {
                exposure_us: 4000,
                gain: 4,
            },
            group,
            from_groups,
            auto,
        };
        let group = |saved| Some(("Living room".to_owned(), saved));
        assert!(!source(ExposureMode::Group, group(true), true, true).shows_own());
        assert!(!source(ExposureMode::Group, group(false), true, true).shows_own());
        assert!(!source(ExposureMode::Auto, None, false, true).shows_own());
        assert!(source(ExposureMode::Fixed, group(true), true, true).shows_own());
        assert_eq!(
            source(ExposureMode::Fixed, None, false, false).choices(),
            []
        );
        assert_eq!(
            source(ExposureMode::Fixed, None, false, true).choices(),
            [ExposureMode::Fixed, ExposureMode::Auto],
            "older firmware can't use a group's",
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
