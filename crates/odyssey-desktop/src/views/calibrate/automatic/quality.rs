//! The green/amber/red verdict on a finished measurement.
//!
//! Each independent check grades as good, fair or poor, and the verdict is
//! the worst of them. The thresholds are engineering judgment, not a
//! specification. They sit inside what the solver itself accepts, so a
//! result the solver produced is never flagged for something it cannot fix.
//!
//! | Check                 | Good           | Fair            | Poor      |
//! |-----------------------|----------------|-----------------|-----------|
//! | Plane fit RMSE        | up to 5 mm     | up to 10 mm     | above     |
//! | Marker accuracy       | 75 % of limit  | up to the limit | never     |
//! | Dots used             | 90 % and up    | 70 % and up     | below     |
//! | Size agreement        | within 2 %     | any larger gap  | never     |
//!
//! - *Plane fit RMSE* is the depth noise left after fitting the screen plane.
//!   The live preview already refuses 15 mm. 5 mm is typical of a camera at
//!   2 m on a well lit screen. It counts for one spot only.
//! - *Marker accuracy* takes its place for photos and for several spots, whose
//!   rays show where the markers and the screen's waves are. The limit is what
//!   the solver still accepts, [`max_error_m`].
//! - *Dots used* is the share of the pattern's dots that agreed with each
//!   other. A few misses from glare are normal. A large loss means the
//!   pattern was partly hidden.
//! - *Size agreement* compares the depth camera's measurement with the size
//!   the display or the tech declared. Depth scale error stays under 2 % at
//!   room distances, so a bigger gap means the display crops its picture or
//!   the declared size is wrong. Either way the result is amber, never green:
//!   it is not clear which number is right, and the tech decides.

use odyssey_autocalib::pattern::Picture;
use odyssey_autocalib::phone::max_error_m;
use odyssey_autocalib::session::Calibration;
use odyssey_autocalib::solve::{SIZE_DISAGREEMENT, SizeCheck};

use super::kind::SizeOrigin;

/// What to tell the tech when the camera and the declared size disagree: how
/// far apart they are, and why that might be.
pub(crate) fn disagreement_message(check: &SizeCheck, origin: Option<SizeOrigin>) -> String {
    let ratio = f64::midpoint(check.ratio_w, check.ratio_h);
    let percent = ((ratio - 1.0).abs() * 100.0).round();
    let how_much = if percent < 1.0 {
        "a little".to_string()
    } else {
        format!("about {percent:.0}%")
    };
    let direction = if ratio < 1.0 { "smaller" } else { "larger" };
    match origin {
        Some(SizeOrigin::Entered) => format!(
            "The camera measured the screen {how_much} {direction} than the size you entered. The size may be wrong, or the TV may be cropping the picture."
        ),
        Some(SizeOrigin::Reference) => format!(
            "The camera measured the screen {how_much} {direction} than your tape or card measurement. Your measurement is usually more accurate, especially when the camera is far away. If you're unsure, measure again."
        ),
        _ => format!(
            "The camera measured the screen {how_much} {direction} than the size the TV reports. The TV may be cropping the picture, or the reported size may be wrong."
        ),
    }
}

pub(crate) const RMSE_GOOD_M: f64 = 0.005;
pub(crate) const RMSE_FAIR_M: f64 = 0.010;
pub(crate) const DOTS_GOOD: f64 = 0.90;
pub(crate) const DOTS_FAIR: f64 = 0.70;

/// Ordered worst last, so `max` picks the overall verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Verdict {
    Good,
    Fair,
    Poor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckKind {
    Depth,
    Markers,
    Dots,
    Size,
}

impl CheckKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Depth => "Depth accuracy",
            Self::Markers => "Expected marker accuracy",
            Self::Dots => "Dots recognised",
            Self::Size => "Size agreement",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Check {
    pub kind: CheckKind,
    /// The measured value, formatted for the Details list.
    pub value: String,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Quality {
    pub verdict: Verdict,
    pub checks: Vec<Check>,
}

/// The numbers a verdict is computed from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Measures {
    pub plane_rmse_m: f64,
    /// Expected error of the least certain marker and the picture it is for, when several spots
    /// were measured.
    pub marker_error: Option<(f64, Picture)>,
    pub dots_used: usize,
    pub dots_expected: usize,
    /// The larger relative gap between the depth measurement and the declared
    /// size along either axis. Present only when a size was declared.
    pub size_disagreement: Option<f64>,
}

