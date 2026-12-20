//! Renders a 3x3 circle grid from known camera poses, calibrates from the rendered images, and
//! prints the fitted poses next to the true ones.

use std::iter::zip;

use ccalib::utils::{fill_circle, imshow_multi, stroke_circle};
use ccalib::{Flags, make_extrinsics, make_extrinsics_from_mat4};
use eros::Context as _;
use nalgebra::{Dyn, Matrix3, OMatrix, Rotation3, Translation3, U2, matrix, stack, vector};
use opencv::calib3d::{
    CALIB_CB_CLUSTERING, CALIB_CB_SYMMETRIC_GRID, CirclesGridFinderParameters, find_circles_grid,
};
use opencv::core::{
    BORDER_CONSTANT, CV_8UC1, CV_8UC3, Mat, MatTraitConst, MatTraitConstManual, MatTraitManual,
    Point2f, Ptr, ToInputArray, Vec3b, Vector,
};
use opencv::features2d::{Feature2D, SimpleBlobDetector, SimpleBlobDetector_Params};
use opencv::imgproc::{INTER_LINEAR, warp_perspective};

fn get_circle_centers(im: &impl ToInputArray) -> eros::Result<Vector<Point2f>> {
    let mut centers = Vector::<Point2f>::default();

    let mut params = SimpleBlobDetector_Params::default()?;
    params.min_threshold = 50.0;
    params.max_threshold = 150.0;
    params.min_area = 10.0;
    params.max_area = 10000.0;
    params.filter_by_area = true;
    params.filter_by_convexity = true;
    params.min_convexity = 0.87;
    params.min_circularity = 0.1;
    params.filter_by_circularity = true;
    params.min_inertia_ratio = 0.01;
    params.filter_by_inertia = true;

    let mut circle_grid_finder_params = CirclesGridFinderParameters::default()?;
    circle_grid_finder_params.grid_type =
        opencv::calib3d::CirclesGridFinderParameters_GridType::SYMMETRIC_GRID;
    let simple_blob_detector = SimpleBlobDetector::create(params)?;
    let feature2d_detector: Ptr<Feature2D> = Ptr::from(simple_blob_detector);

    let pattern_was_found = find_circles_grid(
        im,
        (3, 3).into(),
        &mut centers,
        CALIB_CB_SYMMETRIC_GRID | CALIB_CB_CLUSTERING,
        Some(&feature2d_detector),
        circle_grid_finder_params,
    )?;
    if pattern_was_found {
        Ok(centers)
    } else {
        eros::bail!("Failed to find circle grid");
    }
}

fn generate_test_image(
    circle_centers: &[(i32, i32)],
    radius: i32,
    k: Matrix3<f64>,
    e: Matrix3<f64>,
) -> opencv::Result<Mat> {
    let mut im = Mat::new_size_with_default((1000, 1000).into(), CV_8UC3, [255.0; 4].into())?;
    for cc in circle_centers {
        let ccf = (cc.0 as f64, cc.1 as f64);
        fill_circle(&mut im, ccf, radius as f64, [0.0; 4])?;
    }

    let mut cam = Mat::default();
    let mat = (k * e).transpose(); // nalgebra is column major
    let mat = Mat::new_rows_cols_with_data(3, 3, mat.as_slice())?;
    warp_perspective(
        &im,
        &mut cam,
        &mat,
        (500, 500).into(),
        INTER_LINEAR,
        BORDER_CONSTANT,
        [255.0; 4].into(),
    )?;

    Ok(cam)
}

