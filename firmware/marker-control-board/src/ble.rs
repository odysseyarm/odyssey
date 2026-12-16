//! BLE peripheral of the marker board: advertising and owner pairing, demand and mode
//! characteristics, and OTA control and data.
//!
//! The hub sends OTA control requests with write-with-response and reads status from the OTA
//! characteristic. It sends Data requests with write-without-response and receives status
//! notifications. [`session`] feeds each request to a `better_ota::Receiver` whose `Slots`
//! backend is [`MarkerSlots`]. A commit is delegated to the task in `main.rs`, which marks the
//! image for embassy-boot; reset comes after the write response. `firmware/better-ota/src/lib.rs`
//! describes the whole flow.
//!
//! Only the bonded owner may touch OTA control or data: reads and writes need an encrypted link
//! and an owner check, like demand and mode writes. Data writes omit the ATT response; each
//! accepted Data command reports the current OTA status by notification. Any connection can write
//! one framed `v1` Hello request and read the matching framed response before pairing for updates.
//! While an update is staged or in flight [`crate::OTA_ACTIVE`] keeps marker outputs off.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use better_ota::{Action, Receiver, Slots, Staged};
use embassy_embedded_hal::flash::partition::Partition;
use embassy_futures::select::{Either, select};
use embassy_nrf::gpio::Input;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};
use firmware_image::Component;
use marker_control_board::security::{BondStore, Enrollment, OwnerAddressKind, OwnerBond};
use marker_control_board::{ButtonAction, Led, OutputState, PowerButton, valid_vectors};
use nrf_sdc::mpsl;
use odyssey_protocol::marker_control::{
    DEMAND_UUID, HELLO_UUID, MODE_UUID, Mode, OTA_UUID, SERVICE_UUID, WriteError, max_ota_frame,
    parse_demand,
};
use odyssey_protocol::ota::{Code, Image, Request, STATUS_LEN, Status};
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::rpc::{HELLO_KEY, marker_host_hello as host_hello};
use odyssey_protocol::v1::{
    Capabilities, DeviceKind, Hello, HostHello, MAX_MESSAGE, MAX_OTA_FRAME, UnitMsg,
};
use trouble_host::att::{AttClient, AttCmd, AttReq};
use trouble_host::prelude::{
    AdStructure, AddrKind, Address, Advertisement, AttErrorCode, BR_EDR_NOT_SUPPORTED, BdAddr,
    BleHostError, BondInformation, Controller, DefaultPacketPool, Error, GapConfig, GattConnection,
    GattConnectionEvent, GattEvent, HostResources, Identity, IdentityResolvingKey, IoCapabilities,
    LE_GENERAL_DISCOVERABLE, LongTermKey, Peripheral, PeripheralConfig, SecurityLevel, appearance,
    gatt_server, gatt_service,
};

use crate::hardware::{Markers, reset_safe};

include!(concat!(env!("OUT_DIR"), "/layout.rs"));

static STATE: Mutex<CriticalSectionRawMutex, RefCell<OutputState>> =
    Mutex::new(RefCell::new(OutputState::new()));
pub(crate) static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static ENROLLMENT: Mutex<CriticalSectionRawMutex, RefCell<Enrollment>> =
    Mutex::new(RefCell::new(Enrollment::new()));
static ENROLLMENT_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// A bond clear was requested. The flag survives a wakeup consumed by a task that is not the
/// host loop; the signal ends the advertise/session wait.
static CLEAR_BONDS: AtomicBool = AtomicBool::new(false);
static CLEAR_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static BONDS_CLEARED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Colour the button task forces over the normal status: the clear warning and confirmation.
static LED_OVERRIDE: Mutex<CriticalSectionRawMutex, RefCell<Option<Led>>> =
    Mutex::new(RefCell::new(None));
/// Confirmation flashes after a clear.
const CLEAR_FLASHES: u32 = 4;
const CLEAR_FLASH_MS: u64 = 150;

fn set_led_override(led: Option<Led>) {
    let changed = LED_OVERRIDE.lock(|cell| cell.replace(led) != led);
    if changed {
        CHANGED.signal(());
    }
}

