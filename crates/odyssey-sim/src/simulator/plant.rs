//! Approximate PAG7665QN object-mode optics with the firmware's [`ExposureController`].
//!
//! Brightness, bloom and noise are synthetic, not measured sensor calibration.
//! Exposure changes update register 0x67 and pause frames. Hub hints return through
//! [`Sensor::hint`]. Positions use report-grid units, 1/64 native px, throughout
//! projection, reports and exposure control.

use std::f64::consts::{PI, TAU};
use std::ops::RangeInclusive;

use nalgebra::Point2;
use odyssey_cv::exposure::{ExposureController, Limits, Setting, Spot};
use odyssey_protocol::MarkersReport;
use odyssey_protocol::pag7665::{
    AREA_MAX_REGISTERS, AREA_MIN_REGISTERS, CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure,
    FRAME_RATE_REGISTER, GAIN_REGISTER, LIGHT_THRESHOLD_REGISTER,
};
use odyssey_protocol::v1::TrackingExposure;

use super::SensorModel;
use super::unit::Registers;
use super::world::Marker;

pub(super) const EXPOSURE: (u8, u8) = (0, EXPOSURE_REGISTER);
pub(super) const GAIN: (u8, u8) = (0, GAIN_REGISTER);
/// The exposure and gain the user configured, which auto exposure leaves alone.
const USER_EXPOSURE: (u8, u8) = (CONFIGURED_BANK, EXPOSURE_REGISTER);
const USER_GAIN: (u8, u8) = (CONFIGURED_BANK, GAIN_REGISTER);
/// The light threshold and the area bounds, which are next to each other.
const DETECTION_REGISTERS: RangeInclusive<u8> = LIGHT_THRESHOLD_REGISTER..=AREA_MAX_REGISTERS[1];
const MAX_SPOTS: usize = 16;

/// The chip's report grid, which is the native image scaled by `UNITS_PER_PX`.
const GRID: [f64; 2] = {
    let grid = SensorModel::Pag7665qn.report_grid();
    [grid[0] as f64, grid[1] as f64]
};
const UNITS_PER_PX: f64 = MarkersReport::UNITS_PER_PX;
/// Datasheet gain the brightness below is stated for.
const BASE_GAIN: f64 = 3.0;
/// Peak pixel value of a unit-intensity LED at 1 m per exposure unit (100 µs) at
/// `BASE_GAIN`, for the two-wire markers on their fixed 20 mA path (marker board schematic,
/// ISET table). Measured on a Lite1 at about 2.8 m: 2000 µs at gain 3 left the markers at the
/// 120 light threshold (47), and 3200 µs at gain 4 settled the brightest near 200 (37). The
/// three-wire markers run 210 mA to 580 mA and are roughly 10x to 25x brighter.
const PEAK_AT_1M: f64 = 42.0;
const SATURATION: f64 = 255.0;
/// Past this many times full scale the circle test fails on the bloomed blob.
const HEAVY_SATURATION: f64 = 3.0;
/// Image radii in native px: the LED at 1 m, and the optics' blur.
const LED_RADIUS_1M_PX: f64 = 2.0;
const BLUR_RADIUS_PX: f64 = 2.0;
/// Radius growth per e-fold of over-exposure.
const BLOOM: f64 = 1.0;
const LAMP_RADIUS_PX: f64 = 2.0;
const WINDOW_AREA_PX: f64 = 280.0;
/// Relative shot noise on a brightness reading.
const PEAK_NOISE: f64 = 0.02;
/// Centroid noise in native px at 100 counts; falls as 1/sqrt(signal).
const CENTROID_NOISE_PX: f64 = 0.06;
/// Saturated blobs bloom lopsided: centroid bias in native px per e-fold, and its cap.
const SATURATION_BIAS_PX: f64 = 0.2;
const MAX_BIAS_PX: f64 = 0.5;
/// Writing 0x67 needs Idle, which drops frames while the sensor re-enters Object.
const FRAME_GAP_MS: u64 = 20;
const MIN_DISTANCE_M: f64 = 0.05;

/// Something besides the markers the sensor sees.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "only the tests place distractors")
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Distractor {
    /// A bright non-round blob larger than any marker.
    Window { px: [f64; 2], intensity: f64 },
    /// A marker-sized round light.
    Lamp { px: [f64; 2], intensity: f64 },
}

