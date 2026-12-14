# The scale board (optional, prototype)

The scale board is a prototype for finding out whether a printed board of known
size can correct the depth camera's size error. The calibration wizard does not use
it yet. So far there is the print artwork, a detector, and a probe that reports what
the board shows on real hardware. No accuracy is claimed until the probe has been
run with a real print at real distances.

## How it works

The board is a sheet with 34 black dots on it. You stand it next to the screen, where
the camera can see both. The dots are exactly 40 mm apart, so the camera can work out
how far away the sheet is from how big it looks, and compare that with what its depth
sensor says. If the two differ, the depth sensor's scale is off by that much, and the
screen's measured size can be corrected by the same amount. Nobody has to touch the
screen or line anything up by eye.

The board is optional. Calibration works without it.

## Pick a board

Start with the Letter paper board. The camera has to see each dot at least
**12 pixels across** in its color image. In the detector's synthetic tests, 8 to 12
pixels is marginal, under 8 is too small, and about 4 or less is not found at all.
The probe prints the dot size it saw and says which of these ranges it falls in. Use
the large board only if the probe says the dots on the standard board are too small
at your distance.

| File | Size | Dots | Use |
| --- | --- | --- | --- |
| `scale-board-paper-letter.pdf` | US Letter landscape | 20 mm, 40 mm pitch | quick: any office printer |
| `scale-board-paper-a4.pdf` | A4 landscape | 20 mm, 40 mm pitch | quick: any office printer |
| `scale-board-rigid.pdf` | 12 × 8.5 in | 20 mm, 40 mm pitch | best: printed on rigid board |
| `scale-board-rigid-large.pdf` | 24 × 17 in | 40 mm, **80 mm pitch** | alternate: only if the standard dots read too small. Always pass `--pitch-mm 80` (never 40) |

All four are vector PDFs at exact size, and the SVGs match them. With no arguments, the
generator writes only the Letter PDF. To regenerate the whole set, run this from the
repository root:

    cargo xtask autocalib artwork --all --out-dir crates/odyssey-autocalib/tools/artwork

The geometry is defined in `board.json` and nowhere else.

## Option A, quick: paper on foam board

1. Open the PDF in a PDF viewer (Adobe Reader, Preview, or a browser) and print it
   with these settings:
   - Scale: **Actual size** or **100%**. Do not use "Fit", "Shrink to printable area"
     or "Fit to page", because they change the size of everything.
   - Paper size: the one the file is for (Letter or A4). Orientation: landscape.
   - Color: black and white or grayscale is fine. Quality: best or high.
   - Paper: plain white matte. Glossy paper glares and washes out the dots.
2. Glue the print flat onto a piece of 3/16 in foam board cut at least as big as the
   paper. Use spray adhesive or full-sheet double-sided tape, work from the middle out,
   and roll it smooth. Avoid wet glue, which makes paper ripple.
3. Leave the board flat under a weight for an hour. A wavy or curled sheet is the most
   likely thing to spoil it.
4. [Check the scale](#check-the-scale).

Office printers and paper can be off in size by a fraction of a percent or more, which
is why the check matters.

## Option B, best: print on rigid board (foamcoreprint.com)

foamcoreprint.com's gator board printing is a direct UV print on a matte face, in
custom sizes from 4 × 4 in up to 48 × 96 in, with an online proof. Their page lists
3/16 in and 1/2 in thicknesses and says the board resists denting and bending.

1. On foamcoreprint.com, open **Gator Board Printing** and select
   **Upload Your Artwork**.
2. Upload `scale-board-rigid.pdf` (or `-large.pdf`).
3. Set a custom size of **12 × 8.5 in** (large: **24 × 17 in**) and a thickness of
   **3/16 in**. Choose one side, with no holes, grommets, or cut-outs.
4. At the proof, check that the size reads exactly as above, the dots are black on
   white, no dot is cropped, and nothing was added or scaled. The file fills the board
   with white on purpose, because their page lists a black panel color.
5. When the board arrives, [check the scale](#check-the-scale).

The author of this page has not ordered one, so their dimensional accuracy is
unverified. Do not use plain foam core, because it dents and bows.

## Showing it on a screen instead

A tablet or monitor can show the board instead of a print, and its screen is already
rigid and flat. Make a page the size of its screen, render it at the screen's exact
resolution, and show it at 1:1 with no zoom, fit, or stretch. The physical size of such a
page comes from the screen's nominal diagonal, so it is only as accurate as that
diagonal. Always [check the scale](#check-the-scale). A reflective screen with no backlight (e-ink)
needs room light on it. A screen version is not one of the official files, so keep the
settings for a particular screen in a local script.

## Check the scale

Do this once for each print. Measure the printed bar from the middle of its left end
tick to the middle of its right end tick with a steel rule or a tape measure. It should
read **200 mm** (7.87 in), or **400 mm** (15.75 in) on the large board. Write down what
you measure. If it is off, do not adjust the printer. The probe's `--pitch-mm` takes the
pitch between dots, not the bar length, so convert the measurement:

    pitch_mm = 40 × measured_bar_mm ÷ 200        (standard and paper boards)
    pitch_mm = 80 × measured_bar_mm ÷ 400        (large board)

For example, if the bar on a Letter print measures 201.4 mm, the pitch is
`40 × 201.4 ÷ 200 = 40.28`, and you run `board_probe -- --pitch-mm 40.28`. The board's
distance is proportional to the pitch, so passing 40 for that print would put the board
0.7% too far away.

## Try it

Make sure the board is still and flat in view, the whole dot grid is visible, and the
camera is connected. Then run:

    cargo run -p odyssey-autocalib --example board_probe -- --pitch-mm 40

Use `--pitch-mm 80` for the large board, or the corrected value from the scale check.
The probe grabs about 30 frames and prints the dots found, their size in pixels, the
board's distance from its apparent size, the depth sensor's distance for the same board,
the ratio, and whether the board was big enough and steady enough to trust. Try several
distances and angles and keep the numbers. Collecting that evidence is what this
prototype is for.

## What is not built

- Sizing the screen from the board. This is the intended use: standing in the screen's
  plane, the board gives a metric scale from the camera's own picture, independent of
  depth and the EDID. Today the probe only compares the board's distance with depth.
- A Setup step that uses the board in the wizard. The app has an explanation window
  (Setup, "Scale board (optional)", "About the scale board (experimental)") that lists the
  four PDFs. Each has "Open to print", which opens it in the system's PDF viewer, and
  "Save a copy…", which opens a Save As dialog. The window is information only. The PDFs
  it carries are the ones in `tools/artwork`, so regenerate the artwork and rebuild the
  app together. The tablet PNG is not in the app. It comes only from a local script.
- Correcting the calibration from the board's result.
- A characterization of how accurate the board is. So far the detector has run on one
  camera, at three distances, against a tablet showing the board, with one
  tape-measured point.