fn enrollment_active() -> bool {
    ENROLLMENT.lock(|window| window.borrow().active(Instant::now().as_millis()))
}

fn close_enrollment() {
    ENROLLMENT.lock(|window| window.borrow_mut().close());
    ENROLLMENT_CHANGED.signal(());
    CHANGED.signal(());
}

fn enrollment_deadline(now: u64) -> Option<u64> {
    ENROLLMENT.lock(|window| {
        window
            .borrow()
            .deadline()
            .filter(|deadline| now < *deadline)
    })
}

fn stored_bond(bond: &BondInformation) -> Option<OwnerBond> {
    if !bond.is_bonded || !bond.security_level.encrypted() {
        return None;
    }
    Some(OwnerBond {
        address: bond.identity.addr.addr.raw().try_into().ok()?,
        address_kind: Some(if bond.identity.addr.kind.as_raw() & 1 == 0 {
            OwnerAddressKind::Public
        } else {
            OwnerAddressKind::Random
        }),
        ltk: bond.ltk.to_le_bytes(),
        irk: bond.identity.irk.map(|irk| irk.to_le_bytes()),
        security_level: match bond.security_level {
            SecurityLevel::NoEncryption => return None,
            SecurityLevel::Encrypted => 1,
            SecurityLevel::EncryptedAuthenticated => 2,
        },
    })
}

fn bond_information(bond: OwnerBond, kind: OwnerAddressKind) -> BondInformation {
    let mut identity = Identity::from(Address::new(
        match kind {
            OwnerAddressKind::Public => AddrKind::PUBLIC,
            OwnerAddressKind::Random => AddrKind::RANDOM,
        },
        BdAddr::new(bond.address),
    ));
    identity.irk = if bond.address_kind.is_none() && kind == OwnerAddressKind::Public {
        None
    } else {
        bond.irk.and_then(IdentityResolvingKey::from_le_bytes)
    };
    BondInformation::new(
        identity,
        LongTermKey::from_le_bytes(bond.ltk),
        match bond.security_level {
            2 => SecurityLevel::EncryptedAuthenticated,
            _ => SecurityLevel::Encrypted,
        },
        true,
    )
}

fn owner_address_kinds(owner: OwnerBond) -> [Option<OwnerAddressKind>; 2] {
    match owner.address_kind {
        Some(kind) => [Some(kind), None],
        None => [
            Some(OwnerAddressKind::Public),
            Some(OwnerAddressKind::Random),
        ],
    }
}

#[gatt_server]
struct Server {
    markers: MarkerService,
}

#[gatt_service(uuid = u128::from_be_bytes(SERVICE_UUID))]
struct MarkerService {
    #[characteristic(uuid = u128::from_be_bytes(DEMAND_UUID), read, write, value = 0)]
    demand: u8,
    #[characteristic(uuid = u128::from_be_bytes(MODE_UUID), read, write, value = 0)]
    mode: u8,
    #[characteristic(
        uuid = u128::from_be_bytes(OTA_UUID),
        read,
        write,
        write_without_response,
        notify,
        value = [0; STATUS_LEN]
    )]
    ota: [u8; STATUS_LEN],
    #[characteristic(
        uuid = u128::from_be_bytes(HELLO_UUID),
        read,
        write,
        value = heapless::Vec::new()
    )]
    hello: heapless::Vec<u8, { MAX_MESSAGE + 2 }>,
}

/// Start of the DFU partition, from `firmware/memory/memory-marker-control-board.kdl`.
const DFU_START: u32 = 0x48000;
/// DFU partition size: the application area plus the one page embassy-boot uses as scratch.
const DFU_LEN: u32 = 224 * 1024;
/// Largest application image, the size of the `app_flash` region in the memory map.
const APP_CAPACITY: u32 = 220 * 1024;
/// nRF52 flash erase granule.
const ERASE_PAGE: u32 = 4096;
/// The board is reached over BLE only and has no USB product id.
const NO_PRODUCT_ID: u16 = 0;

