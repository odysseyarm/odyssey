//! Imports a recorded device session as a replayable trace, with the screens and limits a
//! template supplies.

use std::path::Path;

use odyssey_protocol::MarkersReport;
use odyssey_protocol::v1::UnitMsg;
use serde::{Deserialize, Serialize};

use super::{
    Error, Input, MAX_INPUT_BYTES, Provenance, SCHEMA_VERSION, Sample, Screen, Source, Thresholds,
    Trace,
};
use crate::device_tasks::sensor_streams::mean_of_samples;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingTemplate {
    pub name: String,
    pub source: RecordingSource,
    pub screens: Vec<Screen>,
    pub thresholds: Thresholds,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingSource {
    pub id: String,
    pub device_uuid: [u8; 6],
}

/// Imports one device's recording using template identity, screens and limits.
///
/// Arrival stamps are Unix milliseconds. Sensor timestamps stay unchanged.
///
/// # Errors
/// Returns an error for I/O failures, a recording whose header this build does not read,
/// oversized or empty recordings, backward or overflowing arrival timestamps, or an invalid trace.
pub fn import_recording(path: &Path, template: RecordingTemplate) -> Result<Trace, Error> {
    if std::fs::metadata(path)?.len() > MAX_INPUT_BYTES {
        return Err(Error::Invalid("recording exceeds 64 MiB".into()));
    }
    let (settings, reports) = odyssey_playback::read_file(path)?;
    let origin = reports
        .first()
        .ok_or_else(|| Error::Invalid("empty recording".into()))?
        .0;
    let mut previous = origin;
    let source_id = template.source.id;
    let mut samples = Vec::new();
    for (arrival_ms, report) in reports {
        if arrival_ms < previous {
            return Err(Error::Invalid("recording arrival clock decreased".into()));
        }
        previous = arrival_ms;
        let elapsed_us = arrival_ms
            .checked_sub(origin)
            .and_then(|value| value.checked_mul(1000))
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| Error::Invalid("recording timestamp overflow".into()))?;
        let inputs = match report {
            UnitMsg::ImuReport(report) => vec![imu(&report)],
            // A frame in the middle of a batch sees its mean motion here. The live hub uses the
            // samples.
            UnitMsg::ImuBatch(batch) => mean_of_samples(&batch).iter().map(imu).collect(),
            UnitMsg::MarkersReport(report) => vec![markers(&report)],
            UnitMsg::SparseMarkersReport(sparse) => vec![markers(
                &MarkersReport::try_from(sparse)
                    .map_err(|error| Error::Invalid(error.to_string()))?,
            )],
            UnitMsg::LegacyCombinedMarkersReport(report) => vec![Input::Combined {
                timestamp: Some(report.timestamp),
                nf_points: report.nf_points.map(|point| [point.x, point.y]),
                wf_points: report.wf_points.map(|point| [point.x, point.y]),
            }],
            _ => continue,
        };
        samples.extend(inputs.into_iter().map(|input| Sample {
            elapsed_us,
            source_id: source_id.clone(),
            input,
            truth: None,
            expectation: None,
            score: true,
            image_artifacts: Vec::new(),
        }));
    }
    let trace = Trace {
        schema_version: SCHEMA_VERSION,
        name: template.name,
        provenance: Provenance {
            description: format!(
                "physical recording {}; template supplies identity, screens and limits, not ground truth",
                path.display()
            ),
            generator: None,
        },
        scene: None,
        sources: vec![Source {
            id: source_id,
            device_uuid: template.source.device_uuid,
            settings,
            clock_basis: "recorder Unix milliseconds normalized to arrival elapsed_us; IMU and marker timestamps are device microseconds on one clock, unsynchronized with arrival".into(),
        }],
        screens: template.screens,
        samples,
        thresholds: template.thresholds,
    };
    trace.validate()?;
    Ok(trace)
}

fn imu(report: &odyssey_protocol::ImuReport) -> Input {
    Input::Imu {
        timestamp: report.timestamp,
        duration_us: report.duration_us,
        accel: report.accel.into(),
        gyro: report.gyro.into(),
    }
}

