//! Reading and writing the calibration files the hub loads.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use odyssey_common::{MAX_SCREEN_ID, ScreenCalibration, ScreenId, screen_file_name};

/// Serializes calibration as compact JSON in the hub's expected schema.
///
/// `rotation` uses `[i, j, k, w]`, `homography` uses nine column-major values,
/// and `object_points` uses six `[x, y, z]` triples. Invalid numeric data is
/// rejected.
///
/// # Errors
///
/// Returns a serialization error when calibration validation or JSON
/// serialization fails.
pub fn calibration_to_json(
    calibration: &ScreenCalibration<f32>,
) -> Result<String, serde_json::Error> {
    calibration
        .validate()
        .map_err(<serde_json::Error as serde::ser::Error>::custom)?;
    serde_json::to_string(calibration)
}

/// Deserializes and validates bounds, coordinates and the rotation quaternion.
///
/// Takes JSON5 as the hub does, so a file edited by hand can have comments and trailing commas.
///
/// # Errors
///
/// Returns a deserialization error for malformed JSON or calibration data
/// that fails validation.
pub fn calibration_from_json(json: &str) -> Result<ScreenCalibration<f32>, json5::Error> {
    let calibration: ScreenCalibration<f32> = json5::from_str(json)?;
    calibration
        .validate()
        .map_err(<json5::Error as serde::de::Error>::custom)?;
    Ok(calibration)
}

fn check_id(id: ScreenId) -> io::Result<()> {
    if !id.is_tracked() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("screen id {} is above {MAX_SCREEN_ID}", id.get()),
        ));
    }
    Ok(())
}

/// Writes `screen_<id>.json` into `screens_dir`, creating the directory. The
/// write goes through a temporary file so the hub never reads a partial
/// calibration. Returns the file's path.
///
/// # Errors
///
/// Returns an I/O error when `id` exceeds [`MAX_SCREEN_ID`], directory or file
/// operations fail, or calibration serialization fails.
pub fn save_calibration(
    screens_dir: &Path,
    id: ScreenId,
    calibration: &ScreenCalibration<f32>,
) -> io::Result<PathBuf> {
    check_id(id)?;
    let json = calibration_to_json(calibration).map_err(io::Error::other)?;
    replace_file(screens_dir, &screen_file_name(id), &json)
}

/// Writes `json` as `name` into `directory`, creating the directory. Returns the file's path.
fn replace_file(directory: &Path, name: &str, json: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(name);
    // A unique, exclusively created file avoids concurrent writers sharing a
    // scratch path (or following an existing scratch symlink). `persist`
    // atomically replaces an existing file on Unix and Windows.
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(json.as_bytes())?;
    // Without this a crash shortly after the rename can leave an empty file
    // on file systems that order data and metadata freely.
    temp.as_file().sync_all()?;
    temp.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

/// Reads screen `id`'s calibration from `screens_dir`.
///
/// # Errors
///
/// Returns an I/O error when `id` exceeds [`MAX_SCREEN_ID`], reading fails, or
/// the file contains invalid calibration JSON.
pub fn load_calibration(screens_dir: &Path, id: ScreenId) -> io::Result<ScreenCalibration<f32>> {
    check_id(id)?;
    let json = std::fs::read_to_string(screens_dir.join(screen_file_name(id)))?;
    calibration_from_json(&json).map_err(io::Error::other)
}

/// Subdirectory of the screens directory that keeps the calibrations automatic corrections
/// replaced. The hub watches only `screen_<id>.json`, so writes here do not reload anything.
pub const HISTORY_DIR: &str = "history";
/// Automatic corrections kept per screen. Older ones are deleted.
const HISTORY_KEEP: usize = 5;

/// A marker the hub's dynamic calibration found moved, and how far it moved in the pattern's
/// plane, in meters.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MovedMarker {
    pub marker: usize,
    pub shift_m: [f32; 2],
}

/// One change of a saved screen calibration, with the calibration it replaced.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Correction {
    pub screen_id: ScreenId,
    /// When it was saved, in milliseconds since the Unix epoch.
    pub at_unix_ms: u64,
    /// Empty when somebody calibrated the screen again.
    pub moved: Vec<MovedMarker>,
    pub previous: ScreenCalibration<f32>,
}

impl Correction {
    /// Somebody calibrates the screen again now, in place of `previous`.
    pub fn recalibration(screen_id: ScreenId, previous: ScreenCalibration<f32>) -> Self {
        Self::of_moved_markers(screen_id, previous, Vec::new())
    }

    /// The hub corrects the places of `moved` in `previous` now.
    pub fn of_moved_markers(
        screen_id: ScreenId,
        previous: ScreenCalibration<f32>,
        moved: Vec<MovedMarker>,
    ) -> Self {
        let at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        Self {
            screen_id,
            at_unix_ms,
            moved,
            previous,
        }
    }