/// Hardware uuid from FICR DEVICEID, least significant byte first.
fn device_serial() -> [u8; 6] {
    let low = embassy_nrf::pac::FICR.deviceid(0).read().to_le_bytes();
    let high = embassy_nrf::pac::FICR.deviceid(1).read().to_le_bytes();
    [low[0], low[1], low[2], low[3], high[0], high[1]]
}

/// One framed response to a host's Hello request. `max_frame` is the largest OTA write this
/// connection carries.
fn hello_transfer(
    host: HostHello,
    max_frame: u16,
) -> (bool, heapless::Vec<u8, { MAX_MESSAGE + 2 }>) {
    let hello = Hello::new(
        DeviceKind::MarkerBoard,
        NO_PRODUCT_ID,
        device_serial(),
        odyssey_version::cargo_semver!().parse().unwrap_or_default(),
        Capabilities::OTA,
        max_frame,
    );
    let compatible = host.is_compatible();
    let mut buf = [0; MAX_MESSAGE + 2];
    let mut writer = Writer::new(&mut buf, MAX_MESSAGE + 2);
    writer
        .push(&UnitMsg::Response {
            id: 1,
            key: HELLO_KEY,
            result: Ok(odyssey_protocol::v1::Response::Hello(hello)),
        })
        .expect("marker Hello response fits MAX_MESSAGE");
    (
        compatible,
        heapless::Vec::from_slice(writer.finish()).expect("response fits MAX_MESSAGE + framing"),
    )
}

fn ota_status(receiver: &Receiver) -> Status {
    let mut status = receiver.status(0, Image::Application.bit());
    if crate::OTA_TRIAL.load(Ordering::Acquire) {
        status.error = Code::AwaitingConfirmation;
    }
    status
}

/// Application image staged in the DFU partition for embassy-boot to swap in.
struct MarkerSlots<'a, 'd> {
    dfu: Partition<'a, NoopRawMutex, mpsl::Flash<'d>>,
    /// Bytes from the start of the image already erased; sequential writes erase each page once.
    erased_until: u32,
}

impl Slots for MarkerSlots<'_, '_> {
    fn capacity(&self, image: Image) -> u32 {
        match image {
            Image::Application => APP_CAPACITY,
            Image::NetCore | Image::Bootloader => 0,
        }
    }

    async fn write(&mut self, image: Image, offset: u32, data: &[u8]) -> Result<(), Code> {
        if image != Image::Application {
            return Err(Code::Unsupported);
        }
        let len = u32::try_from(data.len()).map_err(|_| Code::Size)?;
        let write_end = offset.checked_add(len).ok_or(Code::Size)?;
        if write_end > APP_CAPACITY {
            return Err(Code::Size);
        }
        if offset == 0 {
            self.erased_until = 0;
        }
        // Incremental erase keeps each GATT write within its 5 s acknowledgement budget.
        let erase_end =
            write_end.checked_add(ERASE_PAGE - 1).ok_or(Code::Size)? & !(ERASE_PAGE - 1);
        if self.erased_until < erase_end {
            self.dfu
                .erase(self.erased_until, erase_end)
                .await
                .map_err(|_| Code::Flash)?;
            self.erased_until = erase_end;
        }
        self.dfu.write(offset, data).await.map_err(|_| Code::Flash)
    }

    async fn read(&mut self, image: Image, offset: u32, data: &mut [u8]) -> Result<(), Code> {
        if image != Image::Application {
            return Err(Code::Unsupported);
        }
        self.dfu.read(offset, data).await.map_err(|_| Code::Flash)
    }

    fn component(&self, _image: Image) -> Component {
        Component::MarkerApp
    }

    async fn valid(&mut self, image: Image, size: u32) -> Result<(), Code> {
        if image != Image::Application || size < 8 {
            return Err(Code::Image);
        }
        let mut vectors = [0; 8];
        self.read(image, 0, &mut vectors).await?;
        let sp = u32::from_le_bytes(vectors[..4].try_into().map_err(|_| Code::Image)?);
        let reset = u32::from_le_bytes(vectors[4..].try_into().map_err(|_| Code::Image)?);
        if valid_vectors(sp, reset, ACTIVE_START..ACTIVE_END, RAM_START..RAM_END) {
            Ok(())
        } else {
            Err(Code::Image)
        }
    }

