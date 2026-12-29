use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};

use super::*;

const SIZE_M: [f64; 2] = [1.44, 0.81];

fn markers() -> [Point3<f64>; MARKERS] {
    [
        [0.27, -0.032, 0.004],
        [0.73, -0.045, -0.006],
        [1.16, -0.030, 0.008],
        [1.14, 0.846, -0.003],
        [0.70, 0.851, 0.010],
        [0.30, 0.842, -0.008],
    ]
    .map(Point3::from)
}

/// The farthest any marker moved, across the screen and away from the glass.
fn moved(a: &[Point3<f64>; MARKERS], b: &[Point3<f64>; MARKERS]) -> [f64; 2] {
    a.iter().fold([0.0; 2], |[across, away], a| {
        let nearest = b
            .iter()
            .min_by(|p, q| (*p - a).norm().total_cmp(&(*q - a).norm()))
            .unwrap();
        let by = nearest - a;
        [
            f64::max(across, by.x.hypot(by.y)),
            f64::max(away, by.z.abs()),
        ]
    })
}

#[test]
fn a_typed_code_gives_the_markers_back() {
    let code = encode(SIZE_M, &markers()).unwrap();
    assert_eq!(code.split(' ').count(), LENGTH / GROUP);
    assert_eq!(code.chars().filter(|c| *c != ' ').count(), LENGTH);
    let typed = code
        .to_lowercase()
        .replace(' ', "-")
        .replace('0', "o")
        .replace('1', "l");
    for text in [code, typed] {
        let [across, away] = moved(&markers(), &decode(SIZE_M, &text).unwrap());
        assert!(across < 0.0025 && away < 0.004, "{across} {away}");
    }
}

#[test]
fn rounds_little_for_any_screen_and_placement() {
    let mut rng = StdRng::seed_from_u64(1);
    for _ in 0..300 {
        let height = rng.random_range(0.15..2.5);
        let size_m = [height * rng.random_range(0.5..2.6), height];
        let band = f64::max(0.12, 0.15 * height);
        // Usually in line with each other, sometimes anywhere around the screen.
        let tidy = rng.random_bool(0.7);
        let sides = if rng.random_bool(0.5) { [0, 1] } else { [2, 3] };
        let (gap, room) = if tidy {
            (rng.random_range(0.0..band - 0.03), 0.015)
        } else {
            (0.0, band)
        };
        let depth = if tidy { 0.011 } else { 0.06 };
        let markers: [Point3<f64>; MARKERS] = std::array::from_fn(|i| {
            let side = if tidy {
                sides[i / 3]
            } else {
                rng.random_range(0..4)
            };
            let out = gap + rng.random_range(0.0..room);
            let along = rng.random_range(0.0..1.0);
            let [w, h] = size_m;
            let [x, y] = [
                [along * w, -out],
                [along * w, h + out],
                [-out, along * h],
                [w + out, along * h],
            ][side];
            Point3::new(x, y, rng.random_range(-depth..depth))
        });
        let code = encode(size_m, &markers).unwrap();
        let [across, away] = moved(&markers, &decode(size_m, &code).unwrap());
        let (most_across, most_away) = if tidy { (0.004, 0.007) } else { (0.02, 0.026) };
        assert!(
            across < most_across && away < most_away,
            "{size_m:?} {tidy} {across} {away}"
        );
    }
}

#[test]
fn every_number_is_one_arrangement() {
    let boxes = 9;
    let total = choose(u128::from(boxes) + 5, MARKERS);
    let mut last = None;
    for number in 0..total {
        let cells = unrank(number, boxes);
        assert!(cells.is_sorted() && cells[5] < boxes);
        assert_eq!(rank(cells), number);
        assert_ne!(last.replace(cells), Some(cells));
    }
}

#[test]
fn notices_every_wrong_or_swapped_character() {
    let code: Vec<char> = encode(SIZE_M, &markers())
        .unwrap()
        .chars()
        .filter(|c| *c != ' ')
        .collect();
    for i in 0..code.len() {
        for other in ALPHABET.map(char::from) {
            let mut typed = code.clone();
            typed[i] = other;
            if typed != code {
                decode(SIZE_M, &String::from_iter(typed)).unwrap_err();
            }
        }
        if i > 0 && code[i] != code[i - 1] {
            let mut typed = code.clone();
            typed.swap(i - 1, i);
            decode(SIZE_M, &String::from_iter(typed)).unwrap_err();
        }
    }
}

#[test]
fn says_what_is_wrong_with_a_code() {
    let code = encode(SIZE_M, &markers()).unwrap();
    assert_eq!(decode(SIZE_M, ""), Err(CodeError::Length(0)));
    let short = &code[..code.len() - 1];
    assert_eq!(decode(SIZE_M, short), Err(CodeError::Length(LENGTH - 1)));
    let odd = code.replacen(' ', "?", 1);
    assert_eq!(decode(SIZE_M, &odd), Err(CodeError::Character('?')));
    // For a screen of another size.
    assert_eq!(decode([1.44, 0.82], &code), Err(CodeError::Mismatch));
    // No code starts like this.
    let typo = format!("Z{}", &code[1..]);
    assert_eq!(decode(SIZE_M, &typo), Err(CodeError::Mismatch));
    let mut far = markers();
    far[2].x = 3.0;
    assert_eq!(encode(SIZE_M, &far), None);
}

#[test]
fn the_format_stays_the_same() {
    // The website's page and Desktop only fit together with the same format. If this has to change,
    // `invite::VERSION` has to change too.
    let code = encode(SIZE_M, &markers()).unwrap();
    assert_eq!(code, "2NTXB 2PFM6 42VFG Q29TM");
}