/// What produced a spot, so the evaluation can score markers apart from distractors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// Index into the markers the frame was made from.
    Marker(usize),
    Lamp,
    Window,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlantSpot {
    pub(crate) spot: Spot,
    pub(crate) source: Source,
    /// The centroid in report-grid units, before the chip's rounding.
    pub(crate) px: [f64; 2],
    /// Brightness before the 8-bit clip.
    pub(crate) peak: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct Frame {
    pub(crate) spots: Vec<PlantSpot>,
}

impl Frame {
    /// What `MarkersReport` carries: report-grid positions, no brightness.
    pub(crate) fn report(&self, timestamp: u32) -> MarkersReport {
        let mut points = [Point2::origin(); MAX_SPOTS];
        for (slot, spot) in points.iter_mut().zip(&self.spots) {
            *slot = Point2::new(spot.px[0].round() as u16, spot.px[1].round() as u16);
        }
        MarkersReport { timestamp, points }
    }
}

struct Settings {
    exposure: u8,
    gain: u8,
    frame_rate: u8,
    light_threshold: u8,
    area_min: u16,
    area_max: u16,
}

impl Settings {
    fn read(registers: &Registers) -> Self {
        let get = |address: u8| registers.get(&(0, address)).copied().unwrap_or(0);
        let pair = |addresses: [u8; 2]| u16::from_le_bytes(addresses.map(get));
        let exposure = Exposure::from_register(get(EXPOSURE_REGISTER));
        Self {
            // The chip exposes for 10 steps when the register says 0.
            exposure: Exposure::from_micros(exposure.micros()).steps(),
            gain: get(GAIN_REGISTER),
            frame_rate: get(FRAME_RATE_REGISTER),
            light_threshold: get(LIGHT_THRESHOLD_REGISTER),
            area_min: pair(AREA_MIN_REGISTERS),
            area_max: pair(AREA_MAX_REGISTERS),
        }
    }

    fn controlled(&self) -> Setting {
        Setting {
            exposure: self.exposure,
            gain: self.gain,
        }
    }

    fn limits(&self, user: Setting) -> Limits {
        Limits::new(
            user,
            self.frame_rate,
            self.area_min,
            self.area_max,
            self.light_threshold,
        )
    }

    /// Peak counts of a source of `intensity` seen from `distance_m`.
    fn peak(&self, intensity: f64, distance_m: f64) -> f64 {
        PEAK_AT_1M * intensity * f64::from(self.exposure) * f64::from(self.gain)
            / BASE_GAIN
            / distance_m.max(MIN_DISTANCE_M).powi(2)
    }
}

/// Counter-based noise: a draw depends only on its seed, time, source and lane,
/// so a source's noise never depends on what else is in view.
#[derive(Clone, Copy)]
struct Noise {
    seed: u64,
    time: u64,
    id: u64,
}

fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ z >> 31
}

impl Noise {
    /// In (0, 1).
    fn uniform(&self, lane: u64) -> f64 {
        let bits = mix(mix(mix(self.seed ^ self.time) ^ self.id) ^ lane) >> 11;
        (bits as f64 + 0.5) / (1_u64 << 53) as f64
    }

    /// Standard normal, from lanes `2 * lane` and `2 * lane + 1`.
    fn gauss(&self, lane: u64) -> f64 {
        let radius = (-2.0 * self.uniform(2 * lane).ln()).sqrt();
        radius * (TAU * self.uniform(2 * lane + 1)).cos()
    }
}

struct Blob {
    id: u64,
    source: Source,
    px: [f64; 2],
    peak: f64,
    /// Native px, before bloom.
    area: f64,
    round: bool,
    blooms: bool,
}

/// The sensor and chip: what the LEDs become, and the exposure loop around it.
#[derive(Debug)]
pub(crate) struct Sensor {
    pub(crate) seed: u64,
    /// No noise and no saturation bias: spots land exactly where the optics put them.
    pub(crate) ideal: bool,
    /// Scales every marker LED, as battery sag or a brightness setting does.
    pub(crate) led_intensity: f64,
    pub(crate) distractors: Vec<Distractor>,
    /// Whether the exposure controller runs. When false, the exposure the registers
    /// hold stays fixed: the evaluation's baseline.
    adaptive: bool,
    /// Created on the first frame, and again whenever the host writes register 0x67 or 0x68.
    controller: Option<ExposureController>,
    blind_until_ms: u64,
}

impl Sensor {
    pub(crate) fn new(adaptive: bool) -> Self {
        Self {
            seed: 0x0d15_ea5e,
            ideal: false,
            led_intensity: 1.0,
            distractors: Vec::new(),
            adaptive,
            controller: None,
            blind_until_ms: 0,
        }
    }