fn overlay_circles(
    dst: &mut Mat,
    circle_centers: &[(i32, i32)],
    radius: i32,
    k: Matrix3<f64>,
    e: Matrix3<f64>,
) -> opencv::Result<()> {
    let size = dst.size()?;
    assert_eq!(size.width, 500);
    assert_eq!(size.height, 500);
    let mut im = Mat::new_size_with_default((1000, 1000).into(), CV_8UC1, [0.; 4].into())?;
    for cc in circle_centers {
        let ccf = (cc.0 as f64, cc.1 as f64);
        stroke_circle(&mut im, ccf, radius as f64, [255.; 4], 6)?;
    }

    let mut cam = Mat::default();
    let mat = (k * e).transpose(); // nalgebra is column major
    let mat = Mat::new_rows_cols_with_data(3, 3, mat.as_slice())?;
    warp_perspective(
        &im,
        &mut cam,
        &mat,
        (500, 500).into(),
        INTER_LINEAR,
        BORDER_CONSTANT,
        [0.; 4].into(),
    )?;

    let cam_data = cam.data_bytes()?;
    let dst_data = dst.data_typed_mut::<Vec3b>()?;
    for (cam_p, dst_p) in zip(cam_data, dst_data) {
        let c = *cam_p as f32 / 255.;
        dst_p.0[0] = (dst_p.0[0] as f32 * (1. - c)) as u8;
        dst_p.0[1] = (dst_p.0[1] as f32 * (1. - c)) as u8;
        dst_p.0[2] = (dst_p.0[2] as f32 * (1. - c)) as u8 + *cam_p;
    }
    Ok(())
}

fn main() -> eros::Result<()> {
    let circle_centers = [
        (140, 140),
        (500, 140),
        (860, 140),
        (140, 500),
        (500, 500),
        (860, 500),
        (140, 860),
        (500, 860),
        (860, 860),
    ];
    let radius = 128;

    let tran = Translation3::new;
    let rot = |x, y, z| Rotation3::from_scaled_axis([x, y, z].into());
    let extrinsics_raw = [
        tran(0., 0., 1000.) * rot(35f64.to_radians(), 0., 0.) * tran(-500., -500., 0.),
        tran(0., 0., 1000.) * rot(-40f64.to_radians(), 0., 0.) * tran(-500., -500., 0.),
        tran(0., 0., 1000.) * rot(0., -45f64.to_radians(), 0.) * tran(-500., -500., 0.),
        tran(0., 0., 1000.) * rot(0., 50f64.to_radians(), 0.) * tran(-500., -500., 0.),
    ];
    let extrinsics = extrinsics_raw.map(|iso| make_extrinsics_from_mat4(&iso.to_matrix()));

    let k = matrix![
        300.,   0., 250.;
          0., 300., 250.;
          0.,   0.,   1.;
    ];

    let mut imgs = vec![];
    let mut images_points: Vec<OMatrix<f64, U2, Dyn>> = vec![];
    for e in extrinsics {
        let im = generate_test_image(&circle_centers, radius, k, e)
            .context("Failed to generate calibration image")?;
        let cc = get_circle_centers(&im)
            .context("Failed to detect calibration target in generated image")?;
        images_points.push(OMatrix::<f64, U2, Dyn>::from_iterator(
            cc.len(),
            cc.into_iter().flat_map(|p| [p.x as f64, p.y as f64]),
        ));
        imgs.push(im);
    }
    imshow_multi(&imgs, "Generated").context("Failed to display generated images")?;

    let result = ccalib::calibrate(
        &circle_centers.map(|p| vector![p.0 as f64, p.1 as f64, 0.0]),
        &images_points,
        radius.into(),
        400.0,
        250.0,
        250.0,
        [0., 0., 1000.].into(),
        Flags::RADIAL_DISTORTION,
    )
    .context("Failed to calibrate synthetic camera")?;
    for (i, c) in result.extrinsics.iter().enumerate() {
        println!("e{i}: {:.6?}", c);
    }

    println!("true extrinsics:");
    for (i, e) in extrinsics_raw.into_iter().enumerate() {
        let r = e.rotation.scaled_axis();
        let t = e.translation.vector;
        let ev = stack![r; t];
        println!("e{i}: {:.6?}", ev.as_slice());
    }

    for (e, im) in result.extrinsics.iter().zip(&mut imgs) {
        let e = make_extrinsics(e.r, e.t);
        overlay_circles(im, &circle_centers, radius, k, e)
            .context("Failed to overlay calibration circles")?;
    }
    imshow_multi(&imgs, "Estimates").context("Failed to display calibration estimates")?;
    Ok(())
}
