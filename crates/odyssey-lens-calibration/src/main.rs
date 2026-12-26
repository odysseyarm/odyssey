//! Finds calibration targets in picture files and calibrates a camera from them.
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "command-line tool: stdout/stderr is its interface"
)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::{Args, Parser, Subcommand, ValueEnum};
use eros::Context as _;
use odyssey_lens_calibration::{
    Pattern, Sensor, Target, detect, load_image, save_image, solve_mono, straighten,
};

#[derive(Parser)]
#[command(about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print where each corner or circle is, one `file x y` line each
    Find {
        #[command(flatten)]
        target: TargetArgs,
        #[arg(required = true)]
        pictures: Vec<PathBuf>,
    },
    /// Calibrate a camera from at least three pictures and print the result as JSON
    Solve {
        #[command(flatten)]
        target: TargetArgs,
        #[arg(long, value_enum)]
        sensor: SensorArg,
        /// Also save the pictures without their lens distortion in this folder
        #[arg(long, value_name = "FOLDER")]
        straighten: Option<PathBuf>,
        #[arg(required = true)]
        pictures: Vec<PathBuf>,
    },
}

#[derive(Args)]
struct TargetArgs {
    #[arg(long, value_enum, default_value = "chessboard")]
    pattern: PatternArg,
    /// Rows of inner corners or circles
    #[arg(long)]
    rows: u16,
    /// Columns of inner corners or circles
    #[arg(long)]
    cols: u16,
    /// Side of a square, or distance between neighboring circles, in millimeters
    #[arg(long, value_name = "MM", default_value_t = 25.0)]
    pitch: f64,
    /// Diameter of the circles in millimeters
    #[arg(long, value_name = "MM", default_value_t = 20.0)]
    circle: f64,
}

#[derive(Clone, Copy, ValueEnum)]
enum PatternArg {
    Chessboard,
    Circles,
    AsymmetricCircles,
}

#[derive(Clone, Copy, ValueEnum)]
enum SensorArg {
    /// PAJ7025, near field
    PajNf,
    /// PAJ7025, wide field
    PajWf,
    /// PAG7665QN of an ATS Lite1
    Pag,
}

impl From<SensorArg> for Sensor {
    fn from(sensor: SensorArg) -> Self {
        match sensor {
            SensorArg::PajNf => Self::Paj7025NearField,
            SensorArg::PajWf => Self::Paj7025WideField,
            SensorArg::Pag => Self::Pag7665,
        }
    }
}

impl From<TargetArgs> for Target {
    fn from(args: TargetArgs) -> Self {
        Self {
            pattern: match args.pattern {
                PatternArg::Chessboard => Pattern::Chessboard,
                PatternArg::Circles => Pattern::SymmetricCircles,
                PatternArg::AsymmetricCircles => Pattern::AsymmetricCircles,
            },
            rows: args.rows,
            cols: args.cols,
            pitch_mm: args.pitch,
            circle_mm: args.circle,
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#?}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> eros::Result<()> {
    match cli.command {
        Command::Find { target, pictures } => {
            let target = target.into();
            for path in pictures {
                let (width, height, pixels) = load(&path)?;
                match detect(&pixels, (width, height), &target)? {
                    Some(found) => {
                        for [x, y] in found.image {
                            println!("{} {x:.3} {y:.3}", path.display());
                        }
                    }
                    None => eprintln!("{}: no complete target", path.display()),
                }
            }
        }
        Command::Solve {
            target,
            sensor,
            straighten: folder,
            pictures,
        } => {
            let target = target.into();
            let loaded = pictures
                .iter()
                .map(|path| load(path))
                .collect::<eros::Result<Vec<_>>>()?;
            let sensor = Sensor::from(sensor);
            let resolution = sensor.resolution();
            let mut views = Vec::new();
            for (path, (width, height, pixels)) in pictures.iter().zip(&loaded) {
                if (*width, *height) != resolution {
                    eros::bail!(
                        "{} has {width}×{height} pixels, but a {} takes {}×{}",
                        path.display(),
                        sensor.label(),
                        resolution.0,
                        resolution.1
                    );
                }
                match detect(pixels, resolution, &target)? {
                    Some(found) => views.push(found),
                    None => eprintln!("{}: no complete target, skipped", path.display()),
                }
            }
            let result = solve_mono(&views, &target, sensor, &AtomicBool::new(false))?;
            println!("{}", result.json((1.0, 1.0), &target)?);
            if let Some(folder) = folder {
                let camera = result.camera();
                std::fs::create_dir_all(&folder)
                    .with_context(|| format!("Unable to create {}", folder.display()))?;
                for (path, (width, height, pixels)) in pictures.iter().zip(&loaded) {
                    let name = path.file_name().unwrap_or(path.as_os_str());
                    let picture = straighten(pixels, resolution, &camera)?;
                    save_image(&folder.join(name), *width, *height, &picture)?;
                }
            }
        }
    }
    Ok(())
}

fn load(path: &Path) -> eros::Result<(u16, u16, Vec<u8>)> {
    Ok(load_image(path).with_context(|| format!("Unable to read {}", path.display()))?)
}
