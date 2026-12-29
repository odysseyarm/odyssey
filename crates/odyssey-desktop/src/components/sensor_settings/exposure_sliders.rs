//! The sliders for the exposure and gain of a tracker, or of every tracker on a screen.

use gpui::component::slider::{Slider, SliderState, ValueMapping};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    Styled as _, Subscription, Window, div, px,
};
use odyssey_protocol::pag7665::{Exposure, Gain};

use super::tracker_exposure::ExposureGain;
use crate::components::ui;
use crate::theme::Palette;

const SLIDER_WIDTH: f32 = 220.0;
const VALUE_WIDTH: f32 = 60.0;

/// The exposure that a place of the slider stands for, in whole steps of the camera.
fn exposure_at(micros: f32) -> Exposure {
    let (min, max) = Exposure::MICROS.into_inner();
    let step = f32::from(Exposure::STEP_MICROS);
    let micros = micros.clamp(f32::from(min), f32::from(max));
    Exposure::from_steps((micros / step).round() as u8)
}

fn gain_at(value: f32) -> Gain {
    let (min, max) = Gain::RANGE.into_inner();
    let value = value.round().clamp(f32::from(min), f32::from(max)) as u8;
    Gain::new(value).expect("the value is in the range")
}

fn milliseconds(exposure: Exposure) -> String {
    format!("{:.1} ms", f64::from(exposure.micros()) / 1000.0)
}

/// Two sliders, which can only stand on values that the camera takes.
pub(crate) struct ExposureSliders {
    exposure: Entity<SliderState>,
    gain: Entity<SliderState>,
    /// What is saved. `None` lets the next [`show`](Self::show) replace what somebody chose.
    saved: Option<ExposureGain>,
    _moved: [Subscription; 2],
}

impl ExposureSliders {
    /// Starts from what a tracker ships with. `cx` draws the sliders.
    pub(crate) fn new<V: 'static>(cx: &mut Context<V>) -> Self {
        let (min, max) = Exposure::MICROS.into_inner();
        let start = ExposureGain::shipped();
        let exposure = cx.new(|_| {
            SliderState::new()
                .min(f32::from(min))
                .max(f32::from(max))
                .step(f32::from(Exposure::STEP_MICROS))
                // Short exposures are the ones people use, and there a step matters most.
                .mapping(ValueMapping::Logarithmic)
                .default_value(f32::from(start.exposure.micros()))
        });
        let (min, max) = Gain::RANGE.into_inner();
        let gain = cx.new(|_| {
            SliderState::new()
                .min(f32::from(min))
                .max(f32::from(max))
                .step(1.0)
                .default_value(f32::from(start.gain.get()))
        });
        let moved = [&exposure, &gain].map(|slider| cx.observe(slider, |_, _, cx| cx.notify()));
        Self {
            exposure,
            gain,
            saved: None,
            _moved: moved,
        }
    }

    /// Moves the sliders to what is saved.
    pub(crate) fn show(&mut self, saved: ExposureGain, window: &mut Window, cx: &mut App) {
        self.suggest(saved, window, cx);
        self.saved = Some(saved);
    }

    /// Moves the sliders to values that nobody saved yet.
    pub(crate) fn suggest(&self, values: ExposureGain, window: &mut Window, cx: &mut App) {
        self.exposure.update(cx, |slider, cx| {
            slider.set_value(f32::from(values.exposure.micros()), window, cx);
        });
        self.gain.update(cx, |slider, cx| {
            slider.set_value(f32::from(values.gain.get()), window, cx);
        });
    }

    pub(crate) const fn forget(&mut self) {
        self.saved = None;
    }

    pub(crate) fn values(&self, cx: &App) -> ExposureGain {
        ExposureGain {
            exposure: exposure_at(self.exposure.read(cx).value().end()),
            gain: gain_at(self.gain.read(cx).value().end()),
        }
    }

    /// Whether somebody moved a slider and didn't save it.
    pub(crate) fn edited(&self, cx: &App) -> bool {
        self.saved.is_some_and(|saved| saved != self.values(cx))
    }

    /// A row for each slider. `read_only` shows what the camera chose itself.
    pub(crate) fn rows(&self, read_only: bool, p: &Palette, cx: &App) -> [AnyElement; 2] {
        let ExposureGain { exposure, gain } = self.values(cx);
        [
            ("Time", &self.exposure, milliseconds(exposure)),
            ("Gain", &self.gain, gain.get().to_string()),
        ]
        .map(|(label, slider, value)| {
            let control = div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div().w(px(SLIDER_WIDTH)).child(
                        Slider::new(slider)
                            .disabled(read_only)
                            .accessibility_label(label),
                    ),
                )
                .child(
                    div()
                        .w(px(VALUE_WIDTH))
                        .text_sm()
                        .text_right()
                        .text_color(p.fg)
                        .child(value),
                );
            ui::row(p, label, None, control).into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_of_a_slider_is_a_value_that_the_camera_takes() {
        for (place, micros) in [
            (0.0, 100),
            (100.0, 100),
            (549.0, 500),
            (551.0, 600),
            (12_700.0, 12_700),
            (99_999.0, 12_700),
        ] {
            assert_eq!(exposure_at(place).micros(), micros, "at {place}");
        }
        for (place, gain) in [(0.0, 1), (3.4, 3), (3.6, 4), (8.0, 8), (20.0, 8)] {
            assert_eq!(gain_at(place).get(), gain, "at {place}");
        }
    }

    #[test]
    fn an_exposure_reads_in_milliseconds() {
        assert_eq!(milliseconds(exposure_at(500.0)), "0.5 ms");
        assert_eq!(milliseconds(exposure_at(12_700.0)), "12.7 ms");
    }
}