    pub const fn is_recalibration(&self) -> bool {
        self.moved.is_empty()
    }
}

fn history_file_name(id: ScreenId, at_unix_ms: u64) -> String {
    format!("screen_{}_{at_unix_ms}.json", id.get())
}

/// Saves `corrected` as screen `id`'s calibration and keeps the one it replaces.
///
/// The history keeps the newest [`HISTORY_KEEP`] entries. The history entry is written
/// first, so a failure never leaves a replaced calibration without its backup.
///
/// # Errors
///
/// Returns an I/O error when writing fails.
pub fn save_correction(
    screens_dir: &Path,
    corrected: &ScreenCalibration<f32>,
    correction: &Correction,
) -> io::Result<PathBuf> {
    save_history(screens_dir, correction)?;
    save_calibration(screens_dir, correction.screen_id, corrected)
}

/// Keeps the calibration `correction` is about to replace, without writing the new one.
///
/// # Errors
///
/// Returns an I/O error when writing fails.
pub fn save_history(screens_dir: &Path, correction: &Correction) -> io::Result<()> {
    write_history(screens_dir, correction)?;
    for stale in corrections(screens_dir, correction.screen_id)?
        .iter()
        .skip(HISTORY_KEEP)
    {
        remove_history(screens_dir, stale)?;
    }
    Ok(())
}

/// Writes one history entry and leaves the others alone.
fn write_history(screens_dir: &Path, correction: &Correction) -> io::Result<()> {
    let id = correction.screen_id;
    check_id(id)?;
    let json = serde_json::to_string(correction).map_err(io::Error::other)?;
    let name = history_file_name(id, correction.at_unix_ms);
    replace_file(&screens_dir.join(HISTORY_DIR), &name, &json)?;
    Ok(())
}

/// Removes one history entry. It may be gone already, because saving a correction drops old ones.
fn remove_history(screens_dir: &Path, correction: &Correction) -> io::Result<()> {
    let name = history_file_name(correction.screen_id, correction.at_unix_ms);
    match std::fs::remove_file(screens_dir.join(HISTORY_DIR).join(name)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Screen `id`'s automatic corrections, newest first. Unreadable entries are skipped.
///
/// # Errors
///
/// Returns an I/O error when the history directory exists but cannot be listed.
pub fn corrections(screens_dir: &Path, id: ScreenId) -> io::Result<Vec<Correction>> {
    let prefix = format!("screen_{}_", id.get());
    let entries = match std::fs::read_dir(screens_dir.join(HISTORY_DIR)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found: Vec<Correction> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|json| serde_json::from_str::<Correction>(&json).ok())
        .filter(|correction| correction.screen_id == id)
        .collect();
    found.sort_by_key(|correction| std::cmp::Reverse(correction.at_unix_ms));
    Ok(found)
}

/// What [`restore`] changed, for [`undo_restore`].
#[derive(Clone, Debug, PartialEq)]
pub struct Restored {
    /// The history entry whose calibration is in use again.
    restored: Correction,
    /// The entry of the calibration that was in use. `None` if it couldn't be read.
    replaced: Option<Correction>,
}

impl Restored {
    pub const fn screen_id(&self) -> ScreenId {
        self.restored.screen_id
    }

    /// Whether [`undo_restore`] can bring back the calibration that was in use.
    pub const fn can_undo(&self) -> bool {
        self.replaced.is_some()
    }
}

/// Uses the calibration in `correction` again. The one that was in use takes its place in the
/// history, so no calibration is lost.
///
/// # Errors
///
/// Returns an I/O error when writing the calibration or changing the history fails.
pub fn restore(screens_dir: &Path, correction: &Correction) -> io::Result<Restored> {
    let id = correction.screen_id;
    let newest = corrections(screens_dir, id)?.first().map(|c| c.at_unix_ms);
    let in_use = load_calibration(screens_dir, id).ok();
    let replaced = in_use.map(|in_use| {
        let mut replaced = Correction::recalibration(id, in_use);
        // The time names the file, so it must not be the time of another entry.
        replaced.at_unix_ms = replaced.at_unix_ms.max(newest.map_or(0, |at| at + 1));
        replaced
    });
    // The history first, so a failure never leaves a calibration without a copy.
    if let Some(replaced) = &replaced {
        write_history(screens_dir, replaced)?;
    }
    save_calibration(screens_dir, id, &correction.previous)?;
    remove_history(screens_dir, correction)?;
    Ok(Restored {
        restored: correction.clone(),
        replaced,
    })
}

/// Undoes [`restore`]: swaps the two calibrations back.
///
/// # Errors
///
/// Returns an I/O error when writing fails, or when the replaced calibration couldn't be read.
pub fn undo_restore(screens_dir: &Path, restored: &Restored) -> io::Result<()> {
    let replaced = restored.replaced.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "the calibration in use before couldn't be read",
        )
    })?;
    write_history(screens_dir, &restored.restored)?;
    save_calibration(screens_dir, restored.screen_id(), &replaced.previous)?;
    remove_history(screens_dir, replaced)
}