impl From<&Calibration> for Measures {
    fn from(done: &Calibration) -> Self {
        let r = &done.review;
        let picture = match done.calibration.surface {
            Some(_) => Picture::Projected,
            None => Picture::Flat,
        };
        Self {
            plane_rmse_m: r.plane_rmse_m,
            marker_error: r.marker_error_m.map(|error_m| (error_m, picture)),
            dots_used: r.dots_used,
            dots_expected: r.dots_expected,
            size_disagreement: r
                .size_check
                .map(|c| (c.ratio_w - 1.0).abs().max((c.ratio_h - 1.0).abs())),
        }
    }
}

/// Grades `value` against ascending limits where lower is better.
fn grade_low(value: f64, good: f64, fair: f64) -> Verdict {
    // NaN fails both comparisons and lands on Poor, which is the safe side.
    if value <= good {
        Verdict::Good
    } else if value <= fair {
        Verdict::Fair
    } else {
        Verdict::Poor
    }
}

/// Grades how far off the least certain marker may be. Never poor, because the solver gives no
/// result then.
pub(crate) fn grade_markers(error_m: f64, picture: Picture) -> Verdict {
    /// Up to this share of what the solver still accepts, a calibration is good.
    const GOOD: f64 = 0.75;
    if error_m <= GOOD * max_error_m(picture) {
        Verdict::Good
    } else {
        Verdict::Fair
    }
}

pub(crate) fn assess(m: &Measures) -> Quality {
    let dots_share = if m.dots_expected == 0 {
        0.0
    } else {
        m.dots_used as f64 / m.dots_expected as f64
    };

    let place = match m.marker_error {
        Some((error_m, picture)) => Check {
            kind: CheckKind::Markers,
            value: format!("{:.1} mm", error_m * 1000.0),
            verdict: grade_markers(error_m, picture),
        },
        None => Check {
            kind: CheckKind::Depth,
            value: format!("{:.1} mm", m.plane_rmse_m * 1000.0),
            verdict: grade_low(m.plane_rmse_m, RMSE_GOOD_M, RMSE_FAIR_M),
        },
    };
    let mut checks = vec![
        place,
        Check {
            kind: CheckKind::Dots,
            value: format!("{} of {}", m.dots_used, m.dots_expected),
            // Higher is better, so grade the shortfall.
            verdict: grade_low(1.0 - dots_share, 1.0 - DOTS_GOOD, 1.0 - DOTS_FAIR),
        },
    ];
    if let Some(gap) = m.size_disagreement {
        checks.push(Check {
            kind: CheckKind::Size,
            value: format!("{:.1} % apart", gap * 100.0),
            // Either number could be the wrong one, so a gap is a caution and
            // never a failure.
            verdict: if gap <= SIZE_DISAGREEMENT {
                Verdict::Good
            } else {
                Verdict::Fair
            },
        });
    }
    let verdict = checks
        .iter()
        .map(|c| c.verdict)
        .max()
        .unwrap_or(Verdict::Poor);
    Quality { verdict, checks }
}

impl Quality {
    /// The worst check, which the advice is about.
    pub(crate) fn weakest(&self) -> &Check {
        // `max_by_key` keeps the last of equal checks, so scan for the first
        // worst one to keep the advice stable.
        let worst = self
            .checks
            .iter()
            .map(|c| c.verdict)
            .max()
            .unwrap_or(Verdict::Good);
        self.checks
            .iter()
            .find(|c| c.verdict == worst)
            .unwrap_or(&self.checks[0])
    }

