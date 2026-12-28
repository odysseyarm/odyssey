# Tracking regression and bench evidence

The tracking regression runner replays sensor input through the production hub
tracker and scores the result. It runs the hub's own tracker, not a second
implementation. Synthetic scenes provide independently projected observations and
known truth. The limits are regression limits, not hardware accuracy
specifications.

## Run locally

From the project's development shell, run the suite or generate fixtures:

```sh
cargo run -p odyssey-hub-server --features tracking-regression --bin tracking-regression -- suite tracking-report.json
cargo run -p odyssey-hub-server --features tracking-regression --bin tracking-regression -- generate /tmp/tracking-fixtures
```

`suite` exits with a nonzero status when it finds a regression. The JSON
reports keep the metrics and observations.

CI runs the same suite and contract tests on pull requests, pushes to main or
master, manual dispatch, and a nightly schedule, and uploads its report. CI
needs the existing `ODYSSEY_CV_TOKEN` secret for the private solver dependency.

`Cargo.lock` pins the solver Git commit, so builds do not need a sibling
checkout or a manifest `rev`. The solver's own lockfile pins its shared
calibration dependency. Publish each referenced commit before CI fetches it.
Odyssey supplies its matching `odyssey-common` through the root patch.

After you build the binary, it accepts these commands:

```sh
tracking-regression replay TRACE.cbor REPORT.json
tracking-regression capture TRACE.cbor CAPTURE.cbor
tracking-regression evaluate TRACE.cbor CAPTURE.cbor REPORT.json
tracking-regression evaluate-report TRACE.cbor REPORT.json RECHECKED.json
tracking-regression import-recording SESSION.bin TEMPLATE.json TRACE.cbor
tracking-regression scenes /tmp/tracking-scenes
tracking-regression validate-scene SCENE.json
tracking-regression validate-trace TRACE.cbor
tracking-regression surface-suite surface-report.json
tracking-regression validate-asset SCENE.glb
tracking-regression relabel-scene INPUT.json OUTPUT.json --asset SCENE.glb
tracking-regression measure-camera-delay TRACE.cbor REPORT.json
tracking-regression measure-marker-noise PHYSICAL.cbor MODEL.json
tracking-regression apply-marker-noise SYNTHETIC.cbor MODEL.json SEED NOISY.cbor
tracking-regression dump FILE.cbor
```

Output files must not already exist. `capture` runs production replay and
exports the resulting capture. External backends can write captures to the same
versioned contract. `evaluate` verifies the trace name and SHA256 before
scoring. These commands do not control a motorized bench or connect to a
reference tracker.

Traces and captures are CBOR only, and generated fixtures use `.cbor`. Reports,
scenes, noise models, and recording templates are JSON only. The file extension
does not change the output encoding. Both readers reject unknown and duplicate
fields and limit input to 64 MiB. CBOR preserves f32 values exactly.

`dump` reads a CBOR trace or capture and prints JSON for inspection. That JSON
is not meant for reimport.

A capture is bound to the SHA256 of its trace's canonical CBOR encoding. For a
trace that this tool wrote, that hash equals `sha256sum` of the file.
`evaluate-report` revalidates the capture embedded in the report against the
original trace and recomputes the metrics. It never trusts the metrics in the
supplied report.

Unreleased schemas stay at version 1. When a later field changes how existing
data must be read, add a `requires` list that readers check.

The existing `odyssey-vision-tool` `record` binary records physical USB sensor
packets, and `import-recording` reuses `odyssey-playback` to read that format.
The import also takes a separate JSON template that contains `name`, `source`
(`id` and a six-byte `device_uuid`), `screens`, and `thresholds`. The template
contains no device settings, samples, scene, or truth. The settings come from
the recording.

Import preserves the template's thresholds, and an import with accuracy limits
must not silently waive the accuracy requirements. Either add independently
measured truth, or explicitly select structural-only thresholds (zero
`min_truth_matches`, null accuracy limits) and keep the `not_accuracy_checked`
status.

Legacy arrival clocks are wall-clock milliseconds, and import normalizes them
to microseconds. Equal timestamps keep their order. Backward clocks and
overflow are rejected.

## Measure the camera delay

An ATS Lite1 can't see when its camera takes a frame. The firmware takes the
time of the camera's interrupt and subtracts a constant, `OBJECT_READY_DELAY_US`
in [`object_mode.rs`](../../firmware/atslite-common/src/object_mode.rs). A wrong
constant makes the aim lead or trail a moving tracker. `measure-camera-delay`
finds the right one from a recording. It also finds how far the motion sensor is
turned against the camera.