    async fn commit(&mut self, staged: Staged) -> Result<(), Code> {
        if staged.app.is_none() || staged.netcore.is_some() || staged.bootloader.is_some() {
            return Err(Code::Unsupported);
        }
        crate::OTA_COMMITTING.store(true, Ordering::Release);
        crate::OTA_COMMIT_REQUEST.signal(());
        if crate::OTA_COMMIT_RESULT.wait().await {
            Ok(())
        } else {
            Err(Code::Flash)
        }
    }
}

fn state<R>(f: impl FnOnce(&mut OutputState) -> R) -> R {
    STATE.lock(|state| {
        let mut state = state.borrow_mut();
        state.expire(Instant::now().as_millis());
        f(&mut state)
    })
}

pub(crate) async fn outputs(mut markers: Markers<'_>) {
    let mut previous = false;
    let mut previous_led = Led::Off;
    loop {
        let now = Instant::now().as_millis();
        let pairing = enrollment_active();
        let inhibited = crate::DFU_PENDING.load(Ordering::Acquire)
            || crate::OTA_ACTIVE.load(Ordering::Acquire)
            || crate::OTA_TRIAL.load(Ordering::Acquire);
        let (on, lease, (led, edge)) = state(|s| {
            (
                s.on() && !inhibited,
                s.deadline(),
                if inhibited {
                    Led::White.blink(now)
                } else {
                    LED_OVERRIDE
                        .lock(|cell| *cell.borrow())
                        .map(|led| (led, None))
                        .unwrap_or_else(|| s.led(pairing, now))
                },
            )
        });
        if on != previous {
            if markers.set(on).is_err() {
                reset_safe();
            }
            previous = on;
        }
        // A failed LED write only loses the indicator; it must not reset the outputs.
        if led != previous_led && markers.set_led(led.bits()).is_ok() {
            previous_led = led;
        }
        let deadline = [lease, enrollment_deadline(now), edge]
            .into_iter()
            .flatten()
            .min();
        let expiry = async {
            match deadline {
                Some(deadline) => Timer::at(Instant::from_millis(deadline)).await,
                None => core::future::pending::<()>().await,
            }
        };
        select(CHANGED.wait(), expiry).await;
    }
}

fn open_enrollment() {
    ENROLLMENT.lock(|window| window.borrow_mut().open(Instant::now().as_millis()));
    state(OutputState::disconnect);
    CHANGED.signal(());
    ENROLLMENT_CHANGED.signal(());
}

pub(crate) async fn button(button: Input<'_>) {
    let mut clicks = PowerButton::default();
    loop {
        let low = button.is_low();
        Timer::after_millis(30).await;
        if low != button.is_low() {
            continue;
        }
        match clicks.observe(low, Instant::now().as_millis()) {
            Some(ButtonAction::Click) => {
                state(OutputState::click);
                CHANGED.signal(());
            }
            Some(ButtonAction::Enroll) => open_enrollment(),
            Some(ButtonAction::Clear) => {
                close_enrollment();
                BONDS_CLEARED.reset();
                CLEAR_BONDS.store(true, Ordering::Release);
                CLEAR_WAKE.signal(());
                BONDS_CLEARED.wait().await;
                for _ in 0..CLEAR_FLASHES {
                    set_led_override(Some(Led::White));
                    Timer::after_millis(CLEAR_FLASH_MS).await;
                    set_led_override(Some(Led::Off));
                    Timer::after_millis(CLEAR_FLASH_MS).await;
                }
                set_led_override(None);
                open_enrollment();
            }
            None => {}
        }
        // Red warns while the hold is past enrollment and still short of the clear.
        if clicks.clear_pending() {
            set_led_override(Some(Led::Red));
        } else if LED_OVERRIDE.lock(|cell| *cell.borrow()) == Some(Led::Red) {
            set_led_override(None);
        }
    }
}