    pub(crate) fn adaptive(&self) -> bool {
        self.adaptive
    }

    pub(crate) fn set_adaptive(&mut self, enabled: bool, registers: &mut Registers) {
        if self.adaptive == enabled {
            return;
        }
        self.adaptive = enabled;
        self.controller = None;
        if !enabled {
            for address in [EXPOSURE, GAIN] {
                let manual = registers[&(CONFIGURED_BANK, address.1)];
                registers.insert(address, manual);
            }
        }
    }

    /// Starts over as after a reset of the unit, which also puts its saved registers back.
    pub(crate) fn restart(&mut self, adaptive: bool) {
        self.adaptive = adaptive;
        self.controller = None;
    }

    /// Applies configured manual exposure and gain, preserving LED state.
    pub(crate) fn set_tracking_exposure(
        &mut self,
        registers: &mut Registers,
        pair: TrackingExposure,
    ) -> bool {
        let TrackingExposure { exposure, gain } = pair;
        if !pair.is_valid() {
            return false;
        }
        let setting = Setting { exposure, gain };
        let limits = Settings::read(registers).limits(setting);
        if ExposureController::new(setting, limits).setting() != setting {
            return false;
        }
        let live = registers[&EXPOSURE];
        let next = Exposure::from_steps(exposure).register();
        if live != next || registers[&GAIN] != gain {
            registers.insert(EXPOSURE, next);
            registers.insert(GAIN, gain);
            registers.insert(USER_EXPOSURE, next);
            registers.insert(USER_GAIN, gain);
        }
        self.adaptive = false;
        self.controller = None;
        true
    }

    /// Hub hint: the report-grid positions of the spots it matched to the pattern.
    pub(crate) fn hint(&mut self, points: &[[u16; 2]], now_ms: u64, brightness: u32) {
        let Some(controller) = &mut self.controller else {
            return;
        };
        controller.set_hint(points, now_ms as u32, brightness);
    }

    pub(crate) fn register_written(&mut self, bank: u8, address: u8, registers: &Registers) {
        if bank == 0
            && (address == FRAME_RATE_REGISTER || DETECTION_REGISTERS.contains(&address))
            && let Some(controller) = &mut self.controller
        {
            let user = Setting {
                exposure: Exposure::from_register(registers[&USER_EXPOSURE]).steps(),
                gain: registers[&USER_GAIN],
            };
            controller.set_limits(Settings::read(registers).limits(user));
        }
    }

    /// One sensor frame of `markers`, or `None` while the sensor is blind after
    /// an exposure write. A change the controller asks for lands in `registers`.
    pub(crate) fn frame(
        &mut self,
        registers: &mut Registers,
        now_ms: u64,
        markers: &[Marker],
    ) -> Option<Frame> {
        if now_ms < self.blind_until_ms {
            return None;
        }
        let settings = Settings::read(registers);
        if self.adaptive
            && self
                .controller
                .is_none_or(|controller| controller.setting() != settings.controlled())
        {
            // The host wrote a register: its values are the new starting point.
            let user = settings.controlled();
            self.controller = Some(ExposureController::new(user, settings.limits(user)));
        }

        let mut spots = Vec::with_capacity(markers.len() + self.distractors.len());
        for (index, marker) in markers.iter().enumerate() {
            let blob = Blob {
                id: index as u64,
                source: Source::Marker(index),
                px: marker.px,
                peak: settings.peak(self.led_intensity, marker.distance_m),
                area: PI
                    * ((LED_RADIUS_1M_PX / marker.distance_m.max(MIN_DISTANCE_M)).powi(2)
                        + BLUR_RADIUS_PX.powi(2)),
                round: true,
                blooms: true,
            };
            spots.extend(self.measure(&settings, now_ms, &blob));
        }
        for (index, distractor) in self.distractors.iter().enumerate() {
            let id = 1000 + index as u64;
            let blob = match *distractor {
                Distractor::Lamp { px, intensity } => Blob {
                    id,
                    source: Source::Lamp,
                    px,
                    peak: settings.peak(intensity, 1.0),
                    area: PI * (LAMP_RADIUS_PX.powi(2) + BLUR_RADIUS_PX.powi(2)),
                    round: true,
                    blooms: true,
                },
                Distractor::Window { px, intensity } => Blob {
                    id,
                    source: Source::Window,
                    px,
                    peak: settings.peak(intensity, 1.0),
                    area: WINDOW_AREA_PX,
                    round: false,
                    blooms: false,
                },
            };
            spots.extend(self.measure(&settings, now_ms, &blob));
        }

        let mut spots = merge_overlapping(spots);
        // The chip drops objects outside its area bounds, a merged pair included.
        spots.retain(|spot| {
            (u32::from(settings.area_min)..=u32::from(settings.area_max)).contains(&spot.spot.area)
        });
        // Exposure sees only spots the chip can include in its report.
        spots.retain(|spot| {
            let [u, v] = spot.px;
            (1.0..=GRID[0] - 1.0).contains(&u) && (1.0..=GRID[1] - 1.0).contains(&v)
        });
        spots.truncate(MAX_SPOTS);

        if let Some(controller) = &mut self.controller {
            let seen: Vec<Spot> = spots.iter().map(|spot| spot.spot).collect();
            if let Some(next) = controller.update(&seen, now_ms as u32) {
                registers.insert(EXPOSURE, Exposure::from_steps(next.exposure).register());
                registers.insert(GAIN, next.gain);
                self.blind_until_ms = now_ms + FRAME_GAP_MS;
            }
        }
        Some(Frame { spots })
    }