1. Calibrate the screen and connect the tracker over USB. Then close Odyssey, so
   that the hub doesn't use the tracker, and keep the markers on.
2. Start the recorder. It starts and stops when you press Enter.

   ```sh
   cargo run -p odyssey-vision-tool --bin record -- session.bin
   ```

3. Record for 30 seconds. Stand about two picture widths from the screen and
   swing the aim across it, left and right and up and down, about once every two
   seconds. Roll the tracker too. Keep all six markers in view.
4. Write `template.json`. In place of `CALIBRATION`, put the content of the
   screen's saved `screen_0.json`.

   ```json
   {
     "name": "camera-delay",
     "source": { "id": "tracker", "device_uuid": [0, 0, 0, 0, 0, 1] },
     "screens": [{ "id": 0, "calibration": CALIBRATION }],
     "thresholds": {
       "min_availability": 0.5,
       "min_truth_matches": 0,
       "max_aim_rmse": null,
       "max_position_rmse_m": null,
       "max_jump": null,
       "max_reacquisition_us": null
     }
   }
   ```

5. Import the recording and measure:

   ```sh
   tracking-regression import-recording session.bin template.json trace.cbor
   tracking-regression measure-camera-delay trace.cbor
   ```

The command replays the recording through the hub's tracker with other frame
times and with the motion turned. It looks for the values at which the markers
are closest to where the filter expects them.

| Field | Meaning |
|---|---|
| `frames_late_ms` | How much later than they were taken the frames are stamped. Add it to the constant of the firmware that made the recording. |
| `imu_to_camera_deg` | The turn from the motion sensor to the camera, about the camera's axes to the right, down and forward. |
| `sd` | One standard deviation of the value beside it. |
| `marker_error_mrad` | RMS distance between the markers and where the filter expected them, as recorded and with the measured values. |
| `problems` | Why not to use the result. The command then exits with a nonzero status. |

A recording has too little motion if the delay is less certain than 0.3 ms or an
angle less than 0.3 degrees. A value at the edge of the search, 6 ms or 5
degrees, is a problem too, because the real one can be beyond it.

In simulation, 30 seconds of calm swings give the delay to 0.1 ms and the angles
to 0.1 degrees. The simulation has no lens error and no scale error in the motion
sensor, so expect less of a real recording. Measure three recordings before you
change the constant. They should agree within 0.3 ms.

## Software and hardware boundary

A trace contains calibration, source identity, and clock provenance, ordered raw
sensor observations, and optional independent truth. Arrival `elapsed_us` is not
the IMU's wrapping device timestamp. Preserve both. Replay has no wall-clock
sleeps: timing comes from recorded sensor data, not machine speed.

IMU inputs carry `duration_us`, the measured interval covered by their means.
The difference between report timestamps can also include missing intervals;
replay must not stretch the next report's motion across them. Generated traces
derive durations from their source timeline, while imported packets retain the
firmware duration. Traces without this required field must be regenerated.

Missing-IMU prediction uses a separate motion prior. Its noise parameters describe
unknown motion, not stationary sensor noise. Current desktop values are
uncalibrated: validate coasting and optical reacquisition with deliberately
removed IMU intervals in independent motion recordings before release. Synthetic
tests check propagation and timing contracts, not those physical parameter values.

The same evaluator accepts captured tracking outputs from another backend or a
bench run. Capture must identify the exact input trace. Never reuse labels from
one run with observations from another. A report with no independent truth cannot
certify accuracy. Comparing against previous software output is useful for change
detection, but does not turn that output into physical ground truth.

For bench sessions, keep these with the trace: device firmware and hardware
revision, calibration, clock synchronization method and uncertainty, raw inputs,
output capture, and reference-system provenance. Measure reference pose independently
using a calibrated fixture or reference tracker. Align reference and device clocks
before computing latency or motion error. A host receipt timestamp alone cannot
measure sensor-to-output latency.

For mixed hardware-in-the-loop and simulation runs, keep distinct source IDs and clock descriptions for
physical and synthetic inputs. Merge inputs on an explicitly established arrival
timebase, keep device timestamps unchanged, and record which channels were
replaced. Each replayed device must use its matching calibration. Source metadata
is not clock synchronization and does not emulate USB, BLE, or sensor electrical
behavior.

For physical IMU plus simulated optical observations on one logical unit, give
both sources the same `device_uuid` and identical settings, but distinct `id` and
`clock_basis` values. They feed one tracker. Different UUIDs keep independent
tracker state. A reset from either source resets their shared device state.

### Synthetic IMU gaps