pub(crate) async fn run<C: Controller, F: NorFlash>(
    controller: C,
    flash: F,
    ota_flash: &AsyncMutex<NoopRawMutex, mpsl::Flash<'_>>,
    seed: [u8; 32],
) {
    ble_crypto::init(seed);
    let serial = device_serial();
    let address = Address::random(odyssey_protocol::control::ble_address(serial));
    let mut resources: HostResources<DefaultPacketPool, 1, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .set_io_capabilities(IoCapabilities::NoInputNoOutput);
    let Ok(mut bonds) = BondStore::load(flash, 0).await else {
        reset_safe();
    };
    let stack = stack.build();
    if let Some(owner) = bonds.owner() {
        for kind in owner_address_kinds(owner).into_iter().flatten() {
            if stack
                .add_bond_information(bond_information(owner, kind))
                .is_err()
            {
                reset_safe();
            }
        }
    }
    let mut peripheral = stack.peripheral();
    let mut runner = stack.runner();
    let Ok(server) = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: "Odyssey Markers",
        appearance: &appearance::control_device::GENERIC_CONTROL_DEVICE,
    })) else {
        reset_safe();
    };
    embassy_futures::join::join(
        async {
            let _ = runner.run().await;
            reset_safe();
        },
        async {
            let stack = &stack;
            loop {
                if CLEAR_BONDS.swap(false, Ordering::AcqRel) {
                    // The stack's table holds the owner too: a stale copy would still encrypt.
                    if bonds.clear().await.is_err() {
                        reset_safe();
                    }
                    while let Some(identity) = stack.with_bond_information(|bond_information| {
                        bond_information.first().map(|bond| bond.identity)
                    }) {
                        if stack.remove_bond_information(identity).is_err() {
                            reset_safe();
                        }
                    }
                }
                let conn = match advertise(&mut peripheral, &server).await {
                    Ok(Some(conn)) => conn,
                    Ok(None) => continue,
                    Err(_) => reset_safe(),
                };
                if conn.raw().set_bondable(enrollment_active()).is_ok() {
                    let _ = session(
                        &server,
                        &conn,
                        &mut bonds,
                        || {
                            stack.with_bond_information(|bond_information| {
                                bond_information
                                    .iter()
                                    .find(|bond| {
                                        bond.identity.match_identity(&conn.raw().peer_identity())
                                    })
                                    .and_then(stored_bond)
                            })
                        },
                        ota_flash,
                    )
                    .await;
                }
                crate::OTA_ACTIVE.store(false, Ordering::Release);
                CHANGED.signal(());
                state(OutputState::disconnect);
                CHANGED.signal(());
                if conn.raw().is_connected() {
                    // The controller needs the only connection slot free before advertising again.
                    conn.raw().disconnect();
                    loop {
                        if matches!(conn.next().await, GattConnectionEvent::Disconnected { .. }) {
                            break;
                        }
                    }
                }
                while let Some(identity) = stack.with_bond_information(|bond_information| {
                    bond_information.first().map(|bond| bond.identity)
                }) {
                    if stack.remove_bond_information(identity).is_err() {
                        reset_safe();
                    }
                }
                if let Some(owner) = bonds.owner()
                    && !CLEAR_BONDS.load(Ordering::Acquire)
                {
                    for kind in owner_address_kinds(owner).into_iter().flatten() {
                        if stack
                            .add_bond_information(bond_information(owner, kind))
                            .is_err()
                        {
                            reset_safe();
                        }
                    }
                }
            }
        },
    )
    .await;
}