    fn measure(&self, settings: &Settings, now_ms: u64, blob: &Blob) -> Option<PlantSpot> {
        let noise = Noise {
            seed: self.seed,
            time: now_ms,
            id: blob.id,
        };
        let mut peak = blob.peak;
        if !self.ideal {
            peak *= 1.0 + PEAK_NOISE * noise.gauss(0);
        }
        if peak < f64::from(settings.light_threshold) {
            return None;
        }
        let over = (peak / SATURATION).max(1.0).ln();
        let area = if blob.blooms {
            blob.area * (1.0 + BLOOM * over).powi(2)
        } else {
            blob.area
        };
        let area = area.round() as u32;
        let mut px = blob.px;
        if !self.ideal {
            let sigma = UNITS_PER_PX * CENTROID_NOISE_PX * (100.0 / peak.min(SATURATION)).sqrt();
            let bias = UNITS_PER_PX * (SATURATION_BIAS_PX * over).min(MAX_BIAS_PX);
            // The lopsidedness is a property of the blob, so it keeps its direction.
            let angle = TAU * Noise { time: 0, ..noise }.uniform(8);
            px[0] += sigma * noise.gauss(1) + bias * angle.cos();
            px[1] += sigma * noise.gauss(2) + bias * angle.sin();
        }
        let units = |value: f64, max: f64| value.round().clamp(0.0, max) as u16;
        Some(PlantSpot {
            spot: Spot {
                x: units(px[0], GRID[0]),
                y: units(px[1], GRID[1]),
                area,
                avg: peak.min(SATURATION).round() as u8,
                is_circle: blob.round && peak < HEAVY_SATURATION * SATURATION,
            },
            source: blob.source,
            px,
            peak,
        })
    }
}

/// The chip segments one object wherever lit pixels touch, so blobs whose discs overlap come
/// out as a single spot: the brighter blob's source, the summed area, an area-weighted
/// centroid and no circle flag. Overlap is judged on discs of each spot's area.
fn merge_overlapping(mut spots: Vec<PlantSpot>) -> Vec<PlantSpot> {
    let radius = |spot: &PlantSpot| (f64::from(spot.spot.area) / PI).sqrt();
    let mut merged: Vec<PlantSpot> = Vec::with_capacity(spots.len());
    while let Some(mut spot) = spots.pop() {
        let mut index = 0;
        while index < spots.len() {
            let other = &spots[index];
            let distance_px =
                ((spot.px[0] - other.px[0]).powi(2) + (spot.px[1] - other.px[1]).powi(2)).sqrt()
                    / UNITS_PER_PX;
            if distance_px >= radius(&spot) + radius(other) {
                index += 1;
                continue;
            }
            let other = spots.swap_remove(index);
            let (a, b) = (f64::from(spot.spot.area), f64::from(other.spot.area));
            let px = [
                (spot.px[0] * a + other.px[0] * b) / (a + b),
                (spot.px[1] * a + other.px[1] * b) / (a + b),
            ];
            let bright = if other.peak > spot.peak { other } else { spot };
            spot = PlantSpot {
                spot: Spot {
                    x: px[0].round().clamp(0.0, GRID[0]) as u16,
                    y: px[1].round().clamp(0.0, GRID[1]) as u16,
                    area: (a + b).round() as u32,
                    is_circle: false,
                    ..bright.spot
                },
                px,
                ..bright
            };
            index = 0;
        }
        merged.push(spot);
    }
    merged.reverse();
    merged
}

#[cfg(test)]
mod evaluation;