    /// What to do next, in words for the person holding the camera.
    pub(crate) fn advice(&self) -> &'static str {
        match self.verdict {
            Verdict::Good => "Select Save calibration to start using this screen.",
            Verdict::Fair => match self.weakest().kind {
                CheckKind::Depth => {
                    "For a more accurate result, select Recalibrate and hold the camera a little closer, away from reflections."
                }
                CheckKind::Markers => {
                    "For a more accurate result, select Recalibrate. Hold the camera closer to the screen, and take it farther to the sides."
                }
                CheckKind::Size => {
                    "The screen sizes don't match. Check the difference below before saving."
                }
                CheckKind::Dots => {
                    "For a more accurate result, select Recalibrate and keep the whole screen in view with less glare on it."
                }
            },
            Verdict::Poor => match self.weakest().kind {
                CheckKind::Depth => {
                    "The depth reading was too noisy. Select Recalibrate and hold the camera closer. Keep it still and out of direct sunlight and reflections."
                }
                CheckKind::Dots => {
                    "Too many dots were hidden. Select Recalibrate and keep the whole screen in view with no glare on it."
                }
                CheckKind::Markers | CheckKind::Size => {
                    "Select Recalibrate to measure the screen again."
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Measures {
        Measures {
            plane_rmse_m: 0.003,
            marker_error: None,
            dots_used: 54,
            dots_expected: 54,
            size_disagreement: None,
        }
    }

    #[test]
    fn clean_measurement_is_good() {
        assert_eq!(assess(&good()).verdict, Verdict::Good);
    }

    #[test]
    fn thresholds_are_inclusive_at_the_boundary() {
        let at = |m: Measures| assess(&m).verdict;
        assert_eq!(
            at(Measures {
                plane_rmse_m: RMSE_GOOD_M,
                ..good()
            }),
            Verdict::Good
        );
        assert_eq!(
            at(Measures {
                plane_rmse_m: RMSE_GOOD_M + 1e-6,
                ..good()
            }),
            Verdict::Fair
        );
        assert_eq!(
            at(Measures {
                plane_rmse_m: RMSE_FAIR_M,
                ..good()
            }),
            Verdict::Fair
        );
        assert_eq!(
            at(Measures {
                plane_rmse_m: RMSE_FAIR_M + 1e-6,
                ..good()
            }),
            Verdict::Poor
        );
    }

    #[test]
    fn dot_share_grades_both_ways() {
        let with = |used| {
            assess(&Measures {
                dots_used: used,
                dots_expected: 100,
                ..good()
            })
            .verdict
        };
        assert_eq!(with(100), Verdict::Good);
        assert_eq!(with(90), Verdict::Good);
        assert_eq!(with(89), Verdict::Fair);
        assert_eq!(with(70), Verdict::Fair);
        assert_eq!(with(69), Verdict::Poor);
        assert_eq!(with(0), Verdict::Poor);
    }

    #[test]
    fn the_worst_check_decides() {
        let q = assess(&Measures {
            plane_rmse_m: 0.02,
            ..good()
        });
        assert_eq!(q.verdict, Verdict::Poor);
    }

    #[test]
    fn waves_do_not_count_against_several_spots() {
        let wavy = |error_m| {
            assess(&Measures {
                plane_rmse_m: 0.02,
                marker_error: Some((error_m, Picture::Projected)),
                ..good()
            })
        };
        assert_eq!(wavy(0.004).verdict, Verdict::Good);
        assert_eq!(wavy(0.009).verdict, Verdict::Fair);
        assert_eq!(wavy(0.009).weakest().kind, CheckKind::Markers);
    }

    #[test]
    fn a_size_that_agrees_keeps_the_verdict_green() {
        let q = assess(&Measures {
            size_disagreement: Some(0.01),
            ..good()
        });
        assert_eq!(q.verdict, Verdict::Good);
        assert_eq!(q.checks.len(), 3);
        assert_eq!(assess(&good()).checks.len(), 2);
        assert_eq!(
            assess(&Measures {
                size_disagreement: Some(SIZE_DISAGREEMENT),
                ..good()
            })
            .verdict,
            Verdict::Good
        );
    }

    #[test]
    fn a_size_that_disagrees_is_amber_never_green_or_red() {
        for gap in [0.021, 0.05, 0.4] {
            let q = assess(&Measures {
                size_disagreement: Some(gap),
                ..good()
            });
            assert_eq!(q.verdict, Verdict::Fair, "{gap}");
            assert_eq!(q.weakest().kind, CheckKind::Size);
        }
    }

    #[test]
    fn degenerate_inputs_are_poor_not_a_panic() {
        assert_eq!(
            assess(&Measures {
                dots_expected: 0,
                dots_used: 0,
                ..good()
            })
            .verdict,
            Verdict::Poor
        );
        assert_eq!(
            assess(&Measures {
                plane_rmse_m: f64::NAN,
                ..good()
            })
            .verdict,
            Verdict::Poor
        );
    }
}
