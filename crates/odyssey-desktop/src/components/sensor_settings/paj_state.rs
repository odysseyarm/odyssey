//! The PAJ sensor's tunable registers: reading them, parsing the form's text, and writing them
//! back.

use odyssey_hub_client::client::DeviceClient;
use odyssey_protocol::paj7025::{
    FramePeriod, FrameTiming, Gain, LargestArea, ObjectAreas, ObjectCount, OperationMode,
    Resolution, Settings,
};

use super::field_issue::{FieldChecker, FieldIssue};
use super::gain_table::gain_index_from_reg;
use super::registers::{Register, RegisterRun, Registers};

// PAJ sensor register map. Exposure and gain are read back from different
// addresses than they are written to. Both are kept as the device defines them.
const BRIGHTNESS_THRESHOLD: Register = Register::new(0x0C, 0x47);
const NOISE_THRESHOLD: Register = Register::new(0x00, 0x0F);
const AREA_THRESHOLD_MIN: Register = Register::new(0x0C, 0x46);
const AREA_THRESHOLD_MAX: RegisterRun<2> = RegisterRun::new(0x00, [0x0B, 0x0C]);
const MAX_OBJECT_COUNT: Register = Register::new(0x00, 0x19);
const OPERATION_MODE: Register = Register::new(0x00, 0x12);
const EXPOSURE_TIME_READ: RegisterRun<2> = RegisterRun::new(0x01, [0x0E, 0x0F]);
const EXPOSURE_TIME_WRITE: RegisterRun<2> = RegisterRun::new(0x0C, [0x0F, 0x10]);
const FRAME_PERIOD: RegisterRun<3> = RegisterRun::new(0x0C, [0x07, 0x08, 0x09]);
const FRAME_SUBTRACTION: Register = Register::new(0x00, 0x28);
const GAIN_GLOBAL_READ: Register = Register::new(0x01, 0x05);
const GAIN_GGH_READ: Register = Register::new(0x01, 0x06);
const GAIN_GLOBAL_WRITE: Register = Register::new(0x0C, 0x0B);
const GAIN_GGH_WRITE: Register = Register::new(0x0C, 0x0C);
const RESOLUTION_X: RegisterRun<2> = RegisterRun::new(0x0C, [0x60, 0x61]);
const RESOLUTION_Y: RegisterRun<2> = RegisterRun::new(0x0C, [0x62, 0x63]);
/// Latch registers. Writing 1 to both applies the staged values.
const SYNC_BANK_1: Register = Register::new(0x01, 0x01);
const SYNC_BANK_0: Register = Register::new(0x00, 0x01);

#[derive(Clone, PartialEq)]
pub(super) struct PajState {
    pub(super) brightness_threshold: String,
    pub(super) noise_threshold: String,
    pub(super) area_threshold_min: String,
    pub(super) area_threshold_max: String,
    pub(super) max_object_cnt: String,
    pub(super) operation_mode: String,
    pub(super) exposure_time: String,
    pub(super) frame_period: String,
    pub(super) frame_subtraction: String,
    pub(super) gain_index: String,
    pub(super) resolution_x: String,
    pub(super) resolution_y: String,
}

impl Default for PajState {
    fn default() -> Self {
        Self {
            brightness_threshold: String::new(),
            noise_threshold: String::new(),
            area_threshold_min: String::new(),
            area_threshold_max: String::new(),
            max_object_cnt: String::new(),
            operation_mode: "0".into(),
            exposure_time: String::new(),
            frame_period: String::new(),
            frame_subtraction: "0".into(),
            gain_index: "0".into(),
            resolution_x: String::new(),
            resolution_y: String::new(),
        }
    }
}