async fn advertise<'values, 'server, C: Controller>(
    peripheral: &mut Peripheral<'values, C, DefaultPacketPool>,
    server: &'server Server<'values>,
) -> Result<Option<GattConnection<'values, 'server, DefaultPacketPool>>, BleHostError<C::Error>> {
    let mut service_data = [0; 18];
    service_data[..16].copy_from_slice(&SERVICE_UUID);
    service_data[..16].reverse();
    service_data[16] = odyssey_protocol::MARKER_PAIRING_STATE_REVISION;
    let mut scan_data = [0; 31];
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::CompleteLocalName(b"Odyssey Markers")],
        &mut scan_data,
    )?;
    let mut countdown = |data: &mut [u8; 31]| {
        ENROLLMENT_CHANGED.reset();
        let (remaining, next_change) = ENROLLMENT.lock(|window| {
            let window = window.borrow();
            let now = Instant::now().as_millis();
            (window.remaining_seconds(now), window.next_change_at(now))
        });
        service_data[17] = remaining;
        let len = AdStructure::encode_slice(
            &[
                AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
                // Pinned trouble-host represents ServiceData128 as raw AD type 0x21.
                AdStructure::Unknown {
                    ty: 0x21,
                    data: &service_data,
                },
            ],
            data,
        )?;
        Ok::<_, Error>((len, next_change))
    };
    let mut data = [0; 31];
    let (len, mut next_change) = countdown(&mut data)?;
    let advertiser = peripheral
        .advertise(
            &Default::default(),
            Advertisement::ConnectableScannableUndirected {
                adv_data: &data[..len],
                scan_data: &scan_data[..scan_len],
            },
        )
        .await?;
    // Keep the same accept future across ticks so a countdown update can't cancel a connection.
    let mut connection = core::pin::pin!(advertiser.accept());
    loop {
        let expiry = async {
            match next_change {
                Some(deadline) => Timer::at(Instant::from_millis(deadline)).await,
                None => core::future::pending::<()>().await,
            }
        };
        let interrupts = select(ENROLLMENT_CHANGED.wait(), select(expiry, CLEAR_WAKE.wait()));
        match select(connection.as_mut(), interrupts).await {
            Either::First(connection) => {
                return Ok(Some(connection?.with_attribute_server(server)?));
            }
            Either::Second(Either::Second(Either::Second(()))) => return Ok(None),
            Either::Second(Either::Second(Either::First(()))) => {
                if !enrollment_active() {
                    close_enrollment();
                }
            }
            Either::Second(Either::First(())) => {}
        }
        let (len, next) = countdown(&mut data)?;
        next_change = next;
        peripheral
            .update_adv_data(Advertisement::ConnectableScannableUndirected {
                adv_data: &data[..len],
                scan_data: &[],
            })
            .await?;
    }
}

