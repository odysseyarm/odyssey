//! The settings form of one PAJ sensor (one per camera on ATS VM and ATS Lite), read from and
//! written to the unit's registers.

use std::time::Duration;

use eframe::egui;
use eros::Result;
use odyssey_protocol::Port;
use odyssey_protocol::paj7025::{
    FramePeriod, FrameTiming, Gain, LargestArea, ObjectAreas, ObjectCount, OperationMode,
    Resolution, Settings,
};
use odyssey_usb::device::VmDevice;

use super::{FIELD_WIDTH, FormErrors, form_grid, form_row, retry_checked};

/// A single-line text field of the common form field width.
fn text_field(ui: &mut egui::Ui, text: &mut String) {
    ui.add(egui::TextEdit::singleline(text).desired_width(FIELD_WIDTH));
}

pub(super) struct PajSensorSettingsForm {
    port: Port,
    pid: String,
    resolution_x: String,
    resolution_y: String,
    exposure_time: String,
    frame_period: String,
    brightness_threshold: String,
    noise_threshold: String,
    area_threshold_min: String,
    area_threshold_max: String,
    max_object_cnt: String,

    /// `None` for a register value that stands for no mode.
    operation_mode: Option<OperationMode>,
    /// `None` for a register value that is neither on nor off.
    frame_subtraction: Option<bool>,
    /// The registers as the device holds them, also for no gain at all. Loading and saving must
    /// not silently select a different one.
    gain: (u8, u8),
}

impl PajSensorSettingsForm {
    pub(super) fn new(port: Port) -> Self {
        Self {
            port,
            pid: String::new(),
            resolution_x: String::new(),
            resolution_y: String::new(),
            exposure_time: String::new(),
            frame_period: String::new(),
            brightness_threshold: String::new(),
            noise_threshold: String::new(),
            area_threshold_min: String::new(),
            area_threshold_max: String::new(),
            max_object_cnt: String::new(),
            operation_mode: None,
            frame_subtraction: None,
            gain: (0, 0),
        }
    }

    /// Draws the form. The caller decides whether it is enabled.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui) {
        let exposure_time_ms = match self.exposure_time.parse::<u16>() {
            Ok(n) => format!("{:.4}", f64::from(n) * 200.0 / 1e6),
            Err(_) => "???".to_string(),
        };
        let (frame_period_ms, fps) = match self.frame_period.parse::<u32>() {
            Ok(n) => (
                format!("{:.4}", f64::from(n) / 1e4),
                format!("{:.2}", 1e7 / f64::from(n)),
            ),
            Err(_) => ("???".to_string(), "???".to_string()),
        };
        let id_salt = match self.port {
            Port::Nf => "nf_sensor_settings",
            Port::Wf => "wf_sensor_settings",
        };

