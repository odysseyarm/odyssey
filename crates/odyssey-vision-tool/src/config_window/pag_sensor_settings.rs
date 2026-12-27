//! The settings form of a PAG7665QN sensor: frame rate, exposure, gain,
//! thresholds and, on the PAG7665QN, circle detection.

use std::time::Duration;

use eframe::egui;
use eros::Result;
use odyssey_protocol::Port;
use odyssey_protocol::defaults::pag7665;
use odyssey_protocol::pag7665::{
    CONFIGURED_BANK, CircleRatio, EXPOSURE_REGISTER, Exposure, FrameRate, GAIN_REGISTER, Gain,
    LargestArea, ObjectAreas,
};
use odyssey_protocol::v1::{Request, Response};
use odyssey_usb::device::VmDevice;

use super::{FIELD_WIDTH, FormErrors, experimental_form_row, form_grid, form_row, retry_checked};

/// The circle parameters are Q3.5 fixed point numbers.
const CIRCLE_FIXED_POINT_SCALE: f32 = 32.0;

#[derive(Default)]
pub(super) struct PagSensorSettingsForm {
    cid: String,
    auto_exposure: Option<bool>,
    fps: u8,
    exposure_us: u16,
    gain: u8,
    area_threshold_min: u16,
    area_threshold_max: u16,
    light_threshold: u8,
    // Circle detection parameters (PAG7665QN)
    circle_error: Option<String>,
    circle_r_min: u8,
    circle_r_max: u8,
    circle_k_min: u8,
    circle_k_max: u8,
}

/// The form's settings, which the sensor can track with.
pub(super) struct PagSettings {
    /// `None` if the tracker has no auto exposure.
    auto_exposure: Option<bool>,
    frame_rate: FrameRate,
    exposure: Exposure,
    gain: Gain,
    light_threshold: u8,
    areas: ObjectAreas,
    /// `None` if they could not be read, so they are not written either.
    circles: Option<Circles>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Circles {
    r: CircleRatio,
    k: CircleRatio,
}

/// The effect of a click inside the form that the owner has to carry out.
pub(super) enum PagAction {
    None,
    /// Opens integrated USB image inspection and camera calibration.
    CaptureImage,
}

impl PagSensorSettingsForm {
    /// Draws the form. The caller decides whether it is enabled.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui) -> PagAction {
        let mut action = PagAction::None;
        form_grid("pag_sensor_settings").show(ui, |ui| {
            form_row(ui, "Chip ID", |ui| {
                ui.label(egui::RichText::new(&self.cid).monospace());
            });
            form_row(ui, "FPS", |ui| {
                ui.add(egui::DragValue::new(&mut self.fps).range(FrameRate::RANGE));
            });
            if let Some(enabled) = &mut self.auto_exposure {
                experimental_form_row(
                    ui,
                    "Auto exposure",
                    "Exposure changes can cause tracking stutters.",
                    |ui| {
                        ui.checkbox(enabled, "Enable auto exposure");
                    },
                );
            }
            form_row(ui, "Exposure time", |ui| {
                ui.add(
                    egui::DragValue::new(&mut self.exposure_us)
                        .range(Exposure::MICROS)
                        .speed(Exposure::STEP_MICROS)
                        .suffix(" µs"),
                );
            });
            form_row(ui, "Gain", |ui| {
                ui.add(egui::DragValue::new(&mut self.gain).range(Gain::RANGE));
            });
            form_row(ui, "Light threshold", |ui| {
                ui.add(egui::DragValue::new(&mut self.light_threshold));
            });
            form_row(ui, "Area threshold min", |ui| {
                ui.add(egui::DragValue::new(&mut self.area_threshold_min));
            });
            form_row(ui, "Area threshold max", |ui| {
                ui.add(
                    egui::DragValue::new(&mut self.area_threshold_max).range(LargestArea::RANGE),
                );
            });
            if self.circle_error.is_none() {
                circle_row(ui, "Circle R min", &mut self.circle_r_min);
                circle_row(ui, "Circle R max", &mut self.circle_r_max);
                circle_row(ui, "Circle K min", &mut self.circle_k_min);
                circle_row(ui, "Circle K max", &mut self.circle_k_max);
            }
            if let Some(error) = &self.circle_error {
                form_row(ui, "Circle settings unavailable", |ui| {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    ui.weak(
                        "These settings will not be written. Reload to try reading them again.",
                    );
                });
            }
            form_row(ui, "Image mode", |ui| {
                if ui
                    .add_sized([FIELD_WIDTH, 0.0], egui::Button::new("Capture"))
                    .clicked()
                {
                    action = PagAction::CaptureImage;
                }
            });
        });
        action
    }