/// Undoes [`save_correction`]: puts back the calibration that `correction` replaced, and forgets it
/// and every newer correction of that screen.
///
/// # Errors
///
/// Returns an I/O error when writing the calibration or removing history fails.
pub fn undo_correction(screens_dir: &Path, correction: &Correction) -> io::Result<()> {
    let id = correction.screen_id;
    save_calibration(screens_dir, id, &correction.previous)?;
    for newer in corrections(screens_dir, id)?
        .iter()
        .filter(|newer| newer.at_unix_ms >= correction.at_unix_ms)
    {
        remove_history(screens_dir, newer)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use nalgebra::{Matrix3, Point2, Point3, UnitQuaternion};
    use odyssey_common::ScreenCorners;

    use super::*;

    const fn id(id: u8) -> ScreenId {
        ScreenId::new(id)
    }

    fn sample() -> ScreenCalibration<f32> {
        ScreenCalibration {
            marker_power: odyssey_common::MarkerPower::default(),
            surface: None,
            rotation: UnitQuaternion::from_euler_angles(0.1, -0.2, 0.05),
            homography: Matrix3::new(0.82, 0.0, 0.0, 0.0, 1.46, 0.0, 0.0, 0.0, 1.0),
            object_points: [
                Point3::new(0.21, 0.2, 0.0),
                Point3::new(0.18, 0.56, 0.0),
                Point3::new(0.93, 0.55, 0.0),
                Point3::new(0.62, 0.24, 0.0),
                Point3::new(0.96, 0.17, 0.0),
                Point3::new(0.6, 0.52, 0.0),
            ],
        }
    }

    #[test]
    fn marker_power_is_saved_and_an_old_file_reads_low() {
        let mut cal = sample();
        cal.marker_power = odyssey_common::MarkerPower::High;
        let json = calibration_to_json(&cal).unwrap();
        assert_eq!(
            calibration_from_json(&json).unwrap().marker_power,
            odyssey_common::MarkerPower::High
        );
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("marker_power");
        let old = calibration_from_json(&value.to_string()).unwrap();
        assert_eq!(old.marker_power, odyssey_common::MarkerPower::Low);
    }

    #[test]
    fn json_round_trip_keeps_corners_and_markers() {
        let cal = sample();
        let json = calibration_to_json(&cal).unwrap();
        let back = calibration_from_json(&json).unwrap();
        assert_eq!(back.homography, cal.homography);
        assert_eq!(back.object_points, cal.object_points);
        assert!((back.rotation.angle_to(&cal.rotation)).abs() < 1e-6);
        let expected = ScreenCorners {
            top_left: Point2::new(0.0, 0.0),
            top_right: Point2::new(1.0 / 0.82, 0.0),
            bottom_left: Point2::new(0.0, 1.0 / 1.46),
            bottom_right: Point2::new(1.0 / 0.82, 1.0 / 1.46),
        };
        let corners = back.bounds().unwrap().points();
        for (got, want) in corners.iter().zip(expected.points()) {
            assert!((got - want).norm() < 1e-6, "{got:?} vs {want:?}");
        }
    }

    #[test]
    fn json_layout_matches_the_hub_schema() {
        let mut calibration = sample();
        // An off-diagonal entry tells column-major from row-major.
        calibration.homography[(0, 2)] = 0.05;
        let value: serde_json::Value =
            serde_json::from_str(&calibration_to_json(&calibration).unwrap()).unwrap();
        assert_eq!(value["rotation"].as_array().unwrap().len(), 4);
        assert_eq!(value["homography"].as_array().unwrap().len(), 9);
        assert_eq!(value["object_points"].as_array().unwrap().len(), 6);
        let homography = |i: usize| value["homography"][i].as_f64().unwrap();
        assert!((homography(6) - 0.05).abs() < 1e-6, "(0, 2) is entry 6");
        assert_eq!(homography(2), 0.0, "(2, 0) is entry 2");
        assert!((homography(4) - 1.46).abs() < 1e-6);
    }

    #[test]
    fn save_and_load_use_the_hub_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let screens = dir.path().join("screens");
        let path = save_calibration(&screens, id(3), &sample()).unwrap();
        assert_eq!(path.file_name().unwrap(), "screen_3.json");
        let mut replacement = sample();
        replacement.object_points[0].x += 0.01;
        save_calibration(&screens, id(3), &replacement).unwrap();
        let back = load_calibration(&screens, id(3)).unwrap();
        assert_eq!(back.object_points, replacement.object_points);
        save_calibration(dir.path(), id(MAX_SCREEN_ID + 1), &sample()).unwrap_err();
    }

    #[test]
    fn a_file_edited_by_hand_loads_with_comments_and_trailing_commas() {
        let dir = tempfile::tempdir().unwrap();
        let path = save_calibration(dir.path(), id(0), &sample()).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        let fields = json.strip_suffix('}').unwrap();
        std::fs::write(&path, format!("// Measured again\n{fields},\n}}\n")).unwrap();
        assert_eq!(load_calibration(dir.path(), id(0)).unwrap(), sample());
    }

    #[test]
    fn invalid_calibrations_are_not_written_or_loaded() {
        let mut calibration = sample();
        calibration.object_points[0].x = f32::NAN;
        calibration_to_json(&calibration).unwrap_err();
        calibration = sample();
        calibration.homography = Matrix3::zeros();
        calibration_to_json(&calibration).unwrap_err();
        let invalid_json = serde_json::to_string(&calibration).unwrap();
        calibration_from_json(&invalid_json).unwrap_err();
    }

    #[test]
    fn corrections_keep_backups_and_restore_puts_one_back() {
        let dir = tempfile::tempdir().unwrap();
        let screens = dir.path();
        let original = sample();
        save_calibration(screens, id(1), &original).unwrap();
        let mut current = original.clone();
        for at in 1..=7u64 {
            let mut corrected = current.clone();
            corrected.object_points[4].x += 0.01;
            let correction = Correction {
                screen_id: id(1),
                at_unix_ms: at,
                moved: vec![MovedMarker {
                    marker: 4,
                    shift_m: [0.01, 0.0],
                }],
                previous: current.clone(),
            };
            save_correction(screens, &corrected, &correction).unwrap();
            current = corrected;
        }
        assert_eq!(load_calibration(screens, id(1)).unwrap(), current);
        let kept = corrections(screens, id(1)).unwrap();
        assert_eq!(
            kept.iter().map(|c| c.at_unix_ms).collect::<Vec<_>>(),
            [7, 6, 5, 4, 3]
        );
        assert_eq!(corrections(screens, id(2)).unwrap(), Vec::new());

        let restored = restore(screens, &kept[2]).unwrap();
        assert_eq!(load_calibration(screens, id(1)).unwrap(), kept[2].previous);
        let after = corrections(screens, id(1)).unwrap();
        assert_eq!(after[0].previous, current, "the one in use is kept");
        assert_eq!(
            after[1..].iter().map(|c| c.at_unix_ms).collect::<Vec<_>>(),
            [7, 6, 4, 3],
            "the newer ones stay"
        );

        undo_restore(screens, &restored).unwrap();
        assert_eq!(load_calibration(screens, id(1)).unwrap(), current);
        assert_eq!(corrections(screens, id(1)).unwrap(), kept);

        undo_correction(screens, &kept[2]).unwrap();
        assert_eq!(load_calibration(screens, id(1)).unwrap(), kept[2].previous);
        assert_eq!(corrections(screens, id(1)).unwrap(), kept[3..]);
    }

    proptest::proptest! {
        #[test]
        fn restoring_and_undoing_in_any_order_loses_no_calibration(
            entries in 1..=HISTORY_KEEP,
            steps in proptest::collection::vec((0..HISTORY_KEEP, proptest::bool::ANY), 1..8),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let screens = dir.path();
            let numbered = |number: usize| {
                let mut calibration = sample();
                calibration.object_points[4].x += number as f32 * 0.01;
                calibration
            };
            save_calibration(screens, id(1), &numbered(0)).unwrap();
            for at in 1..=entries {
                let correction = Correction {
                    screen_id: id(1),
                    at_unix_ms: at as u64,
                    moved: Vec::new(),
                    previous: numbered(at - 1),
                };
                save_correction(screens, &numbered(at), &correction).unwrap();
            }
            let all = || {
                let mut xs: Vec<f32> = corrections(screens, id(1))
                    .unwrap()
                    .iter()
                    .map(|c| c.previous.object_points[4].x)
                    .collect();
                xs.push(load_calibration(screens, id(1)).unwrap().object_points[4].x);
                xs.sort_by(f32::total_cmp);
                xs
            };
            let before = all();
            for (pick, undo) in steps {
                let history = corrections(screens, id(1)).unwrap();
                let picked = &history[pick % history.len()];
                let restored = restore(screens, picked).unwrap();
                let in_use = load_calibration(screens, id(1)).unwrap();
                proptest::prop_assert_eq!(&in_use, &picked.previous);
                proptest::prop_assert_eq!(all(), before.clone());
                if undo {
                    undo_restore(screens, &restored).unwrap();
                    proptest::prop_assert_eq!(corrections(screens, id(1)).unwrap(), history);
                    proptest::prop_assert_eq!(all(), before.clone());
                }
            }
        }
    }
}