fn markers(report: &MarkersReport) -> Input {
    Input::Markers {
        timestamp: Some(report.timestamp),
        points: report.points.map(|point| [point.x, point.y]),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use odyssey_protocol::ImuBatcher;
    use odyssey_usb::device::GeneralSettings;

    use super::*;

    fn fixture(bytes: &[u8]) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "tracking-recording-{}-{}.bin",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).expect("writes fixture");
        path
    }

    fn recording(stamps: &[u128]) -> std::path::PathBuf {
        let reports: Vec<_> = stamps
            .iter()
            .map(|&stamp| {
                (
                    stamp,
                    UnitMsg::MarkersReport(MarkersReport {
                        timestamp: 0,
                        points: [nalgebra::Point2::origin(); 16],
                    }),
                )
            })
            .collect();
        fixture(
            &odyssey_playback::encode_recording(&GeneralSettings::default(), &reports)
                .expect("recording encodes"),
        )
    }

    #[test]
    fn import_rejects_recording_without_header() {
        let bytes = postcard::to_stdvec(&GeneralSettings::default()).expect("settings encode");
        let path = fixture(&bytes);
        let imported = import_recording(&path, template());
        std::fs::remove_file(path).expect("removes fixture");
        assert!(matches!(
            imported,
            Err(Error::Playback(odyssey_playback::Error::MissingMagic))
        ));
    }

    #[test]
    fn import_sums_an_imu_batch_as_the_live_hub_does() {
        let mut batcher = ImuBatcher::default();
        let rate = nalgebra::Vector3::new(0.0, 0.0, 1.0);
        let batch = (0..=10)
            .find_map(|ms| batcher.push(ms * 1_000, rate, rate, 100))
            .expect("ten samples of 1 ms fill 10 ms");
        let path = fixture(
            &odyssey_playback::encode_recording(
                &GeneralSettings::default(),
                &[(5, UnitMsg::ImuBatch(batch))],
            )
            .expect("recording encodes"),
        );
        let imported = import_recording(&path, template());
        std::fs::remove_file(path).expect("removes fixture");
        let samples = imported.expect("imports").samples;
        let [Sample { input, .. }] = samples.as_slice() else {
            panic!("one report for the batch: {samples:?}");
        };
        let Input::Imu {
            timestamp: 10_000,
            duration_us: 10_000,
            gyro,
            ..
        } = input
        else {
            panic!("{input:?}");
        };
        assert!((gyro[2] - 1.0).abs() < 1e-4, "{gyro:?}");
    }

    fn template() -> RecordingTemplate {
        let trace = super::super::scenarios::builtin_scenarios().remove(0);
        RecordingTemplate {
            name: trace.name,
            source: RecordingSource {
                id: trace.sources[0].id.clone(),
                device_uuid: trace.sources[0].device_uuid,
            },
            screens: trace.screens,
            thresholds: trace.thresholds,
        }
    }

    #[test]
    fn import_preserves_arrival_spacing_without_fabricating_truth() {
        let template =
            super::super::read_json(serde_json::to_vec(&template()).unwrap().as_slice()).unwrap();
        let path = recording(&[1_000, 1_000, 1_007]);
        let imported = import_recording(&path, template).expect("imports recording");
        std::fs::remove_file(path).expect("removes fixture");
        assert_eq!(
            imported
                .samples
                .iter()
                .map(|s| s.elapsed_us)
                .collect::<Vec<_>>(),
            [0, 0, 7_000]
        );
        assert!(imported.scene.is_none());
        assert!(
            imported
                .samples
                .iter()
                .all(|s| s.truth.is_none() && s.expectation.is_none())
        );
    }

    #[test]
    fn template_rejects_settings_and_trace_fields() {
        let mut json = serde_json::to_value(template()).unwrap();
        json["source"]["settings"] = serde_json::json!({});
        assert!(matches!(
            super::super::read_json::<RecordingTemplate>(
                serde_json::to_vec(&json).unwrap().as_slice(),
            ),
            Err(Error::Json(_))
        ));
        let trace = super::super::scenarios::builtin_scenarios().remove(0);
        assert!(matches!(
            super::super::read_json::<RecordingTemplate>(
                serde_json::to_vec(&trace).unwrap().as_slice(),
            ),
            Err(Error::Json(_))
        ));
    }

    #[test]
    fn import_rejects_backward_wall_clock() {
        let template = template();
        let path = recording(&[1_000, 999]);
        let imported = import_recording(&path, template);
        std::fs::remove_file(path).expect("removes fixture");
        assert!(matches!(imported, Err(Error::Invalid(_))));
    }
}
