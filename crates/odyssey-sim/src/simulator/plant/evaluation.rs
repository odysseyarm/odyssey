//! Fixed exposure against the adaptive loop, with and without the hub's hint, over
//! scripted scenes. Everything is seeded, so the numbers are the same on every run.

use odyssey_protocol::MarkersReport;
use odyssey_protocol::pag7665::Exposure;
use odyssey_protocol::v1::CameraConfig;

use super::super::unit::reset_registers;
use super::super::world::{Marker, World};
use super::{Distractor, EXPOSURE, Sensor, Source};
use crate::simulator::SensorModel;

const FRAME_MS: u64 = 10;
const HINT_PERIOD_MS: u64 = 100;
/// The firmware's stock light threshold.
const LIGHT_THRESHOLD: u8 = 120;
/// The two-wire markers' reliable range at the tracker's brightest setting (5.5 ms, 32x).
/// They reach the stock 120 light threshold near 7.2 m, where noise makes detection flicker.
const FAR_M: f64 = 7.0;
const GRID: [u32; 2] = SensorModel::Pag7665qn.report_grid();
const WINDOW: Distractor = Distractor::Window {
    px: [1920.0, 14080.0],
    intensity: 50.0,
};
const LAMP: Distractor = Distractor::Lamp {
    px: [18880.0, 1280.0],
    intensity: 1.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Fixed,
    Adaptive,
    Hinted,
}

struct Phase {
    name: String,
    from_m: f64,
    to_m: f64,
    intensity: f64,
    ms: u64,
    move_ms: u64,
    /// Frames before this are settling and are not scored.
    measure_from_ms: u64,
}

