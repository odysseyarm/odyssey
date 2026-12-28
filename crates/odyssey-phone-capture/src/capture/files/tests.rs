use image::ImageEncoder as _;
use image::codecs::jpeg::JpegEncoder;

use super::super::tests::{
    MARKERS, assert_near_the_markers, image as image_from, photo, photo_of, screen,
};
use super::*;

/// Writes `files` to a new folder and returns their paths.
pub(crate) fn save(files: &[(&str, Vec<u8>)]) -> (tempfile::TempDir, Vec<PathBuf>) {
    let folder = tempfile::tempdir().expect("a folder for the photos");
    let paths = files.iter().map(|(name, data)| {
        let path = folder.path().join(name);
        std::fs::write(&path, data).expect("the photo can be written");
        path
    });
    let paths = paths.collect();
    (folder, paths)
}

fn add(capture: &mut Capture, files: &[(&str, Vec<u8>)]) -> Checked {
    let (_folder, paths) = save(files);
    capture.add_files(&paths)
}

/// Each place with a photo, and what is wrong with it.
fn problems(checked: &Checked) -> Vec<(Place, &str)> {
    let photos = checked.photos.iter();
    photos
        .map(|report| (report.place, report.problem.as_deref().unwrap_or_default()))
        .collect()
}

#[test]
fn the_photos_show_where_they_were_taken() {
    let mut capture = Capture::new(screen());
    let files = [
        ("1.jpg", photo(35.0)),
        ("2.jpg", photo(-35.0)),
        ("3.JPG", photo(4.0)),
        ("4.jpg", photo(-31.0)),
    ];
    let checked = add(&mut capture, &files);
    assert_eq!(checked.unusable, []);
    let good = [(Place::Left, ""), (Place::Middle, ""), (Place::Right, "")];
    assert_eq!(problems(&checked), good);
    assert_near_the_markers(&checked.solved.expect("the photos fit together"));
    let further = [Place::Left, Place::Middle, Place::Right].map(|place| {
        let (_, good) = capture.photos[place as usize].as_ref().unwrap();
        good.as_ref().unwrap().more.len()
    });
    assert_eq!(further, [1, 0, 0]);
    // A page from this computer can show them too.
    assert!(capture.jpeg(Place::Left).is_some());
}

#[test]
fn photos_can_come_one_after_the_other() {
    let mut capture = Capture::new(screen());
    let checked = add(
        &mut capture,
        &[("1.jpg", photo(0.0)), ("2.jpg", photo(35.0))],
    );
    assert_eq!(
        problems(&checked),
        [(Place::Middle, ""), (Place::Right, "")]
    );
    assert!(checked.solved.is_none());
    // The middle is there already, so this one was meant for the left.
    let checked = add(&mut capture, &[("3.jpg", photo(-10.0))]);
    let (place, problem) = problems(&checked)[0];
    assert_eq!(place, Place::Left);
    assert!(problem.contains("farther to the left"), "{problem}");
    assert!(checked.solved.is_none());
    let checked = add(&mut capture, &[("4.jpg", photo(-35.0))]);
    assert!(checked.solved.is_some());
}

#[test]
fn says_which_photos_are_too_close_to_the_middle() {
    let mut capture = Capture::new(screen());
    let files = [
        ("1.jpg", photo(-10.0)),
        ("2.jpg", photo(1.0)),
        ("3.jpg", photo(10.0)),
    ];
    let checked = add(&mut capture, &files);
    assert!(checked.solved.is_none());
    let [(_, left), (Place::Middle, ""), (_, right)] = problems(&checked)[..] else {
        panic!("{:?}", checked.photos);
    };
    assert!(left.contains("farther to the left"), "{left}");
    assert!(right.contains("farther to the right"), "{right}");
}