async fn session<F: NorFlash>(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    bonds: &mut BondStore<F>,
    current_bond: impl Fn() -> Option<OwnerBond>,
    ota_flash: &AsyncMutex<NoopRawMutex, mpsl::Flash<'_>>,
) -> Result<(), Error> {
    let mut receiver = Receiver::new();
    let mut slots = MarkerSlots {
        dfu: Partition::new(ota_flash, DFU_START, DFU_LEN),
        erased_until: 0,
    };
    server.set(&server.markers.ota, &ota_status(&receiver).encode())?;
    server.set(&server.markers.hello, &heapless::Vec::new())?;
    let mut negotiated = false;
    let mut ota_negotiated = false;
    loop {
        let event = match select(
            conn.next(),
            select(ENROLLMENT_CHANGED.wait(), CLEAR_WAKE.wait()),
        )
        .await
        {
            Either::First(event) => event,
            Either::Second(Either::Second(())) => return Ok(()),
            Either::Second(Either::First(())) => {
                if enrollment_active() {
                    return Ok(());
                }
                conn.raw().set_bondable(false)?;
                continue;
            }
        };
        match event {
            GattConnectionEvent::Disconnected { .. } => {
                receiver.abort();
                crate::OTA_ACTIVE.store(false, Ordering::Release);
                CHANGED.signal(());
                return Ok(());
            }
            GattConnectionEvent::Encrypted {
                security_level,
                bond: Some(bond),
            } if security_level.encrypted() => {
                if let Some(owner) = bonds.owner() {
                    let registered_alias = current_bond();
                    if let Some(candidate) = stored_bond(&bond).and_then(|candidate| {
                        owner.migrate_address_kind(
                            candidate,
                            security_level.encrypted(),
                            registered_alias.as_ref(),
                        )
                    }) && bonds.persist(candidate, || true).await.is_err()
                    {
                        return Ok(());
                    }
                }
            }
            GattConnectionEvent::PairingComplete {
                security_level,
                bond: Some(bond),
            } => {
                let candidate = stored_bond(&bond).filter(|_| security_level.encrypted());
                match candidate {
                    Some(candidate) if bonds.owner() == Some(candidate) => {}
                    Some(candidate) if enrollment_active() => {
                        if bonds.persist(candidate, enrollment_active).await.is_err() {
                            return Ok(());
                        }
                        close_enrollment();
                    }
                    _ => return Ok(()),
                }
            }
            GattConnectionEvent::PairingFailed(_) => return Ok(()),
            GattConnectionEvent::Gatt { event } => {
                let mut update = None;
                let mut ota_action = Action::Continue;
                let mut ota_write = false;
                let mut ota_data_command = false;
                let mut notification = None;
                let error = match &event {
                    GattEvent::Read(read) if read.handle() == server.markers.ota.handle => {
                        if !ota_negotiated {
                            Some(AttErrorCode::VALUE_NOT_ALLOWED)
                        } else {
                            let encrypted = conn.raw().security_level()?.encrypted();
                            let current = current_bond();
                            if !encrypted {
                                Some(AttErrorCode::INSUFFICIENT_ENCRYPTION)
                            } else if !bonds
                                .owner()
                                .is_some_and(|owner| owner.permits(encrypted, current.as_ref()))
                            {
                                Some(AttErrorCode::INSUFFICIENT_AUTHORISATION)
                            } else {
                                None
                            }
                        }
                    }
                    GattEvent::Write(write) if write.handle() == server.markers.hello.handle => {
                        if !matches!(
                            write.payload().incoming(),
                            AttClient::Request(AttReq::Write { .. })
                        ) {
                            Some(AttErrorCode::WRITE_NOT_PERMITTED)
                        } else if let Some((selected, response)) = {
                            let max_frame = max_ota_frame(conn.raw().att_mtu());
                            write.with_data(|_, data| {
                                host_hello(data).map(|host| hello_transfer(host, max_frame))
                            })
                        } {
                            negotiated = selected;
                            ota_negotiated = true;
                            server.set(&server.markers.hello, &response)?;
                            None
                        } else {
                            negotiated = false;
                            ota_negotiated = false;
                            Some(AttErrorCode::VALUE_NOT_ALLOWED)
                        }
                    }
                    GattEvent::Write(write) => {
                        let encrypted = conn.raw().security_level()?.encrypted();
                        let current = current_bond();
                        let is_ota = write.handle() == server.markers.ota.handle;
                        let is_ota_cccd = server.markers.ota.cccd_handle == Some(write.handle());
                        let is_command = matches!(
                            write.payload().incoming(),
                            AttClient::Command(AttCmd::Write { .. })
                        );
                        let is_data = is_ota
                            && write.with_data(|_, data| {
                                matches!(Request::decode(data), Ok(Request::Data { .. }))
                            });
                        if !(if is_ota || is_ota_cccd {
                            ota_negotiated
                        } else {
                            negotiated
                        }) {
                            Some(AttErrorCode::VALUE_NOT_ALLOWED)
                        } else if !encrypted {
                            Some(AttErrorCode::INSUFFICIENT_ENCRYPTION)
                        } else if !bonds
                            .owner()
                            .is_some_and(|owner| owner.permits(encrypted, current.as_ref()))
                        {
                            Some(AttErrorCode::INSUFFICIENT_AUTHORISATION)
                        } else if is_command != is_data
                            || (!is_command
                                && !matches!(
                                    write.payload().incoming(),
                                    AttClient::Request(AttReq::Write { .. })
                                ))
                        {
                            Some(AttErrorCode::WRITE_NOT_PERMITTED)
                        } else if is_ota_cccd {
                            None
                        } else if is_ota {
                            if write.with_data(|_, data| data.len()) > MAX_OTA_FRAME {
                                Some(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH)
                            } else {
                                ota_write = true;
                                ota_data_command = is_command;
                                None
                            }
                        } else if write.handle() == server.markers.demand.handle
                            || write.handle() == server.markers.mode.handle
                        {
                            let parsed = if write.handle() == server.markers.demand.handle {
                                write
                                    .with_data(|_, data| parse_demand(data))
                                    .map(|active| (false, u8::from(active)))
                            } else {
                                write
                                    .with_data(|_, data| Mode::parse(data))
                                    .map(|mode| (true, mode as u8))
                            };
                            match parsed {
                                Ok(command) => {
                                    update = Some(command);
                                    None
                                }
                                Err(WriteError::Length) => {
                                    Some(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH)
                                }
                                Err(WriteError::Value) => Some(AttErrorCode::VALUE_NOT_ALLOWED),
                            }
                        } else {
                            Some(AttErrorCode::WRITE_NOT_PERMITTED)
                        }
                    }
                    GattEvent::Other(other)
                        if matches!(
                            other.payload().incoming(),
                            AttClient::Request(
                                AttReq::PrepareWrite { .. } | AttReq::ExecuteWrite { .. }
                            )
                        ) =>
                    {
                        Some(AttErrorCode::REQUEST_NOT_SUPPORTED)
                    }
                    _ => None,
                };
                if error.is_none() && ota_write {
                    if let GattEvent::Write(write) = &event {
                        let mut data = [0; MAX_OTA_FRAME];
                        let len = write.with_data(|_, written| {
                            data[..written.len()].copy_from_slice(written);
                            written.len()
                        });
                        if crate::OTA_TRIAL.load(Ordering::Acquire) {
                            if Request::decode(&data[..len]) == Ok(Request::Confirm) {
                                crate::OTA_CONFIRM_REQUEST.signal(());
                                crate::OTA_CONFIRMED.wait().await;
                            }
                        } else {
                            ota_action = receiver
                                .handle(&mut slots, &data[..len])
                                .await
                                .unwrap_or(Action::Continue);
                        }
                    }
                    let status = ota_status(&receiver);
                    let active = status.staged != 0 || status.receiving.is_some();
                    crate::OTA_ACTIVE.store(active, Ordering::Release);
                    if !ota_data_command {
                        server.set(&server.markers.ota, &status.encode())?;
                    }
                    CHANGED.signal(());
                    notification = ota_data_command.then(|| status.encode());
                }
                let (mode, demand) = state(|s| (s.mode() as u8, u8::from(s.deadline().is_some())));
                server.set(&server.markers.mode, &mode)?;
                server.set(&server.markers.demand, &demand)?;
                let reply = match (error, event) {
                    (Some(error), event) => event.reject(error)?,
                    // Storing the request would overwrite the Hello response or OTA status.
                    (None, GattEvent::Write(write))
                        if ota_write || write.handle() == server.markers.hello.handle =>
                    {
                        write.accept_unprocessed()?
                    }
                    (None, event) => event.accept()?,
                };
                if let Some((mode, value)) = update {
                    state(|s| {
                        if mode {
                            s.write_mode(&[value])
                                .expect("GATT mode command passed validation");
                        } else {
                            s.write_demand(&[value], Instant::now().as_millis())
                                .expect("GATT demand command passed validation");
                        }
                    });
                    CHANGED.signal(());
                }
                reply.send().await;
                if let Some(status) = notification {
                    server.markers.ota.notify(conn, &status, true).await?;
                }
                // The reset waits for the write response, so the hub sees the commit acknowledged.
                if ota_write && ota_action == Action::Reset {
                    crate::OTA_RESET_REQUEST.signal(());
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_aliases_do_not_deduplicate_and_random_keeps_irk() {
        let owner = OwnerBond {
            address: [7; 6],
            address_kind: None,
            ltk: [3; 16],
            irk: Some([9; 16]),
            security_level: 1,
        };
        let public = bond_information(owner, OwnerAddressKind::Public);
        let random = bond_information(owner, OwnerAddressKind::Random);

        assert_eq!(public.identity.irk, None);
        assert_eq!(
            random.identity.irk,
            IdentityResolvingKey::from_le_bytes([9; 16])
        );
        // Upstream Stack::add_bond_information replaces entries when match_identity is true.
        assert!(!random.identity.match_identity(&public.identity));
    }
}