        form_grid(id_salt).show(ui, |ui| {
            form_row(ui, "Product ID", |ui| {
                ui.label(egui::RichText::new(&self.pid).monospace());
            });
            form_row(ui, "DSP brightness threshold", |ui| {
                text_field(ui, &mut self.brightness_threshold);
            });
            form_row(ui, "DSP noise threshold", |ui| {
                text_field(ui, &mut self.noise_threshold);
            });
            form_row(ui, "DSP area threshold min", |ui| {
                text_field(ui, &mut self.area_threshold_min);
            });
            form_row(ui, "DSP area threshold max", |ui| {
                text_field(ui, &mut self.area_threshold_max);
            });
            form_row(ui, "DSP maximum object count", |ui| {
                text_field(ui, &mut self.max_object_cnt);
            });
            form_row(ui, "DSP operation mode", |ui| {
                egui::ComboBox::from_id_salt("operation_mode")
                    .width(FIELD_WIDTH)
                    .selected_text(match self.operation_mode {
                        Some(OperationMode::Normal) => "Normal",
                        Some(OperationMode::Tracking) => "Tracking",
                        None => "???",
                    })
                    .show_ui(ui, |ui| {
                        let mode = &mut self.operation_mode;
                        ui.selectable_value(mode, Some(OperationMode::Normal), "Normal");
                        ui.selectable_value(mode, Some(OperationMode::Tracking), "Tracking");
                    });
            });
            form_row(ui, "Exposure time", |ui| {
                text_field(ui, &mut self.exposure_time);
                ui.weak(format!("× 200 ns = {exposure_time_ms} ms"));
            });
            form_row(ui, "Frame period", |ui| {
                text_field(ui, &mut self.frame_period);
                ui.weak(format!("{frame_period_ms} ms ({fps} fps)"));
            });
            form_row(ui, "Frame subtraction", |ui| {
                egui::ComboBox::from_id_salt("frame_subtraction")
                    .width(FIELD_WIDTH)
                    .selected_text(match self.frame_subtraction {
                        Some(false) => "Off",
                        Some(true) => "On",
                        None => "???",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.frame_subtraction, Some(false), "Off");
                        ui.selectable_value(&mut self.frame_subtraction, Some(true), "On");
                    });
            });
            form_row(ui, "Gain", |ui| {
                egui::ComboBox::from_id_salt("gain")
                    .width(FIELD_WIDTH)
                    .selected_text(selected_gain(self.gain))
                    .show_ui(ui, |ui| {
                        for gain in Gain::all() {
                            ui.selectable_value(&mut self.gain, gain.registers(), gain_label(gain));
                        }
                    });
            });
            form_row(ui, "Scale resolution X", |ui| {
                text_field(ui, &mut self.resolution_x);
            });
            form_row(ui, "Scale resolution Y", |ui| {
                text_field(ui, &mut self.resolution_y);
            });
        });
    }

    pub(super) async fn load_from_device(device: &VmDevice, port: Port) -> Result<Self> {
        let timeout = Duration::from_millis(2000);
        let pid = retry_checked(|| device.product_id(port), timeout, 3).await?;
        let res_x = retry_checked(|| device.resolution_x(port), timeout, 3).await?;
        let res_y = retry_checked(|| device.resolution_y(port), timeout, 3).await?;
        let expo = retry_checked(|| device.exposure_time(port), timeout, 3).await?;
        let frame_period = retry_checked(|| device.frame_period(port), timeout, 3).await?;
        let brightness_threshold =
            retry_checked(|| device.brightness_threshold(port), timeout, 3).await?;
        let noise_threshold = retry_checked(|| device.noise_threshold(port), timeout, 3).await?;
        let area_threshold_min =
            retry_checked(|| device.area_threshold_min(port), timeout, 3).await?;
        let area_threshold_max =
            retry_checked(|| device.area_threshold_max(port), timeout, 3).await?;
        let max_object_cnt = retry_checked(|| device.max_object_cnt(port), timeout, 3).await?;
        let operation_mode = retry_checked(|| device.operation_mode(port), timeout, 3).await?;
        let frame_subtraction =
            retry_checked(|| device.frame_subtraction(port), timeout, 3).await?;
        let gain_1 = retry_checked(|| device.gain_1(port), timeout, 3).await?;
        let gain_2 = retry_checked(|| device.gain_2(port), timeout, 3).await?;

        Ok(Self {
            port,
            pid: format!("0x{pid:04x}"),
            resolution_x: res_x.to_string(),
            resolution_y: res_y.to_string(),
            exposure_time: expo.to_string(),
            frame_period: frame_period.to_string(),
            brightness_threshold: brightness_threshold.to_string(),
            noise_threshold: noise_threshold.to_string(),
            area_threshold_min: area_threshold_min.to_string(),
            area_threshold_max: area_threshold_max.to_string(),
            max_object_cnt: max_object_cnt.to_string(),
            operation_mode: OperationMode::from_register(operation_mode),
            frame_subtraction: match frame_subtraction {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            },
            gain: (gain_1, gain_2),
        })
    }

    /// `None` when a field is wrong. `errors` then says which.
    pub(super) fn parse(&self, errors: &mut FormErrors) -> Option<Settings> {
        let brightness_threshold =
            errors.number("brightness threshold", &self.brightness_threshold);
        let noise_threshold = errors.number("noise threshold", &self.noise_threshold);
        let smallest = errors.number("area threshold min", &self.area_threshold_min);
        let largest = errors
            .number("area threshold max", &self.area_threshold_max)
            .and_then(|area| {
                errors.in_range(
                    "area threshold max",
                    &LargestArea::RANGE,
                    LargestArea::new(area),
                )
            });
        let areas = smallest.zip(largest).and_then(|(smallest, largest)| {
            errors.check(
                "area threshold min",
                ObjectAreas::new(smallest, largest),
                "must not exceed area threshold max",
            )
        });
        let object_count = errors
            .number("max object count", &self.max_object_cnt)
            .and_then(|count| {
                errors.in_range(
                    "max object count",
                    &ObjectCount::RANGE,
                    ObjectCount::new(count),
                )
            });
        let exposure = errors.number("exposure time", &self.exposure_time);
        let frame_period = errors
            .number("frame period", &self.frame_period)
            .and_then(|period| {
                errors.check(
                    "frame period",
                    FramePeriod::new(period),
                    "must be between 4.978 ms and 104.8575 ms",
                )
            });
        let timing = frame_period.zip(exposure).and_then(|(period, exposure)| {
            errors.check(
                "exposure time",
                FrameTiming::new(period, exposure),
                "must be between 20 µs and frame period − 2.7 ms",
            )
        });
        let mut resolution = |name, text| {
            let value = errors.number(name, text)?;
            errors.in_range(name, &Resolution::RANGE, Resolution::new(value))
        };
        let resolution_x = resolution("scale resolution X", &self.resolution_x);
        let resolution_y = resolution("scale resolution Y", &self.resolution_y);
        let operation_mode = errors.check(
            "operation mode",
            self.operation_mode,
            "must be Normal or Tracking",
        );
        let frame_subtraction = errors.check(
            "frame subtraction",
            self.frame_subtraction,
            "must be Off or On",
        );
        let (global, ggh) = self.gain;
        let gain = errors.check(
            "gain",
            Gain::from_registers(global, ggh),
            format!("unsupported register values ({global}, {ggh}); select a supported gain"),
        );
        Some(Settings {
            brightness_threshold: brightness_threshold?,
            noise_threshold: noise_threshold?,
            areas: areas?,
            object_count: object_count?,
            operation_mode: operation_mode?,
            timing: timing?,
            frame_subtraction: frame_subtraction?,
            gain: gain?,
            resolution_x: resolution_x?,
            resolution_y: resolution_y?,
        })
    }

    pub(super) fn clear(&mut self) {
        *self = Self::new(self.port);
    }

    pub(super) fn load_defaults(&mut self) {
        self.resolution_x = "4095".into();
        self.resolution_y = "4095".into();
        self.frame_period = "49780".into();
        self.brightness_threshold = "110".into();
        self.noise_threshold = "15".into();
        self.area_threshold_max = "9605".into();
        self.max_object_cnt = "16".into();

        self.operation_mode = Some(OperationMode::Normal);
        self.frame_subtraction = Some(false);

        match self.port {
            Port::Nf => {
                self.area_threshold_min = "10".into();
                self.exposure_time = "8192".into();
                self.gain = (16, 0);
            }
            Port::Wf => {
                self.area_threshold_min = "5".into();
                self.exposure_time = "11365".into();
                self.gain = (8, 3);
            }
        }
    }
}