#[test]
fn files_that_are_no_photos_change_nothing() {
    let mut capture = Capture::new(screen());
    add(&mut capture, &[("1.jpg", photo(0.0))]);
    let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".to_vec();
    let mut blank = Vec::new();
    JpegEncoder::new(&mut blank)
        .encode_image(&RgbImage::new(640, 480))
        .unwrap();
    let (folder, mut paths) = save(&[
        ("a.HEIC", heic.clone()),
        ("b.HEIC", heic),
        ("c.txt", b"hello".to_vec()),
        ("d.jpg", vec![0xff, 0xd8, 0xff, 0xe0]),
        ("e.jpg", blank),
    ]);
    paths.push(folder.path().join("gone.jpg"));
    let checked = capture.add_files(&paths);
    assert!(checked.solved.is_none());
    assert_eq!(problems(&checked), [(Place::Middle, "")]);
    let reasons: Vec<(String, &str)> = checked
        .unusable
        .iter()
        .map(|files| (files.names.join(" "), files.problem.as_str()))
        .collect();
    assert_eq!(reasons[0], ("a.HEIC b.HEIC".to_owned(), HEIC));
    assert_eq!(reasons[1], ("c.txt".to_owned(), NO_PHOTO));
    assert_eq!(reasons[2], ("d.jpg gone.jpg".to_owned(), UNREADABLE));
    assert!(reasons[3].0 == "e.jpg" && reasons[3].1.contains("find the dots"));
    assert_eq!(reasons.len(), 4);

    let many = vec![paths[0].clone(); MAX_FILES + 1];
    let checked = capture.add_files(&many);
    assert_eq!(checked.unusable.len(), 1);
    assert!(checked.unusable[0].problem.contains("up to 12 photos"));
}

#[test]
fn a_person_can_choose_the_markers_here() {
    let mut markers = MARKERS.to_vec();
    // In the row below the screen, between the first and the second marker from the left.
    markers.push([0.45, 0.845]);
    let files = [("1.jpg", -35.0), ("2.jpg", 0.0), ("3.jpg", 35.0)]
        .map(|(name, side)| (name, photo_of(side, &markers, 1.0)));
    let mut capture = Capture::new(screen());
    let checked = add(&mut capture, &files);
    assert!(checked.solved.is_none());
    let lights = checked.lights.expect("three good photos");
    assert!(lights.choose && lights.chosen.is_empty());
    assert_eq!(lights.places.len(), 7);
    let problem = checked.problem.expect("one light too many");
    assert!(problem.contains("Choose the six markers"), "{problem}");

    // Six that don't work together leave the choice open.
    let checked = capture.choose_here([0, 1, 2, 3, 5, 5]);
    assert!(checked.solved.is_none() && checked.problem.is_some());
    assert!(checked.lights.expect("still asks").choose);

    let checked = capture.choose_here([0, 1, 2, 3, 5, 6]);
    assert_near_the_markers(&checked.solved.expect("these are the markers"));
    assert_eq!(checked.problem, None);
    let lights = checked.lights.expect("to correct the choice");
    assert!(!lights.choose);
    assert_eq!(lights.chosen, [0, 1, 2, 3, 5, 6]);
}

#[test]
fn says_that_markers_are_missing_without_mentioning_circles() {
    // One marker is off, and another reflection in each photo makes up for it.
    let files = [
        ("1.jpg", -35.0, 0.5),
        ("2.jpg", 0.0, 0.9),
        ("3.jpg", 35.0, 1.3),
    ]
    .map(|(name, side, x)| {
        let mut shown = MARKERS.to_vec();
        shown[2] = [x, -0.04];
        (name, photo_of(side, &shown, 1.0))
    });
    let checked = add(&mut Capture::new(screen()), &files);
    assert!(checked.solved.is_none() && checked.lights.is_none());
    let problem = checked.problem.expect("only five stay in place");
    assert!(problem.contains("turned on"), "{problem}");
}

/// Exif data that says how to turn a photo.
fn exif(orientation: u8) -> Vec<u8> {
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
    exif
}

#[test]
fn turns_a_photo_upright() {
    let image = image_from(0.0);
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 92);
    encoder.set_exif_metadata(exif(6)).unwrap();
    // The way the sensor of a phone that is held upright saw it.
    encoder.encode_image(&imageops::rotate270(&image)).unwrap();
    let upright = decode(&jpeg).unwrap();
    assert_eq!(upright.dimensions(), image.dimensions());
    let capture = Capture::new(screen());
    let [top_left, _, bottom_right, _] = capture.read(&upright).unwrap().screen.quad_px;
    assert!(top_left.x < bottom_right.x && top_left.y < bottom_right.y);
}

#[test]
fn makes_a_large_photo_smaller() {
    let mut jpeg = Vec::new();
    JpegEncoder::new(&mut jpeg)
        .encode_image(&RgbImage::new(4000, 1000))
        .unwrap();
    assert_eq!(decode(&jpeg).unwrap().dimensions(), (3200, 800));
}
