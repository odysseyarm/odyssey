//! Network core firmware of the legacy ATS Lite: the HCI bridge in `atslite-net-core`.

#![no_std]
#![no_main]

use atslite_net_core::Version;
use embassy_executor::Spawner;

/// Stamped by `build.rs`.
static VERSION: Version = Version::new(env!("ODYSSEY_COMPONENT_VERSION"));

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    atslite_net_core::run(spawner, &VERSION).await;
}
