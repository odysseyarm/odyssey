use super::*;

const fn held(beta_deg: f64, gamma_deg: f64) -> Held {
    Held {
        beta_deg,
        gamma_deg,
    }
}

/// Down for a screen that leans forward and has its right side lower, in degrees.
pub(in crate::phone) fn leaning(forward: f64, right: f64) -> Vector3<f64> {
    let (forward, right) = (forward.to_radians(), right.to_radians());
    Vector3::new(right.tan(), 1.0, -forward.tan()).normalize()
}

/// The angles a browser reports when `down` is down for the back camera of a phone whose picture
/// is turned by `quarters` against it.
pub(in crate::phone) fn reported(down: Vector3<f64>, quarters: f64) -> Held {
    let turn =
        Rotation3::from_axis_angle(&Vector3::z_axis(), quarters * std::f64::consts::FRAC_PI_2);
    let down = turn.inverse() * down;
    // The spec keeps gamma within a quarter turn, and lets beta go all the way around.
    let gamma = (down.x / down.z).atan();
    let beta = down.y.atan2(down.z / gamma.cos());
    held(beta.to_degrees(), gamma.to_degrees())
}

#[test]
fn the_angles_mean_what_the_spec_says() {
    for (name, held, down) in [
        ("on a table", held(0.0, 0.0), Vector3::z()),
        ("upright", held(90.0, 0.0), Vector3::y()),
        ("upside down", held(-90.0, 0.0), -Vector3::y()),
        ("on its left side", held(0.0, -90.0), -Vector3::x()),
        ("on its right side", held(0.0, 90.0), Vector3::x()),
    ] {
        assert!((held.down() - down).norm() < 1e-9, "{name}");
    }
}

#[test]
fn photos_from_a_phone_held_any_way_tell_how_the_screen_leans() {
    for (forward, right) in [(0.0, 0.0), (8.0, 0.0), (-5.0, 3.0), (25.0, -4.0)] {
        let expected = leaning(forward, right);
        for quarters in [0.0, 1.0, 2.0, 3.0] {
            let photos =
                [(-35.0, 4.0), (0.0, -6.0), (35.0, 9.0)].map(|(side, pitch): (f64, f64)| {
                    let to_camera =
                        Rotation3::from_euler_angles(pitch.to_radians(), side.to_radians(), 0.1);
                    (to_camera, reported(to_camera * expected, quarters))
                });
            let found = down(photos.into_iter()).unwrap();
            assert!(
                (found - expected).norm() < 1e-9,
                "{forward} {right} {quarters}: {found}"
            );
        }
    }
}

#[test]
fn readings_that_make_no_sense_do_not_count() {
    let level = Rotation3::identity();
    let photos = |all: &[Held]| down(all.iter().map(|held| (level, *held)));
    assert_eq!(photos(&[]), None);
    assert!(photos(&[held(90.0, 0.0), held(93.0, 0.0)]).is_some());
    assert_eq!(photos(&[held(90.0, 0.0), held(102.0, 0.0)]), None);
    assert_eq!(photos(&[held(40.0, 0.0)]), None);
    assert_eq!(photos(&[held(90.0, 0.0), held(f64::NAN, 0.0)]), None);
    assert!(!can_be_down(&Vector3::zeros()) && !can_be_down(&-Vector3::y()));
}

#[test]
fn upright_takes_down_to_the_screens_down() {
    for (forward, right) in [(0.0, 0.0), (10.0, 0.0), (-3.0, 6.0)] {
        let down = leaning(forward, right);
        let rotation = upright(&down);
        assert!((rotation * Vector3::y() - down).norm() < 1e-12);
        // It turns the screen no more than gravity asks for.
        assert!((rotation * Vector3::x()).z.abs() < 1e-12);
    }
}
