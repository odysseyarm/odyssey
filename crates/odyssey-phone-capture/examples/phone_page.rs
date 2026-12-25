//! Serves the phone page without Desktop, to try it with a real phone.
//!
//! ```text
//! cargo run --release -p odyssey-phone-capture --example phone_page -- 192.168.1.20 1.44 0.81
//! ```
//!
//! The arguments are this computer's address on the local network and the width and height of
//! the picture in meters. Show the pattern full screen first, then open the printed address on
//! the phone.

#![expect(
    clippy::print_stdout,
    reason = "a command-line tool whose output is its report"
)]

use std::net::Ipv4Addr;

use odyssey_autocalib::pattern::Pattern;
use odyssey_phone_capture::{Event, Screen, run};
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [ip, width, height] = arguments.as_slice() else {
        return Err("give the computer's address and the picture's width and height".into());
    };
    let (ip, size_m): (Ipv4Addr, [f64; 2]) = (ip.parse()?, [width.parse()?, height.parse()?]);
    let screen = Screen {
        size_m,
        pattern: Pattern::with_code(size_m[0] / size_m[1]),
        whole_picture: true,
    };
    let (events, mut received) = mpsc::channel(16);
    let server = tokio::spawn(run(vec![ip], screen, events));
    while let Some(event) = received.recv().await {
        match event {
            Event::Ready { url, local_urls } => println!("open {url}\nor {local_urls:?}"),
            Event::Opened => println!("a phone opened the page"),
            Event::Photo(report) => println!("{report:?}"),
            Event::Refused(problem) => println!("no calibration: {problem}"),
            Event::Solved(solved) => {
                if let Some(accuracy) = solved.accuracy {
                    let error_mm = accuracy.error_m * 1e3;
                    println!("solved, the least certain marker is good to {error_mm:.1} mm");
                }
                for m in &solved.markers_m {
                    let [x, y, z] = [m.x, m.y, m.z].map(|v| v * 1e3);
                    println!("  {x:.1} {y:.1} {z:.1} mm");
                }
            }
        }
    }
    server.await??;
    Ok(())
}
