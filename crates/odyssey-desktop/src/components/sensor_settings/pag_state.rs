//! The PAG sensor's tunable registers: reading them, validating the form's values, and writing
//! them back. `tracker_exposure` reads and writes the exposure and gain.

use odyssey_hub_client::client::DeviceClient;

use super::field_issue::{FieldChecker, FieldIssue};
use super::registers::{NEAR_FIELD_PORT, Register, RegisterRun, Registers};
use super::tracker_exposure::{
    ExposureGain, PAG_GAIN_RANGE, PAG_MAX_EXPOSURE_US, configured, read_live_exposure,
    write_tracker_exposure,
};

// PAG7665 register map (used for product_id 0x5211).
const FPS: Register = Register::new(0x00, 0x13);
const LIGHT_THRESHOLD: Register = Register::new(0x00, 0x6D);
const AREA_LOWER: RegisterRun<2> = RegisterRun::new(0x00, [0x6E, 0x6F]);
const AREA_UPPER: RegisterRun<2> = RegisterRun::new(0x00, [0x70, 0x71]);

#[derive(Clone, PartialEq, Default)]
pub(super) struct PagState {
    pub(super) fps: String,
    pub(super) exposure_us: String,
    pub(super) gain: String,
    pub(super) light_threshold: String,
    pub(super) area_lower: String,
    pub(super) area_upper: String,
}

pub(super) async fn pag_load_from_device(client: &DeviceClient) -> eros::Result<PagState> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    let fps = registers.read(FPS).await?;
    let exposure = match configured(client).await {
        Ok(exposure) => exposure,
        Err(_) => read_live_exposure(client).await?,
    };
    let light_threshold = registers.read(LIGHT_THRESHOLD).await?;
    let area_lower = registers.read_u16(AREA_LOWER).await?;
    let area_upper = registers.read_u16(AREA_UPPER).await?;

    Ok(PagState {
        fps: fps.to_string(),
        exposure_us: exposure.exposure_us.to_string(),
        gain: exposure.gain.to_string(),
        light_threshold: light_threshold.to_string(),
        area_lower: area_lower.to_string(),
        area_upper: area_upper.to_string(),
    })
}

/// PAG sensor settings after validation.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct PagValues {
    pub(super) fps: u8,
    pub(super) exposure: ExposureGain,
    pub(super) light_threshold: u8,
    pub(super) area_lower: u16,
    pub(super) area_upper: u16,
}

pub(super) fn pag_validate(state: &PagState) -> Result<PagValues, Vec<FieldIssue>> {
    let mut check = FieldChecker::default();
    let fps = check.check_u8_in(PAG_FPS, &state.fps, 1..=u8::MAX);
    let exposure_us = check.check_u16_up_to(PAG_EXPOSURE, &state.exposure_us, PAG_MAX_EXPOSURE_US);
    let gain = check.check_u8_in(PAG_GAIN, &state.gain, PAG_GAIN_RANGE);
    let light_threshold = check.check_u8(PAG_LIGHT, &state.light_threshold);
    let area_lower = check.check_u16(PAG_AREA_MIN, &state.area_lower);
    let area_upper = check.check_u16(PAG_AREA_MAX, &state.area_upper);

    let (
        Some(fps),
        Some(exposure_us),
        Some(gain),
        Some(light_threshold),
        Some(area_lower),
        Some(area_upper),
    ) = (
        fps,
        exposure_us,
        gain,
        light_threshold,
        area_lower,
        area_upper,
    )
    else {
        return Err(check.into_issues());
    };

    Ok(PagValues {
        fps,
        exposure: ExposureGain { exposure_us, gain },
        light_threshold,
        area_lower,
        area_upper,
    })
}

pub(super) async fn pag_apply_to_device(
    client: &DeviceClient,
    values: &PagValues,
    loaded: Option<&PagValues>,
) -> eros::Result<()> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    let changed = |field: fn(&PagValues) -> u32| loaded.is_none_or(|l| field(l) != field(values));
    if changed(|v| u32::from(v.fps)) {
        registers.write(FPS, values.fps).await?;
    }
    if loaded.is_none_or(|loaded| loaded.exposure != values.exposure) {
        write_tracker_exposure(client, values.exposure).await?;
    }
    if changed(|v| u32::from(v.light_threshold)) {
        registers
            .write(LIGHT_THRESHOLD, values.light_threshold)
            .await?;
    }
    if changed(|v| u32::from(v.area_lower)) {
        registers.write_u16(AREA_LOWER, values.area_lower).await?;
    }
    if changed(|v| u32::from(v.area_upper)) {
        registers.write_u16(AREA_UPPER, values.area_upper).await?;
    }
    Ok(())
}

/// The Lite1 firmware's own defaults (`PagSettings::default` in `atslite-common/src/settings.rs`).
pub(super) fn pag_load_defaults() -> PagState {
    PagState {
        fps: "180".into(),
        exposure_us: "4000".into(),
        gain: "4".into(),
        light_threshold: "120".into(),
        area_lower: "10".into(),
        area_upper: "500".into(),
    }
}

pub(super) const PAG_FPS: &str = "Frame rate";
pub(super) const PAG_EXPOSURE: &str = "Exposure";
pub(super) const PAG_GAIN: &str = "Gain";
pub(super) const PAG_LIGHT: &str = "Light threshold";
pub(super) const PAG_AREA_MIN: &str = "Area threshold min";
pub(super) const PAG_AREA_MAX: &str = "Area threshold max";
