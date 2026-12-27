use odyssey_hub_common::config::{ExposureMode, MarkerPower, ScreenExposurePreset};

use crate::TrackingExposurePreset;

impl From<MarkerPower> for crate::MarkerPower {
    fn from(power: MarkerPower) -> Self {
        match power {
            MarkerPower::Low => Self::Low,
            MarkerPower::High => Self::High,
        }
    }
}

impl From<crate::MarkerPower> for MarkerPower {
    fn from(power: crate::MarkerPower) -> Self {
        match power {
            crate::MarkerPower::Low => Self::Low,
            crate::MarkerPower::High => Self::High,
        }
    }
}

impl From<ExposureMode> for crate::ExposureMode {
    fn from(mode: ExposureMode) -> Self {
        match mode {
            ExposureMode::Group => Self::Group,
            ExposureMode::Auto => Self::Auto,
            ExposureMode::Fixed => Self::Fixed,
        }
    }
}

impl From<crate::ExposureMode> for ExposureMode {
    fn from(mode: crate::ExposureMode) -> Self {
        match mode {
            crate::ExposureMode::Group => Self::Group,
            crate::ExposureMode::Auto => Self::Auto,
            crate::ExposureMode::Fixed => Self::Fixed,
        }
    }
}

impl From<ScreenExposurePreset> for TrackingExposurePreset {
    fn from(preset: ScreenExposurePreset) -> Self {
        Self {
            exposure_us: preset.exposure_us.into(),
            gain: preset.gain.into(),
        }
    }
}

/// The error names the value that is out of range.
impl TryFrom<TrackingExposurePreset> for ScreenExposurePreset {
    type Error = &'static str;

    fn try_from(preset: TrackingExposurePreset) -> Result<Self, Self::Error> {
        Ok(Self {
            exposure_us: u16::try_from(preset.exposure_us).map_err(|_range| "exposure")?,
            gain: u8::try_from(preset.gain).map_err(|_range| "gain")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_powers_and_exposure_modes_round_trip() {
        for power in [MarkerPower::Low, MarkerPower::High] {
            assert_eq!(MarkerPower::from(crate::MarkerPower::from(power)), power);
        }
        for mode in [ExposureMode::Group, ExposureMode::Auto, ExposureMode::Fixed] {
            assert_eq!(ExposureMode::from(crate::ExposureMode::from(mode)), mode);
        }
    }

    #[test]
    fn an_exposure_out_of_range_is_refused_by_name() {
        let preset = ScreenExposurePreset {
            exposure_us: 1200,
            gain: 7,
        };
        let refused = |exposure_us, gain| {
            ScreenExposurePreset::try_from(TrackingExposurePreset { exposure_us, gain })
        };
        assert_eq!(
            ScreenExposurePreset::try_from(TrackingExposurePreset::from(preset)),
            Ok(preset)
        );
        assert_eq!(refused(1200, 256), Err("gain"));
        assert_eq!(refused(65_536, 7), Err("exposure"));
    }
}