pub(super) async fn paj_load_from_device(
    client: &DeviceClient,
    port: u8,
) -> eros::Result<PajState> {
    let registers = Registers::new(client, port);
    let brightness_threshold = registers.read(BRIGHTNESS_THRESHOLD).await?;
    let noise_threshold = registers.read(NOISE_THRESHOLD).await?;
    let area_threshold_min = registers.read(AREA_THRESHOLD_MIN).await?;
    let area_threshold_max = registers.read_u16(AREA_THRESHOLD_MAX).await?;
    let max_object_cnt = registers.read(MAX_OBJECT_COUNT).await?;
    let operation_mode = registers.read(OPERATION_MODE).await?;
    let exposure_time = registers.read_u16(EXPOSURE_TIME_READ).await?;
    let frame_period = registers.read_u24(FRAME_PERIOD).await?;
    let frame_subtraction = registers.read(FRAME_SUBTRACTION).await?;
    let gain_global = registers.read(GAIN_GLOBAL_READ).await?;
    let gain_ggh = registers.read(GAIN_GGH_READ).await?;
    let gain_index = gain_index_from_reg(gain_global, gain_ggh).ok_or_else(|| {
        eros::error!("Unsupported PAJ gain registers: global={gain_global}, ggh={gain_ggh}")
    })?;
    let resolution_x = registers.read_u16(RESOLUTION_X).await?;
    let resolution_y = registers.read_u16(RESOLUTION_Y).await?;

    Ok(PajState {
        brightness_threshold: brightness_threshold.to_string(),
        noise_threshold: noise_threshold.to_string(),
        area_threshold_min: area_threshold_min.to_string(),
        area_threshold_max: area_threshold_max.to_string(),
        max_object_cnt: max_object_cnt.to_string(),
        operation_mode: operation_mode.to_string(),
        exposure_time: exposure_time.to_string(),
        frame_period: frame_period.to_string(),
        frame_subtraction: frame_subtraction.to_string(),
        gain_index: gain_index.to_string(),
        resolution_x: resolution_x.to_string(),
        resolution_y: resolution_y.to_string(),
    })
}

pub(super) fn paj_parse(state: &PajState) -> Result<Settings, Vec<FieldIssue>> {
    let mut check = FieldChecker::default();
    let brightness_threshold = check.byte(PAJ_BRIGHTNESS, &state.brightness_threshold);
    let noise_threshold = check.byte(PAJ_NOISE, &state.noise_threshold);
    let largest = check.parse(
        PAJ_AREA_MAX,
        &state.area_threshold_max,
        &LargestArea::RANGE,
        LargestArea::new,
    );
    // While the largest area or the frame period is wrong, what depends on it is only refused if
    // no other one would make it right.
    let limit = largest.unwrap_or(LargestArea::MAX);
    let areas = check.parse(
        PAJ_AREA_MIN,
        &state.area_threshold_min,
        &(0..=u8::try_from(limit.get()).unwrap_or(u8::MAX)),
        |smallest| ObjectAreas::new(smallest, limit),
    );
    let object_count = check.parse(
        PAJ_MAX_OBJECTS,
        &state.max_object_cnt,
        &ObjectCount::RANGE,
        ObjectCount::new,
    );
    let frame_period = check.parse(
        PAJ_FRAME_PERIOD,
        &state.frame_period,
        &FramePeriod::RANGE,
        FramePeriod::new,
    );
    let period = frame_period.unwrap_or(FramePeriod::MAX);
    let timing = check.parse(
        PAJ_EXPOSURE,
        &state.exposure_time,
        &FrameTiming::exposures(period),
        |exposure| FrameTiming::new(period, exposure),
    );
    let mut resolution = |field, raw| check.parse(field, raw, &Resolution::RANGE, Resolution::new);
    let resolution_x = resolution(PAJ_RESOLUTION_X, &state.resolution_x);
    let resolution_y = resolution(PAJ_RESOLUTION_Y, &state.resolution_y);
    let operation_mode = check.parse(
        PAJ_OPERATION_MODE,
        &state.operation_mode,
        &(0..=1),
        OperationMode::from_register,
    );
    let frame_subtraction = check.parse(
        PAJ_FRAME_SUBTRACTION,
        &state.frame_subtraction,
        &(0..=1),
        |choice| match choice {
            0_u8 => Some(false),
            1 => Some(true),
            _ => None,
        },
    );
    let gain = check.parse(
        PAJ_GAIN,
        &state.gain_index,
        &(0..=Gain::all().count() - 1),
        |index| Gain::all().nth(index),
    );

    let (
        Some(brightness_threshold),
        Some(noise_threshold),
        Some(_),
        Some(areas),
        Some(object_count),
        Some(_),
        Some(timing),
        Some(resolution_x),
        Some(resolution_y),
        Some(operation_mode),
        Some(frame_subtraction),
        Some(gain),
    ) = (
        brightness_threshold,
        noise_threshold,
        largest,
        areas,
        object_count,
        frame_period,
        timing,
        resolution_x,
        resolution_y,
        operation_mode,
        frame_subtraction,
        gain,
    )
    else {
        return Err(check.into_issues());
    };

    Ok(Settings {
        brightness_threshold,
        noise_threshold,
        areas,
        object_count,
        operation_mode,
        timing,
        frame_subtraction,
        gain,
        resolution_x,
        resolution_y,
    })
}