    pub(super) async fn load_from_device(device: &VmDevice) -> Result<Self> {
        let timeout = Duration::from_millis(2000);

        let auto_exposure = if device.supported_endpoints().await?.is_some_and(|keys| {
            keys.contains(&Request::GetAutoExposure.key())
                && keys.contains(&Request::SetAutoExposure(false).key())
        }) {
            let Response::AutoExposure(enabled) = device.request(Request::GetAutoExposure).await?
            else {
                return Err(eros::error!(
                    "Device returned an unexpected auto exposure response"
                ));
            };
            Some(enabled)
        } else {
            None
        };

        let cid = retry_checked(|| device.pag_chip_id(Port::Nf), timeout, 3).await?;
        let fps = retry_checked(|| device.pag_fps(Port::Nf), timeout, 3).await?;

        let (expo, gain) = if auto_exposure.is_some() {
            let configured = |address| device.read_register(Port::Wf, CONFIGURED_BANK, address);
            (
                retry_checked(|| configured(EXPOSURE_REGISTER), timeout, 3).await?,
                retry_checked(|| configured(GAIN_REGISTER), timeout, 3).await?,
            )
        } else {
            (
                retry_checked(|| device.pag7665_exposure(Port::Nf), timeout, 3).await?,
                retry_checked(|| device.pag7665_gain(Port::Nf), timeout, 3).await?,
            )
        };
        let area_threshold_min =
            retry_checked(|| device.pag7665_area_lower(Port::Nf), timeout, 3).await?;
        let area_threshold_max =
            retry_checked(|| device.pag7665_area_upper(Port::Nf), timeout, 3).await?;
        let light_threshold =
            retry_checked(|| device.pag7665_light_threshold(Port::Nf), timeout, 3).await?;

        let circles: Result<_> = async {
            Ok((
                retry_checked(|| device.pag_circle_r_min(Port::Nf), timeout, 3).await?,
                retry_checked(|| device.pag_circle_r_max(Port::Nf), timeout, 3).await?,
                retry_checked(|| device.pag_circle_k_min(Port::Nf), timeout, 3).await?,
                retry_checked(|| device.pag_circle_k_max(Port::Nf), timeout, 3).await?,
            ))
        }
        .await;
        let (circles, circle_error) = match circles {
            Ok(values) => (values, None),
            Err(error) => {
                tracing::warn!("Could not read optional circle settings: {error:#?}");
                ((0, 0, 0, 0), Some(format!("{error:#?}")))
            }
        };

        Ok(Self {
            cid: format!("0x{cid:04x}"),
            auto_exposure,
            fps,
            exposure_us: Exposure::from_register(expo).micros(),
            gain,
            area_threshold_min,
            area_threshold_max,
            light_threshold,
            circle_error,
            circle_r_min: circles.0,
            circle_r_max: circles.1,
            circle_k_min: circles.2,
            circle_k_max: circles.3,
        })
    }