Gap fixtures remove sensor reports during motion and check optical reacquisition.
Their IMU intervals remain tied to the measurements rather than the gap duration.
They do not simulate sensor reset, FIFO transactions, USB/BLE behavior, or
physical noise. Passing them does not establish uninterrupted coasting.

The confidence gate still applies after a gap prediction. Do not lower
uncertainty to make a continuity test pass. Calibrate the motion prior and
validate real-motion outages before rollout.

## Rendered scenes and experimental tracking models

Scene descriptions keep camera geometry and poses separate from generated
sensor observations. Renderer output can use matching scene, frame, and camera
IDs to associate images with pose and aim labels. Do not derive projection
geometry or reference truth from the tracking solver's output.

Each scene screen stores its actual `ScreenCalibration`: rotation, homography,
six ordered marker positions, and an optional measured `surface`. Marker IDs
refer to the marker order. There is no separate guessed screen size and no
duplicate marker geometry. Without a surface, the display is the `z = 0` plane
bounded by the inverse homography.

A surface is a row-major grid of physical positions (`columns`, `rows`,
`positions_m`) with uniform normalized screen UVs. Each cell splits along its
diagonal from top left to bottom right. Nonuniform spacing represents nonlinear
projector mapping, and depth variation represents waviness. Coordinates are in
physical screen meters, and the calibration rotation maps world vectors into
that frame.

The surface lives in `odyssey-common`, so the tracker, the simulator, and the
tools share one implementation. When a surface is present, the tracker
(`odyssey-cv`) maps aim by intersecting the aim ray with the surface, and
zeroing targets through the surface too. If the ray misses the surface, the
tracker falls back to the plane, which keeps off-screen aim values. The
homography stays the planar fit used for marker identification. Calibrations
without a surface use the plane.

Zero targets use the same calibrated surface as aim raycasts, including on the
hub's tracking-event path. They are not projected onto the fitted plane.

`surface-suite` replays four display cases (`calibration-plane`,
`projective-plane`, `wavy-grid`, `nonlinear-projector-grid`) through the
production tracker, with markers on the surface at their calibrated UVs and
truth derived from the mesh. All four use the default limits. A test replays
each grid case with the surface removed from the tracker's calibration. It
requires the error with the surface present to be at most half the error
without it. These are simulator numbers, not hardware accuracy. Measuring a real display's
surface is not implemented, and the desktop calibration wizard still produces
only the planar fit.

General scene assets use glTF 2.0 GLB, not an Odyssey-specific environment
schema. Blender's native exporter preserves mesh topology, UVs, materials,
transforms, and custom identity and calibration extras, and Rust's `gltf` crate
reads the same asset. The domain-specific JSON keeps the exact camera
intrinsics and distortion, sensor clocks, calibration mapping, and reference
labels. GLB and `.blend` files do not replace trace and capture identity or the
evaluator.

The image manifest binds the GLB by SHA256 and records its transform back into
Odyssey world coordinates. Blender's standard glTF Y-up export maps back as
`[x, y, z] -> [x, -z, y]`. Assets are bounded, self-contained static GLB files.
Unsupported dynamic geometry is rejected rather than scored at a guessed pose.
After you edit geometry, run `relabel-scene` to recompute the synthetic aim,
position, and visibility labels. With `--asset`, it also accounts for
occlusion by the environment mesh.

Images stay in external artifacts so that they do not bloat the sensor trace
CBOR. An image reference is not evidence that the classical tracker processed
that image.

Split training and held-out evaluation sets by scene, session, or device, not
by adjacent frames, so that near-identical images do not leak between sets.
Preserve units, coordinate transforms, exposure intervals, and label
uncertainty. Real sensor noise, saturation, blur, rolling shutter, and missed
detections need measured models before synthetic performance can support
claims about hardware accuracy.

### Blender authoring and rendering

The isolated tool shell pins Blender, the Rerun SDK, and native viewer without
adding them to production Rust dependencies:

```sh
nix build .#tracking
nix develop .#tracking
export VALIDATOR="$PWD/result/bin/tracking-regression"
"$VALIDATOR" scenes /tmp/tracking-scenes
blender -b --python-exit-code 1 --python tools/tracking_scene/blender_scene.py -- \
  --validator "$VALIDATOR" build /tmp/tracking-scenes/wavy-grid.json /tmp/wavy.blend
blender -b --python-exit-code 1 --python tools/tracking_scene/blender_scene.py -- \
  --validator "$VALIDATOR" render /tmp/wavy.blend /tmp/wavy-render
blender -b --python-exit-code 1 --python tools/tracking_scene/blender_scene.py -- \
  --validator "$VALIDATOR" export /tmp/wavy.blend /tmp/wavy-edited.json
```