impl Phase {
    fn hold(name: &str, distance_m: f64, intensity: f64, ms: u64, measure_from_ms: u64) -> Self {
        Self {
            name: name.to_owned(),
            from_m: distance_m,
            to_m: distance_m,
            intensity,
            ms,
            move_ms: 0,
            measure_from_ms,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Metrics {
    visible: u32,
    detected: u32,
    saturated: u32,
    squared_error: f64,
    exposure: u8,
}

impl Metrics {
    fn detection(&self) -> f64 {
        f64::from(self.detected) / f64::from(self.visible.max(1))
    }

    fn saturation(&self) -> f64 {
        f64::from(self.saturated) / f64::from(self.visible.max(1))
    }

    /// Native px; positions are in report units.
    fn rms_px(&self) -> f64 {
        (self.squared_error / f64::from(self.detected.max(1))).sqrt() / MarkersReport::UNITS_PER_PX
    }
}

struct Run {
    phases: Vec<Metrics>,
    exposures: Vec<u8>,
    saw_window: bool,
}

fn camera() -> CameraConfig {
    CameraConfig {
        matrix: SensorModel::Pag7665qn.camera_matrix(),
        distortion: [0.0; 5],
    }
}

fn simulate(mode: Mode, distractors: &[Distractor], phases: &[Phase]) -> Run {
    simulate_in(&World::synthetic(), mode, distractors, phases)
}

fn simulate_in(world: &World, mode: Mode, distractors: &[Distractor], phases: &[Phase]) -> Run {
    let camera = camera();
    let base = world.aim_pose([0.5, 0.5]).unwrap();
    let mut registers = reset_registers(SensorModel::Pag7665qn);
    registers.insert((0, 0x6d), LIGHT_THRESHOLD);
    let mut sensor = Sensor::new(mode != Mode::Fixed);
    sensor.distractors = distractors.to_vec();

    let mut run = Run {
        phases: Vec::new(),
        exposures: Vec::new(),
        saw_window: false,
    };
    let mut now_ms = 0;
    let mut matched: Vec<[u16; 2]> = Vec::new();
    for phase in phases {
        let mut metrics = Metrics::default();
        sensor.led_intensity = phase.intensity;
        for elapsed_ms in (0..phase.ms).step_by(FRAME_MS as usize) {
            let progress = if phase.move_ms == 0 {
                1.0
            } else {
                (elapsed_ms as f64 / phase.move_ms as f64).min(1.0)
            };
            let distance_m = phase.from_m + (phase.to_m - phase.from_m) * progress;
            let mut pose = base.clone();
            pose.position_m[2] = -distance_m;
            let markers = world.targets(&pose, &camera, GRID);

            if mode == Mode::Hinted && now_ms % HINT_PERIOD_MS == 0 && !matched.is_empty() {
                let brightness = odyssey_protocol::marker_hint::brightness_units(
                    (phase.intensity / distance_m.powi(2)) as f32,
                );
                sensor.hint(&matched, now_ms, brightness);
            }
            let frame = sensor.frame(&mut registers, now_ms, &markers);
            metrics.exposure = Exposure::from_register(registers[&EXPOSURE]).steps();
            run.exposures.push(metrics.exposure);
            if let Some(frame) = &frame {
                run.saw_window |= frame.spots.iter().any(|s| s.source == Source::Window);
                matched = frame
                    .spots
                    .iter()
                    .filter(|s| matches!(s.source, Source::Marker(_)))
                    .map(|s| [s.px[0].round() as u16, s.px[1].round() as u16])
                    .collect();
            }

            if elapsed_ms >= phase.measure_from_ms {
                metrics.visible += markers.len() as u32;
                for (index, marker) in markers.iter().enumerate() {
                    let seen = frame
                        .iter()
                        .flat_map(|f| &f.spots)
                        .find(|s| s.source == Source::Marker(index));
                    let Some(seen) = seen else { continue };
                    metrics.detected += 1;
                    metrics.saturated += u32::from(seen.peak >= 255.0);
                    metrics.squared_error +=
                        (seen.px[0] - marker.px[0]).powi(2) + (seen.px[1] - marker.px[1]).powi(2);
                }
            }
            now_ms += FRAME_MS;
        }
        run.phases.push(metrics);
    }
    run
}

/// From an arm's length (3 ft) out to the markers' range.
fn sweep() -> Vec<Phase> {
    let mut phases = vec![Phase::hold("0.9 m", 0.9, 1.0, 5000, 3000)];
    let stops = [1.5, 2.5, 3.5, 4.5, 5.5, 6.5, FAR_M];
    let mut from_m = 0.9;
    for to_m in stops {
        phases.push(Phase {
            name: format!("{to_m} m"),
            from_m,
            to_m,
            intensity: 1.0,
            ms: 7000,
            move_ms: 2000,
            measure_from_ms: 5000,
        });
        from_m = to_m;
    }
    phases
}

fn print(scenario: &str, phases: &[Phase], runs: &[(Mode, &Run)]) {
    println!("\n{scenario}");
    println!(
        "{:<8} {:<9} {:>7} {:>6} {:>8} {:>4}",
        "phase", "mode", "detect", "sat", "rms px", "exp"
    );
    for (index, phase) in phases.iter().enumerate() {
        for (mode, run) in runs {
            let m = &run.phases[index];
            println!(
                "{:<8} {:<9} {:>6.1}% {:>5.1}% {:>8.3} {:>4}",
                phase.name,
                format!("{mode:?}"),
                m.detection() * 100.0,
                m.saturation() * 100.0,
                m.rms_px(),
                m.exposure
            );
        }
    }
}

/// Hinted runs of the sweep with every marker at `intensity` times the two-wire brightness.
fn hinted_sweep(intensity: f64) -> (Vec<Phase>, Run) {
    let mut phases = sweep();
    for phase in &mut phases {
        phase.intensity = intensity;
    }
    let run = simulate(Mode::Hinted, &[], &phases);
    (phases, run)
}

fn assert_tracks(phases: &[Phase], run: &Run, through_m: f64) {
    for (phase, m) in phases.iter().zip(&run.phases) {
        if phase.to_m > through_m {
            continue;
        }
        assert!(
            m.detection() >= 0.95,
            "{}: detect {}",
            phase.name,
            m.detection()
        );
        assert!(
            m.saturation() < 0.05,
            "{}: saturated {}",
            phase.name,
            m.saturation()
        );
    }
}

#[test]
fn two_wire_markers_track_from_3_ft_to_max_range_unsaturated() {
    let (phases, hinted) = hinted_sweep(1.0);
    let fixed = simulate(Mode::Fixed, &[], &phases);
    print(
        "distance sweep, 3 ft to 7 m",
        &phases,
        &[(Mode::Fixed, &fixed), (Mode::Hinted, &hinted)],
    );
    assert_tracks(&phases, &hinted, FAR_M);
    assert!(
        fixed.phases[0].saturation() > 0.9,
        "the stock setting clips at 3 ft"
    );
    // A blown-out blob's centroid is biased as well as noisy.
    assert!(hinted.phases[0].rms_px() < fixed.phases[0].rms_px());

    let (_, again) = hinted_sweep(1.0);
    assert_eq!(
        hinted.exposures, again.exposures,
        "the same seed must give the same run"
    );
}

#[test]
fn two_wire_markers_drop_out_past_max_range() {
    let mut phases = sweep();
    phases.push(Phase::hold("7.62 m", 7.62, 1.0, 7000, 5000));
    let run = simulate(Mode::Hinted, &[], &phases);
    assert!(run.phases.last().unwrap().detection() < 0.05);
}

/// A desk monitor an arm's length away: the stock setting blooms every marker past the
/// chip's 500 px area limit, so nothing is reported until the search comes down from the top.
#[test]
fn monitors_at_0_6_m_track_unsaturated() {
    for (size, width, height) in [
        ("24 in", 0.531, 0.299),
        ("27 in", 0.598, 0.336),
        ("32 in", 0.708, 0.398),
    ] {
        let world = World::sized(width, height);
        let phases = [Phase::hold(size, 0.6, 1.0, 12000, 9000)];
        let fixed = simulate_in(&world, Mode::Fixed, &[], &phases);
        let hinted = simulate_in(&world, Mode::Hinted, &[], &phases);
        print(
            "monitor at 0.6 m",
            &phases,
            &[(Mode::Fixed, &fixed), (Mode::Hinted, &hinted)],
        );
        assert!(
            fixed.phases[0].detection() < 0.05,
            "{size}: stock setting bloomed out"
        );
        assert_tracks(&phases, &hinted, 0.6);
    }
}

#[test]
fn overlapping_blooms_merge_into_one_unround_spot() {
    let spot = |index, x: f64, area, peak: f64| super::PlantSpot {
        spot: odyssey_cv::exposure::Spot {
            x: x as u16,
            y: 1000,
            area,
            avg: peak.min(255.0) as u8,
            is_circle: true,
        },
        source: Source::Marker(index),
        px: [x, 1000.0],
        peak,
    };
    // Radius 10 px each: centers 19 px apart touch, 21 px apart do not.
    let area = (std::f64::consts::PI * 100.0).round() as u32;
    let merged = super::merge_overlapping(vec![
        spot(0, 1000.0, area, 300.0),
        spot(1, 1000.0 + 19.0 * 64.0, area, 900.0),
    ]);
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0].source,
        Source::Marker(1),
        "the brighter blob names the merge"
    );
    assert_eq!(merged[0].spot.area, 2 * area);
    assert!(!merged[0].spot.is_circle);
    let apart = super::merge_overlapping(vec![
        spot(0, 1000.0, area, 300.0),
        spot(1, 1000.0 + 21.0 * 64.0, area, 900.0),
    ]);
    assert_eq!(apart.len(), 2);
}

#[test]
fn hinted_exposure_follows_led_intensity() {
    let phases = [
        Phase::hold("I x1", 3.0, 1.0, 5000, 3000),
        Phase::hold("I x0.25", 3.0, 0.25, 8000, 6000),
        Phase::hold("I x4", 3.0, 4.0, 8000, 6000),
    ];
    let fixed = simulate(Mode::Fixed, &[], &phases);
    let hinted = simulate(Mode::Hinted, &[], &phases);
    print(
        "LED intensity change at 3 m",
        &phases,
        &[(Mode::Fixed, &fixed), (Mode::Hinted, &hinted)],
    );

    for index in 0..phases.len() {
        assert!(hinted.phases[index].detection() >= fixed.phases[index].detection());
    }
    assert!(hinted.phases[1].detection() > fixed.phases[1].detection());
    assert!(hinted.phases[2].saturation() < fixed.phases[2].saturation());
    assert!(hinted.phases[2].exposure < hinted.phases[1].exposure);
}

#[test]
fn a_window_is_in_the_frame_but_never_measured() {
    let phases = [Phase::hold("window", 3.0, 1.0, 6000, 4000)];
    let without = simulate(Mode::Adaptive, &[], &phases);
    let with = simulate(Mode::Adaptive, &[WINDOW], &phases);
    print(
        "window, 3 m",
        &phases,
        &[(Mode::Adaptive, &without), (Mode::Adaptive, &with)],
    );

    assert!(
        with.saw_window,
        "the sensor must report the window for the test to mean anything"
    );
    assert_eq!(
        with.exposures, without.exposures,
        "a window that moved the exposure was measured"
    );
    assert_eq!(with.phases[0].detected, without.phases[0].detected);
}

#[test]
fn a_round_lamp_never_starves_the_markers() {
    let phases = [Phase::hold("lamp", 3.0, 1.0, 8000, 5000)];
    let fixed = simulate(Mode::Fixed, &[LAMP], &phases);
    let adaptive = simulate(Mode::Adaptive, &[LAMP], &phases);
    let hinted = simulate(Mode::Hinted, &[LAMP], &phases);
    print(
        "round lamp, 3 m",
        &phases,
        &[
            (Mode::Fixed, &fixed),
            (Mode::Adaptive, &adaptive),
            (Mode::Hinted, &hinted),
        ],
    );

    for run in [&adaptive, &hinted] {
        assert!(
            run.phases[0].detection() >= 0.95,
            "{}",
            run.phases[0].detection()
        );
        assert!(run.phases[0].detection() >= fixed.phases[0].detection());
    }
}

#[test]
fn an_ideal_sensor_reports_the_projected_markers_exactly() {
    let world = World::synthetic();
    let camera = camera();
    let pose = world.aim_pose([0.3, 0.6]).unwrap();
    let markers = world.targets(&pose, &camera, GRID);
    let mut registers = reset_registers(SensorModel::Pag7665qn);
    let mut sensor = Sensor::new(false);
    sensor.ideal = true;
    let frame = sensor.frame(&mut registers, 0, &markers).unwrap();

    assert_eq!(markers.len(), 6);
    for (index, marker) in markers.iter().enumerate() {
        let spot = frame
            .spots
            .iter()
            .find(|s| s.source == Source::Marker(index))
            .unwrap();
        assert_eq!(spot.px, marker.px);
    }
    assert_eq!(frame.report(0), world.markers(0, &pose, &camera, GRID));
}

#[test]
fn an_exposure_write_blinds_the_sensor_for_a_frame_gap() {
    let world = World::synthetic();
    let markers = world.targets(&world.aim_pose([0.5, 0.5]).unwrap(), &camera(), GRID);
    let mut registers = reset_registers(SensorModel::Pag7665qn);
    // Gain 1 at 500 µs leaves the markers under the light threshold, so after a second with
    // nothing reported the search asks for more exposure.
    registers.insert((0, 0x67), 5);
    registers.insert((0, 0x68), 1);
    let mut sensor = Sensor::new(true);
    assert!(sensor.frame(&mut registers, 1000, &markers).is_some());
    assert!(sensor.frame(&mut registers, 2000, &markers).is_some());
    assert_eq!(
        registers[&(0, 0x67)] & 0x80,
        0x80,
        "the write turns frame subtraction off"
    );
    assert!(registers[&(0, 0x67)] & 0x7f > 5);
    assert!(sensor.frame(&mut registers, 2010, &markers).is_none());
    assert!(sensor.frame(&mut registers, 2020, &markers).is_some());
}

#[test]
fn acquires_dim_markers_without_hints_despite_intermittent_glare() {
    let world = World::synthetic();
    let mut pose = world.aim_pose([0.5, 0.5]).unwrap();
    pose.position_m[2] = -3.0;
    let markers = world.targets(&pose, &camera(), GRID);
    assert_ne!(markers.len(), 0, "the scene has markers");
    for (exposure, gain, intensity) in [(1, 7, 12.0), (10, 4, 1.0)] {
        assert_acquires_dim_markers(&markers, exposure, gain, intensity);
    }
}

fn assert_acquires_dim_markers(markers: &[Marker], exposure: u8, gain: u8, intensity: f64) {
    let glare = Distractor::Lamp {
        px: [18880.0, 1280.0],
        intensity,
    };
    for with_glare in [false, true] {
        let mut registers = reset_registers(SensorModel::Pag7665qn);
        registers.insert(EXPOSURE, 0x80 | exposure);
        registers.insert((0, 0x68), gain);
        let mut sensor = Sensor::new(true);
        let mut saw_glare = false;
        let mut settled_frames = 0;
        let mut first = true;
        for now in (0..9_000).step_by(FRAME_MS as usize) {
            sensor.distractors.clear();
            if with_glare && now % 500 < 200 {
                sensor.distractors.push(glare);
            }
            let Some(frame) = sensor.frame(&mut registers, now, markers) else {
                assert!(now < 7000, "exposure still writing after settling");
                continue;
            };
            let detected = frame
                .spots
                .iter()
                .filter(|s| matches!(s.source, Source::Marker(_)))
                .count();
            if first {
                assert_eq!(detected, 0, "markers must start below threshold");
                first = false;
            }
            saw_glare |= frame.spots.iter().any(|s| s.source == Source::Lamp);
            if now >= 7000 && detected == markers.len() {
                settled_frames += 1;
            }
        }
        assert_eq!(saw_glare, with_glare);
        assert!(
            settled_frames >= 95 * (2000 / FRAME_MS) / 100,
            "marker pattern did not stay visible (glare: {with_glare}, frames: {settled_frames})"
        );
    }
}

#[test]
fn recovers_from_overexposure_despite_bursts_of_clipped_specks() {
    let world = World::synthetic();
    let mut pose = world.aim_pose([0.5, 0.5]).unwrap();
    pose.position_m[2] = -1.5;
    let markers = world.targets(&pose, &camera(), GRID);
    let specks: Vec<Distractor> = (0..4)
        .map(|i| Distractor::Lamp {
            px: [2000.0 + 4000.0 * f64::from(i), 14000.0],
            intensity: 400.0,
        })
        .collect();
    let mut registers = reset_registers(SensorModel::Pag7665qn);
    registers.insert(EXPOSURE, 0x80 | 0x28);
    registers.insert((0, 0x68), 8);
    let mut sensor = Sensor::new(true);
    let mut acquired_at = None;
    for now in (0..15_000).step_by(FRAME_MS as usize) {
        sensor.distractors.clear();
        if now % 1000 < 60 {
            sensor.distractors.extend(specks.iter().copied());
        }
        let Some(frame) = sensor.frame(&mut registers, now, &markers) else {
            continue;
        };
        let seen = frame
            .spots
            .iter()
            .filter(|s| matches!(s.source, Source::Marker(_)))
            .count();
        if seen == markers.len() && acquired_at.is_none() {
            acquired_at = Some(now);
        }
    }
    assert!(
        acquired_at.is_some(),
        "markers never recovered from overexposure"
    );
}

/// Aiming from a screen of one marker brightness to another changes the markers' intensity in a
/// step. The tracker must show every marker again, unclipped, within two seconds. The steps stay
/// inside what the tracker's exposure and gain range can reach at 3 m.
fn assert_recovers_from_a_brightness_step(before: f64, after: f64) {
    let phases = [
        Phase::hold("settled", 3.0, before, 5000, 3000),
        Phase::hold("other screen", 3.0, after, 4000, 2000),
    ];
    let run = simulate(Mode::Hinted, &[], &phases);
    let m = &run.phases[1];
    assert!(
        m.detection() >= 0.95 && m.saturation() < 0.05,
        "x{before} to x{after}: detect {} saturated {}",
        m.detection(),
        m.saturation()
    );
}

#[test]
fn recovers_within_two_seconds_when_the_next_screen_is_16_times_brighter() {
    // The hint's brightness jumps with the screen, so exposure jumps with it. The simulated
    // hub keeps matching while the markers are still visible, as it does when they only clip.
    assert_recovers_from_a_brightness_step(0.25, 4.0);
}

#[test]
fn recovers_within_two_seconds_when_the_next_screen_is_16_times_dimmer() {
    assert_recovers_from_a_brightness_step(4.0, 0.25);
}

#[test]
fn off_sensor_lights_do_not_change_exposure() {
    let phases = [Phase::hold("outside", 3.0, 1.0, 3000, 0)];
    let baseline = simulate(Mode::Adaptive, &[], &phases);
    for px in [[-1000.0, 1000.0], [f64::from(GRID[0]) + 1000.0, 1000.0]] {
        let outside = simulate(
            Mode::Adaptive,
            &[Distractor::Lamp { px, intensity: 1.0 }],
            &phases,
        );
        assert_eq!(outside.exposures, baseline.exposures, "{px:?}");
        assert_eq!(outside.phases[0].detected, baseline.phases[0].detected);
    }
}
