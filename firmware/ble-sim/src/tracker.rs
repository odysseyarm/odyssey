//! The tracker: `tracker_link` with stand-ins for what the board supplies, which are the stored
//! bonds and a person who starts pairing over USB. Its commands go through
//! [`netcore`](crate::netcore).

use std::cell::RefCell;

use embassy_futures::select::{Either3, select3};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use odyssey_protocol::control::MAX_BONDS;
use tracker_link::pairing::{Opened, Requester};
use tracker_link::peripheral::{self, Board, BondsFull, HostBonds};
use trouble_host::prelude::BondInformation;

use crate::bsim::unix::UnixTransport;
use crate::netcore::Link;
use crate::steps::{LEAD, PATIENCE, SHARED_KEY_SECS, STEPS, Side, Step, shared_key};
use crate::{DONGLE_ADDRESS, TRACKER_SERIAL, controller};

/// How long device control waits before it answers a request to start pairing.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// Stands in for the settings.
#[derive(Default)]
struct Settings(RefCell<Vec<BondInformation>>);

impl Board for Settings {
    fn bonds(&self) -> HostBonds {
        self.0.borrow().iter().cloned().collect()
    }

    fn store_bond(&self, bond: &BondInformation) -> Result<(), BondsFull> {
        let mut bonds = self.0.borrow_mut();
        bonds.retain(|stored| !stored.identity.match_identity(&bond.identity));
        if bonds.len() == MAX_BONDS {
            return Err(BondsFull);
        }
        bonds.push(bond.clone());
        Ok(())
    }

    fn learn_bond_address(&self, _: &BondInformation) {}

    fn started(&self) {
        log::info!("[tracker] started");
    }

    fn netcore_answered(&self, version: &str) {
        log::info!("[tracker] network core {version}");
    }

    fn connection_changed(&self) {
        log::info!("[tracker] connected: {}", peripheral::is_connected());
    }
}

pub(crate) async fn run(transport: &UnixTransport) {
    let settings = Settings::default();
    let link = Link::new();
    let ble = peripheral::run(
        link.controller(),
        [1; 32],
        TRACKER_SERIAL,
        "ATS USB",
        b"ATS",
        &settings,
    );
    let controller = controller(transport);
    match select3(ble, link.run(&controller), person(&settings)).await {
        Either3::First(()) => log::error!("[tracker] FAIL: Bluetooth stopped"),
        Either3::Second(error) => log::error!("[tracker] FAIL: network core: {error:?}"),
        Either3::Third(Err(error)) => log::error!("[tracker] FAIL: {error}"),
        Either3::Third(Ok(())) => log::info!("[tracker] PASS"),
    }
}

async fn person(settings: &Settings) -> Result<(), String> {
    for step in &STEPS {
        if step.forgets == Some(Side::Tracker) {
            Timer::at(Instant::from_secs(step.secs) - LEAD * 2).await;
            settings.0.borrow_mut().clear();
            peripheral::request_disconnect();
        }
        Timer::at(Instant::from_secs(step.secs)).await;
        pair(step, settings)
            .await
            .map_err(|problem| format!("{}: {problem}", step.name))?;
        log::info!("[tracker] {}: done", step.name);
    }
    take_shared_key(settings)
        .await
        .map_err(|problem| format!("a key from USB: {problem}"))?;
    log::info!("[tracker] a key from USB: done");
    Ok(())
}

/// Stores the key as device control does, and waits until the dongle is connected with it.
async fn take_shared_key(settings: &Settings) -> Result<(), String> {
    Timer::at(Instant::from_secs(SHARED_KEY_SECS) - LEAD).await;
    settings.0.borrow_mut().clear();
    peripheral::request_disconnect();
    Timer::at(Instant::from_secs(SHARED_KEY_SECS)).await;
    require(!peripheral::is_connected(), "is still connected")?;
    let start = Instant::now();
    let bond = marker_link::bond_information(&shared_key(DONGLE_ADDRESS));
    settings.0.borrow_mut().push(bond);
    peripheral::reload_bonds();
    while !peripheral::is_connected() {
        require(start.elapsed() < PATIENCE, "is not connected")?;
        Timer::after_millis(10).await;
    }
    log::info!(
        "[tracker] connected after {} ms",
        start.elapsed().as_millis()
    );
    require(!peripheral::is_pairing_active(), "pairs")?;
    require(settings.0.borrow().len() == 1, "has not exactly one bond")
}

/// Starts pairing as device control does, and waits until the dongle is connected.
async fn pair(step: &Step, settings: &Settings) -> Result<(), String> {
    let start = Instant::now();
    if step.name != STEPS[0].name && step.forgets != Some(Side::Tracker) {
        require(peripheral::is_connected(), "was not connected before")?;
    }
    let usb = Requester::Usb { generation: 0 };
    let opened = peripheral::open_pairing(usb, start + PATIENCE, false);
    require(opened == Opened::New, "was pairing before")?;
    let visible = with_timeout(ANSWER_TIMEOUT, peripheral::pairing_visible()).await;
    require(visible.is_ok(), "did not become visible")?;
    log::info!(
        "[tracker] {}: visible after {} ms",
        step.name,
        start.elapsed().as_millis()
    );
    let end = peripheral::pairing_ended().await;
    peripheral::leave_pairing(&end);
    end.result.map_err(|error| format!("{error:?}"))?;
    while !peripheral::is_connected() {
        require(start.elapsed() < PATIENCE, "is not connected")?;
        Timer::after_millis(10).await;
    }
    require(!peripheral::is_pairing_active(), "still pairs")?;
    require(settings.0.borrow().len() == 1, "has not exactly one bond")
}

fn require(holds: bool, problem: &str) -> Result<(), String> {
    if holds { Ok(()) } else { Err(problem.into()) }
}