    /// `None` when a field is wrong. `errors` then says which.
    pub(super) fn parse(&self, errors: &mut FormErrors) -> Option<PagSettings> {
        let frame_rate = errors.in_range("fps", &FrameRate::RANGE, FrameRate::new(self.fps));
        let gain = errors.in_range("gain", &Gain::RANGE, Gain::new(self.gain));
        let largest = errors.in_range(
            "area threshold max",
            &LargestArea::RANGE,
            LargestArea::new(self.area_threshold_max),
        );
        let areas = largest.and_then(|largest| {
            errors.check(
                "area threshold min",
                ObjectAreas::new(self.area_threshold_min, largest),
                "must not exceed area threshold max",
            )
        });
        let circles = if self.circle_error.is_some() {
            Some(None)
        } else {
            let mut ratio = |name, min, max| {
                errors.check(name, CircleRatio::new(min, max), "must not exceed max")
            };
            let r = ratio("circle R min", self.circle_r_min, self.circle_r_max);
            let k = ratio("circle K min", self.circle_k_min, self.circle_k_max);
            r.zip(k).map(|(r, k)| Some(Circles { r, k }))
        };
        let (min, max) = Exposure::MICROS.into_inner();
        let exposure = errors.check(
            "exposure time",
            Exposure::from_exact_micros(self.exposure_us),
            format!(
                "must be a multiple of {} µs between {min} and {max} µs",
                Exposure::STEP_MICROS
            ),
        );
        Some(PagSettings {
            auto_exposure: self.auto_exposure,
            frame_rate: frame_rate?,
            exposure: exposure?,
            gain: gain?,
            light_threshold: self.light_threshold,
            areas: areas?,
            circles: circles?,
        })
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn load_defaults(&mut self) {
        self.fps = pag7665::FRAME_RATE;
        if let Some(enabled) = &mut self.auto_exposure {
            *enabled = false;
        }
        self.exposure_us = Exposure::from_register(pag7665::EXPOSURE).micros();
        self.gain = pag7665::GAIN;
        self.area_threshold_min = pag7665::AREA_MIN;
        self.area_threshold_max = pag7665::AREA_MAX;
        self.light_threshold = pag7665::LIGHT_THRESHOLD;
        self.circle_r_min = pag7665::CIRCLE_R_MIN;
        self.circle_r_max = pag7665::CIRCLE_R_MAX;
        self.circle_k_min = pag7665::CIRCLE_K_MIN;
        self.circle_k_max = pag7665::CIRCLE_K_MAX;
    }
}

impl PagSettings {
    /// Writes the settings to the sensor's registers.
    pub(super) async fn apply(&self, device: &VmDevice) -> Result<()> {
        Box::pin(device.set_pag7665_tracking(
            Port::Nf,
            self.frame_rate,
            self.exposure,
            self.gain,
            self.light_threshold,
            self.areas,
        ))
        .await?;
        if let Some(Circles { r, k }) = self.circles {
            Box::pin(device.set_pag7665_circles(Port::Nf, r, k)).await?;
        }
        if let Some(enabled) = self.auto_exposure
            && !matches!(
                device.request(Request::SetAutoExposure(enabled)).await?,
                Response::Ok
            )
        {
            return Err(eros::error!(
                "Device did not acknowledge the auto exposure setting"
            ));
        }
        Ok(())
    }
}

/// A Q3.5 value with its decimal reading next to it.
fn circle_row(ui: &mut egui::Ui, label: &str, value: &mut u8) {
    form_row(ui, label, |ui| {
        ui.add(egui::DragValue::new(value));
        ui.weak(format!(
            "= {:.3}",
            f32::from(*value) / CIRCLE_FIXED_POINT_SCALE
        ));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> PagSensorSettingsForm {
        let mut form = PagSensorSettingsForm::default();
        form.load_defaults();
        form
    }

    fn errors(form: &PagSensorSettingsForm) -> Vec<String> {
        let mut errors = FormErrors::default();
        assert!(form.parse(&mut errors).is_none());
        errors.0
    }

    #[test]
    fn every_exposure_is_written_with_the_led_bit() {
        for (time, register) in [(100, 0x81), (12_700, 0xff)] {
            let form = PagSensorSettingsForm {
                exposure_us: time,
                ..defaults()
            };
            let settings = form.parse(&mut FormErrors::default()).unwrap();
            assert_eq!(settings.exposure.register(), register);
        }
    }

    #[test]
    fn an_exposure_that_the_sensor_would_change_is_refused() {
        for exposure_us in [0, 99, 150, 12_701, 12_800] {
            let form = PagSensorSettingsForm {
                exposure_us,
                ..defaults()
            };
            assert_eq!(
                errors(&form),
                ["exposure time: must be a multiple of 100 µs between 100 and 12700 µs"],
                "{exposure_us}"
            );
        }
    }

    #[test]
    fn values_that_stop_the_sensor_are_refused() {
        let mut form = defaults();
        (form.fps, form.gain) = (0, 0);
        (form.area_threshold_min, form.area_threshold_max) = (0, 0);
        assert_eq!(
            errors(&form),
            [
                "fps: must be between 1 and 255",
                "gain: must be between 1 and 8",
                "area threshold max: must be between 1 and 65535",
            ]
        );
    }

    #[test]
    fn threshold_ranges_must_be_ordered() {
        let form = PagSensorSettingsForm {
            area_threshold_min: 11,
            area_threshold_max: 10,
            circle_r_min: 27,
            circle_r_max: 26,
            circle_k_min: 24,
            circle_k_max: 23,
            ..defaults()
        };
        assert_eq!(
            errors(&form),
            [
                "area threshold min: must not exceed area threshold max",
                "circle R min: must not exceed max",
                "circle K min: must not exceed max",
            ]
        );
    }

    #[test]
    fn loaded_defaults_are_the_firmwares() {
        let settings = defaults().parse(&mut FormErrors::default()).unwrap();
        assert_eq!(settings.exposure.register(), pag7665::EXPOSURE);
        assert_eq!(settings.gain.get(), pag7665::GAIN);
        assert_eq!(settings.areas.largest().get(), pag7665::AREA_MAX);
        assert!(settings.circles.is_some());
    }

    #[test]
    fn circle_settings_that_could_not_be_read_are_not_written() {
        let form = PagSensorSettingsForm {
            circle_error: Some("Read timed out".into()),
            // Would be refused.
            circle_r_min: 1,
            circle_r_max: 0,
            ..defaults()
        };
        let settings = form.parse(&mut FormErrors::default()).unwrap();
        assert_eq!(settings.circles, None);
    }
}