pub(super) async fn paj_apply_to_device(
    client: &DeviceClient,
    port: u8,
    settings: &Settings,
) -> eros::Result<()> {
    let registers = Registers::new(client, port);
    let (gain_global, gain_ggh) = settings.gain.registers();

    registers
        .write(BRIGHTNESS_THRESHOLD, settings.brightness_threshold)
        .await?;
    registers
        .write(NOISE_THRESHOLD, settings.noise_threshold)
        .await?;
    registers
        .write(AREA_THRESHOLD_MIN, settings.areas.smallest())
        .await?;
    registers
        .write_u16(AREA_THRESHOLD_MAX, settings.areas.largest().get())
        .await?;
    registers
        .write(MAX_OBJECT_COUNT, settings.object_count.get())
        .await?;
    registers
        .write(OPERATION_MODE, settings.operation_mode.register())
        .await?;
    registers
        .write_u16(EXPOSURE_TIME_WRITE, settings.timing.exposure())
        .await?;
    registers
        .write_u24(FRAME_PERIOD, settings.timing.period().get())
        .await?;
    registers
        .write(FRAME_SUBTRACTION, settings.frame_subtraction.into())
        .await?;
    registers.write(GAIN_GLOBAL_WRITE, gain_global).await?;
    registers.write(GAIN_GGH_WRITE, gain_ggh).await?;
    registers
        .write_u16(RESOLUTION_X, settings.resolution_x.get())
        .await?;
    registers
        .write_u16(RESOLUTION_Y, settings.resolution_y.get())
        .await?;
    registers.write(SYNC_BANK_1, 1).await?;
    registers.write(SYNC_BANK_0, 1).await?;
    Ok(())
}

/// One exposure tick is 200 ns.
const EXPOSURE_TICK_NS: f64 = 200.0;
const NS_PER_MS: f64 = 1e6;
/// The frame period counts 100 ns ticks.
const FRAME_PERIOD_TICKS_PER_MS: f64 = 1e4;
const FRAME_PERIOD_TICKS_PER_SECOND: f64 = 1e7;

/// The raw exposure ticks as milliseconds, for display next to the field.
pub(super) fn exposure_hint(raw: &str) -> String {
    let ticks: f64 = raw.parse().unwrap_or(0.0);
    format!("{:.2} milliseconds", ticks * EXPOSURE_TICK_NS / NS_PER_MS)
}

/// The raw frame period as milliseconds and frames per second.
pub(super) fn frame_period_hint(raw: &str) -> String {
    let ticks: f64 = raw.parse().unwrap_or(0.0);
    if ticks > 0.0 {
        format!(
            "{:.2} milliseconds ({:.1} frames per second)",
            ticks / FRAME_PERIOD_TICKS_PER_MS,
            FRAME_PERIOD_TICKS_PER_SECOND / ticks
        )
    } else {
        "---".into()
    }
}

pub(super) fn paj_load_defaults(port: u8) -> PajState {
    let is_nf = port == 0;
    PajState {
        brightness_threshold: "110".into(),
        noise_threshold: "15".into(),
        area_threshold_min: if is_nf { "10".into() } else { "5".into() },
        area_threshold_max: "9605".into(),
        max_object_cnt: "16".into(),
        operation_mode: "0".into(),
        exposure_time: if is_nf { "8192".into() } else { "11365".into() },
        frame_period: "49780".into(),
        frame_subtraction: "0".into(),
        gain_index: if is_nf { "16".into() } else { "40".into() },
        resolution_x: "4095".into(),
        resolution_y: "4095".into(),
    }
}