Output files and render directories must be new. Edit calibrated screen
vertices and marker positions in Blender, and keep their IDs, UVs, and grid
topology. General static environment meshes go through native GLB rather than
custom primitive types. Author camera trajectories and intrinsics in the scene
JSON. Unsupported camera edits are rejected rather than silently discarded.

`odyssey-stage` (see its README) authors such scenes from displays, trackers,
and aim patterns, so you do not write the trajectory by hand. It replays the
scenes through the production tracker and takes back a display edited in
Blender.

Cameras follow OpenCV intrinsics, including skew and Brown-Conrady distortion
(k1, k2, p1, p2, k3). Blender renders an ideal pinhole view with overscan, and
then every output pixel is remapped through the inverse distortion (the same
fixed-point inversion as OpenCV `undistortPoints`). Distortion that cannot be
inverted across the image, or that needs more than 4x overscan, is rejected.

A nonzero `exposure_us` averages 16 linear-light renders across the exposure
interval, with the camera pose interpolated between authored frames. An
exposure that runs past the camera's last authored pose is rejected. Rendering
models a global shutter only, with no rolling shutter. The selfcheck compares
rendered marker centroids with an independent distorted projection, and
compares a motion streak's centroid and length with the pose at mid-exposure.
Projective planes use a tessellated inverse-homography UV approximation, while
the Rust geometric oracle keeps the exact homography.

### Sensor models

The camera module reports marker centroids, so blur, saturation, and thresholding
reach the tracker as centroid jitter and missed detections.
`measure-marker-noise` estimates both from any trace, including an imported
physical recording:

- The per-axis centroid sigma, from second differences across consecutive
  reports. Smooth motion cancels out, and white noise leaves 6 sigma².
- The dropout rate of markers that are seen in the reports on either side.

Measure a still or slowly moving recording, because fast acceleration inflates
sigma. `apply-marker-noise` adds a model to a clean synthetic trace with a
fixed seed. It accounts for the rounding already in the reports, so measuring
the result returns the model. Truth and expectations do not change, and the
provenance records the model and seed.

For rendered images, a camera's optional `sensor` sets these values:

| Field | Meaning |
|---|---|
| `blur_sigma_px` | Gaussian point spread |
| `full_well_electrons` | Full-well capacity. A rendered linear intensity of 1.0 fills the well, and brighter light saturates. |
| `read_noise_electrons` | Read noise |
| `bit_depth` | ADC bit depth |
| `seed` | Noise seed |

Renders then get Poisson shot noise, Gaussian read noise, full-well clipping,
and quantization. They are stored as linear sensor counts instead of sRGB
(`encoding: linear_sensor_counts` in the manifest, and a 16-bit PNG when the bit
depth is above 8). Noise is seeded per frame, so renders are repeatable. The
selfcheck compares the stored image with the model and checks that the
normalized noise has unit spread.

Model parameters must come from measurements of the real sensor. With guessed
values, the images are still not evidence of hardware behavior. Rolling
shutter, dark current, fixed-pattern noise, and per-pixel gain are not modeled.

### Rerun inspection

To export a trace or a scene for Rerun and open it in the viewer, run:

```sh
python3 tools/tracking_scene/rerun_export.py TRACE.cbor OUTPUT.rrd \
  --capture CAPTURE.cbor --validator "$VALIDATOR" --self-check
python3 tools/tracking_scene/rerun_export.py SCENE.json SCENE.rrd \
  --images /tmp/wavy-render/manifest.json --validator "$VALIDATOR" --self-check
rerun OUTPUT.rrd
```

The exporter shows calibrated surfaces and marker identities, camera geometry,
reference and estimated tracking, error and validity, and optional rendered
images and GLB. It validates capture identity through the Rust evaluator.
Sensor timestamps, arrival time, and scene exposure time stay distinct, and
lining them up visually does not establish clock synchronization. Rerun is not
the pass/fail oracle or the canonical recording format. Headless regression and
bench scoring do not need a viewer dependency.

## Release gate

Run deterministic regressions on every change. Keep representative real recordings,
and add each reproduced field bug as a fixture. Require absolute product limits as
well as comparisons against the shipped version, because a baseline can preserve a
bug.

Before a release reaches customers, test the supported boards and host operating
systems on a bench. Cover tracking loss and reacquisition, transport transitions,
image-mode restoration, real updates from deployed versions, recovery from an
interrupted update, and calibration retention. Roll out to internal and canary
devices before the rest of the customer fleet. Passing software tests does not
replace these hardware checks.