fn gain_label(gain: Gain) -> String {
    format!("{:.4}", gain.factor())
}

/// The label of the gain that a pair of registers holds, if it is one of the list.
fn selected_gain((global, ggh): (u8, u8)) -> String {
    Gain::all()
        .find(|gain| gain.registers() == (global, ggh))
        .map_or_else(|| format!("Custom ({global}, {ggh})"), gain_label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> PajSensorSettingsForm {
        let mut form = PajSensorSettingsForm::new(Port::Nf);
        form.load_defaults();
        form
    }

    fn errors(form: &PajSensorSettingsForm) -> Vec<String> {
        let mut errors = FormErrors::default();
        assert!(form.parse(&mut errors).is_none());
        errors.0
    }

    fn settings(form: &PajSensorSettingsForm) -> Settings {
        let mut errors = FormErrors::default();
        let settings = form.parse(&mut errors);
        assert_eq!(errors.0, [""; 0]);
        settings.unwrap()
    }

    #[test]
    fn the_defaults_of_both_cameras_are_taken() {
        for port in [Port::Nf, Port::Wf] {
            let mut form = PajSensorSettingsForm::new(port);
            form.load_defaults();
            settings(&form);
        }
    }

    #[test]
    fn frame_period_must_fit_the_register() {
        let mut form = form();
        form.frame_period = "1048575".into();
        assert_eq!(settings(&form).timing.period(), FramePeriod::MAX);
        form.frame_period = "1048576".into();
        assert_eq!(
            errors(&form),
            ["frame period: must be between 4.978 ms and 104.8575 ms"]
        );
    }

    #[test]
    fn exposure_must_leave_the_sensor_readout_interval() {
        let mut form = form();
        form.frame_period = "49780".into();
        form.exposure_time = "11390".into();
        assert_eq!(settings(&form).timing.exposure(), 11_390);
        form.exposure_time = "11391".into();
        assert_eq!(
            errors(&form),
            ["exposure time: must be between 20 µs and frame period − 2.7 ms"]
        );
    }

    #[test]
    fn reversed_area_thresholds_are_refused() {
        let mut form = form();
        form.area_threshold_min = "101".into();
        form.area_threshold_max = "100".into();
        assert_eq!(
            errors(&form),
            ["area threshold min: must not exceed area threshold max"]
        );
    }

    #[test]
    fn every_wrong_field_is_named_at_once() {
        let mut form = form();
        form.brightness_threshold = "300".into();
        form.resolution_x = "0".into();
        form.operation_mode = None;
        form.frame_subtraction = None;
        assert_eq!(
            errors(&form),
            [
                "brightness threshold: number too large to fit in target type",
                "scale resolution X: must be between 1 and 4095",
                "operation mode: must be Normal or Tracking",
                "frame subtraction: must be Off or On",
            ]
        );
    }

    #[test]
    fn unsupported_gain_registers_require_an_explicit_user_choice() {
        let mut form = form();
        form.gain = (255, 1);
        assert_eq!(selected_gain(form.gain), "Custom (255, 1)");
        assert_eq!(
            errors(&form),
            ["gain: unsupported register values (255, 1); select a supported gain"]
        );
        // The other pair for 2x, which the list doesn't have. It is written as it was read.
        form.gain = (16, 0);
        assert_eq!(selected_gain(form.gain), "Custom (16, 0)");
        assert_eq!(settings(&form).gain.registers(), (16, 0));
    }
}