// Field names are shared between the parser and the panel so an issue can be
// routed back to the input that produced it.
pub(super) const PAJ_BRIGHTNESS: &str = "Brightness threshold";
pub(super) const PAJ_NOISE: &str = "Noise threshold";
pub(super) const PAJ_AREA_MIN: &str = "Area threshold min";
pub(super) const PAJ_AREA_MAX: &str = "Area threshold max";
pub(super) const PAJ_MAX_OBJECTS: &str = "Max object count";
pub(super) const PAJ_EXPOSURE: &str = "Exposure time";
pub(super) const PAJ_FRAME_PERIOD: &str = "Frame period";
pub(super) const PAJ_RESOLUTION_X: &str = "Resolution X";
pub(super) const PAJ_RESOLUTION_Y: &str = "Resolution Y";
pub(super) const PAJ_OPERATION_MODE: &str = "Operation mode";
pub(super) const PAJ_FRAME_SUBTRACTION: &str = "Frame subtraction";
pub(super) const PAJ_GAIN: &str = "Gain";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sensor_settings::field_issue::test_support::{issues, ok};

    #[test]
    fn out_of_range_fields_are_refused() {
        let mut bad = paj_load_defaults(0);
        bad.brightness_threshold = "300".into();
        bad.resolution_y = "9000".into();
        let fields: Vec<_> = issues(paj_parse(&bad)).iter().map(|i| i.field).collect();
        assert_eq!(fields, vec![PAJ_BRIGHTNESS, PAJ_RESOLUTION_Y]);
    }

    #[test]
    fn settings_that_stop_the_sensor_are_refused() {
        for port in [0, 1] {
            ok(paj_parse(&paj_load_defaults(port)));
        }
        let refused = |change: fn(&mut PajState)| {
            let mut state = paj_load_defaults(0);
            change(&mut state);
            issues(paj_parse(&state))
                .iter()
                .map(|issue| issue.field)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            refused(|state| state.max_object_cnt = "0".into()),
            [PAJ_MAX_OBJECTS]
        );
        assert_eq!(
            refused(|state| state.area_threshold_max = "0".into()),
            [PAJ_AREA_MAX]
        );
        // The smallest area is 10.
        assert_eq!(
            refused(|state| state.area_threshold_max = "9".into()),
            [PAJ_AREA_MIN]
        );
        assert_eq!(
            refused(|state| state.resolution_x = "0".into()),
            [PAJ_RESOLUTION_X]
        );
        assert_eq!(
            refused(|state| state.frame_period = "0".into()),
            [PAJ_FRAME_PERIOD]
        );
        assert_eq!(
            refused(|state| state.exposure_time = "11391".into()),
            [PAJ_EXPOSURE]
        );
    }

    #[test]
    fn dropdown_values_are_refused_instead_of_defaulted_or_clamped() {
        let mut state = paj_load_defaults(0);
        state.operation_mode = "2".into();
        state.frame_subtraction = "invalid".into();
        state.gain_index = Gain::all().count().to_string();
        let found = issues(paj_parse(&state));
        let fields: Vec<_> = found.iter().map(|issue| issue.field).collect();
        assert_eq!(
            fields,
            [PAJ_OPERATION_MODE, PAJ_FRAME_SUBTRACTION, PAJ_GAIN]
        );

        state.operation_mode = "1".into();
        state.frame_subtraction = "1".into();
        state.gain_index = (Gain::all().count() - 1).to_string();
        let settings = ok(paj_parse(&state));
        assert_eq!(settings.operation_mode, OperationMode::Tracking);
        assert!(settings.frame_subtraction);
        assert_eq!(Some(settings.gain), Gain::all().last());
    }

    #[test]
    fn hints_convert_ticks_to_engineering_units() {
        assert_eq!(exposure_hint("8192"), "1.64 milliseconds");
        assert_eq!(
            frame_period_hint("49780"),
            "4.98 milliseconds (200.9 frames per second)"
        );
        assert_eq!(frame_period_hint("0"), "---");
        assert_eq!(frame_period_hint("oops"), "---");
    }
}
