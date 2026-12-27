//! The PAG sensor's tunable registers: reading them, validating the form's values, and writing
//! them back. `tracker_exposure` reads and writes the exposure and gain.

use odyssey_hub_client::client::DeviceClient;
use odyssey_protocol::pag7665::{FRAME_RATES, LARGEST_AREAS};

use super::field_issue::{FieldChecker, FieldIssue};
use super::registers::{NEAR_FIELD_PORT, Register, RegisterRun, Registers};

// PAG7665 register map (used for product_id 0x5211).
const FPS: Register = Register::new(0x00, 0x13);
const LIGHT_THRESHOLD: Register = Register::new(0x00, 0x6D);
const AREA_LOWER: RegisterRun<2> = RegisterRun::new(0x00, [0x6E, 0x6F]);
const AREA_UPPER: RegisterRun<2> = RegisterRun::new(0x00, [0x70, 0x71]);

#[derive(Clone, PartialEq, Default)]
pub(super) struct PagState {
    pub(super) fps: String,
    pub(super) light_threshold: String,
    pub(super) area_lower: String,
    pub(super) area_upper: String,
}

pub(super) async fn pag_load_from_device(client: &DeviceClient) -> eros::Result<PagState> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    let fps = registers.read(FPS).await?;
    let light_threshold = registers.read(LIGHT_THRESHOLD).await?;
    let area_lower = registers.read_u16(AREA_LOWER).await?;
    let area_upper = registers.read_u16(AREA_UPPER).await?;

    Ok(PagState {
        fps: fps.to_string(),
        light_threshold: light_threshold.to_string(),
        area_lower: area_lower.to_string(),
        area_upper: area_upper.to_string(),
    })
}

/// PAG sensor settings after validation.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct PagValues {
    pub(super) fps: u8,
    pub(super) light_threshold: u8,
    pub(super) area_lower: u16,
    pub(super) area_upper: u16,
}

pub(super) fn pag_validate(state: &PagState) -> Result<PagValues, Vec<FieldIssue>> {
    let mut check = FieldChecker::default();
    let fps = check.check(PAG_FPS, &state.fps, &FRAME_RATES);
    let light_threshold = check.check(PAG_LIGHT, &state.light_threshold, &(0..=u8::MAX));
    let area_upper = check.check(PAG_AREA_MAX, &state.area_upper, &LARGEST_AREAS);
    let area_lower = check.check(
        PAG_AREA_MIN,
        &state.area_lower,
        &(0..=area_upper.unwrap_or(u16::MAX)),
    );

    let (Some(fps), Some(light_threshold), Some(area_lower), Some(area_upper)) =
        (fps, light_threshold, area_lower, area_upper)
    else {
        return Err(check.into_issues());
    };

    Ok(PagValues {
        fps,
        light_threshold,
        area_lower,
        area_upper,
    })
}

/// Writes the values the tracker doesn't hold yet. The hub refuses the frame rate of a tracker that
/// uses a shared exposure, so an unchanged one must not be written.
///
/// What the tracker holds is read each time. A save that failed halfway changed some of it.
pub(super) async fn pag_apply_to_device(
    client: &DeviceClient,
    values: &PagValues,
) -> eros::Result<()> {
    let registers = Registers::new(client, NEAR_FIELD_PORT);
    if registers.read(FPS).await? != values.fps {
        registers.write(FPS, values.fps).await?;
    }
    if registers.read(LIGHT_THRESHOLD).await? != values.light_threshold {
        registers
            .write(LIGHT_THRESHOLD, values.light_threshold)
            .await?;
    }
    if registers.read_u16(AREA_LOWER).await? != values.area_lower {
        registers.write_u16(AREA_LOWER, values.area_lower).await?;
    }
    if registers.read_u16(AREA_UPPER).await? != values.area_upper {
        registers.write_u16(AREA_UPPER, values.area_upper).await?;
    }
    Ok(())
}

/// The Lite1 firmware's own defaults (`PagSettings::default` in `atslite-common/src/settings.rs`).
pub(super) fn pag_load_defaults() -> PagState {
    PagState {
        fps: "180".into(),
        light_threshold: "120".into(),
        area_lower: "10".into(),
        area_upper: "500".into(),
    }
}

pub(super) const PAG_FPS: &str = "Frame rate";
pub(super) const PAG_LIGHT: &str = "Light threshold";
pub(super) const PAG_AREA_MIN: &str = "Area threshold min";
pub(super) const PAG_AREA_MAX: &str = "Area threshold max";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sensor_settings::field_issue::test_support::{issues, ok};

    #[test]
    fn settings_that_stop_the_sensor_are_refused() {
        ok(pag_validate(&pag_load_defaults()));
        let refused = |change: fn(&mut PagState)| {
            let mut state = pag_load_defaults();
            change(&mut state);
            issues(pag_validate(&state))
                .iter()
                .map(|issue| issue.field)
                .collect::<Vec<_>>()
        };
        assert_eq!(refused(|state| state.fps = "0".into()), [PAG_FPS]);
        assert_eq!(
            refused(|state| state.area_upper = "0".into()),
            [PAG_AREA_MAX]
        );
        assert_eq!(
            refused(|state| state.area_lower = "501".into()),
            [PAG_AREA_MIN]
        );
    }
}
