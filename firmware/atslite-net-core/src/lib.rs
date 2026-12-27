//! Network core firmware of the ATSlite boards: an HCI bridge between the application core, over
//! ICMSG, and the SoftDevice Controller. The board crates add the memory map and the version.
//!
//! Packets travel in H4 framing. The net core answers the vendor version command itself, and
//! answers a command it rejects with an HCI error event so the host gets its command credit back.

#![no_std]
#![recursion_limit = "256"]
#![expect(
    unsafe_code,
    reason = "Network-core entrypoint owns linker-defined shared SRAM and NVMC access"
)]

mod cmd_dispatch;

use core::cell::RefCell;

use bt_hci::cmd::{self, Opcode, OpcodeGroup};
use bt_hci::data::{AclPacketHeader, IsoPacketHeader, SyncPacketHeader};
use bt_hci::event::EventPacketHeader;
use bt_hci::{FromHciBytes, FromHciBytesError, PacketKind, param};
use defmt::{Debug2Format, unwrap};
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_nrf::interrupt::{InterruptExt as _, Priority};
use embassy_nrf::ipc::{self, Ipc, IpcChannel};
use embassy_nrf::mode::Async;
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embassy_nrf::peripherals::{self, RNG};
use embassy_nrf::rng::{self, Rng};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::Delay;
use embedded_storage::nor_flash::NorFlash;
use icmsg::{IcMsg, Notifier, WaitForNotify};
use nrf_sdc::{self as sdc, mpsl};
use panic_probe as _;
use sdc::mpsl::MultiprotocolServiceLayer;
use static_cell::StaticCell;

use crate::cmd_dispatch::exec_cmd_by_opcode;
use crate::icmsg_config::ALIGN;

/// Vendor-specific HCI command (OGF 0x3F, OCF 0x3F1) that returns the [`Version`]. The net core
/// answers it itself and the SoftDevice Controller never sees it.
const OPCODE_READ_VERSION: u16 = 0xFFF1;

/// Longest version text.
const VERSION_MAX: usize = 52;
/// Whole H4 event: indicator, event code, plen, then plen bytes. Those are the command credit, the
/// opcode, the status, the text length, and the text padded with zeros, so the application can
/// read a fixed-size return.
const VERSION_REPLY_LEN: usize = 3 + 5 + VERSION_MAX;

/// Version of a net-core image, as the event that answers [`OPCODE_READ_VERSION`].
#[derive(Debug)]
pub struct Version([u8; VERSION_REPLY_LEN]);

impl Version {
    /// Make it in a `static`, so that a text that doesn't fit stops the build.
    ///
    /// # Panics
    ///
    /// Panics if `text` is empty or longer than 52 bytes.
    pub const fn new(text: &str) -> Self {
        let text = text.as_bytes();
        assert!(!text.is_empty() && text.len() <= VERSION_MAX);
        let op = OPCODE_READ_VERSION.to_le_bytes();
        let mut reply = [0u8; VERSION_REPLY_LEN];
        reply[0] = 0x04;
        reply[1] = 0x0E;
        reply[2] = (VERSION_REPLY_LEN - 3) as u8;
        reply[3] = 0x01;
        reply[4] = op[0];
        reply[5] = op[1];
        reply[6] = 0x00;
        reply[7] = text.len() as u8;
        let mut i = 0;
        while i < text.len() {
            reply[8 + i] = text[i];
            i += 1;
        }
        Self(reply)
    }
}

embassy_nrf::bind_interrupts!(struct Irqs {
    IPC => ipc::InterruptHandler<peripherals::IPC>;
    RNG => rng::InterruptHandler<RNG>;
    EGU0 => mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => mpsl::ClockInterruptHandler;
    RADIO => mpsl::HighPrioInterruptHandler;
    TIMER0 => mpsl::HighPrioInterruptHandler;
    RTC0 => mpsl::HighPrioInterruptHandler;
});

mod icmsg_config {
    unsafe extern "C" {
        static mut __icmsg_tx_start: u32;
        static __icmsg_tx_end: u32;
        static mut __icmsg_rx_start: u32;
        static __icmsg_rx_end: u32;
    }

    pub(crate) const ALIGN: usize = 4;
    pub(crate) fn get_icmsg_config() -> icmsg::MemoryConfig {
        // Linker symbols delimit a region, not one Rust allocation.
        let header_len = size_of::<icmsg::transport::SharedMemoryRegionHeader<ALIGN>>();
        let send_buffer_len = ((&raw const __icmsg_tx_end).addr()
            - (&raw const __icmsg_tx_start).addr()
            - header_len) as u32;
        let recv_buffer_len = ((&raw const __icmsg_rx_end).addr()
            - (&raw const __icmsg_rx_start).addr()
            - header_len) as u32;
        icmsg::MemoryConfig {
            send_region: (&raw mut __icmsg_tx_start).cast(),
            recv_region: (&raw mut __icmsg_rx_start).cast(),
            send_buffer_len,
            recv_buffer_len,
        }
    }
}

/// Outgoing L2CAP buffers per link.
const L2CAP_TXQ: u8 = 6;

/// Incoming L2CAP buffers per link.
const L2CAP_RXQ: u8 = 6;

/// Exactly what the controller requires for the configuration in [`build_sdc`], as
/// `Builder::required_memory` returns it. A smaller buffer keeps BLE from starting.
const SDC_MEMORY_SIZE: usize = 11_864;

/// Transmit power in dBm. This is the highest setting of the nRF5340, and the one the radio module
/// (Fanstel BC40P) is certified with.
const TX_POWER: i8 = 3;

/// L2CAP packet size in bytes.
const L2CAP_MTU: usize = 251;

fn build_sdc<'d, const N: usize>(
    p: nrf_sdc::Peripherals<'d>,
    rng: &'d mut Rng<'_, Async>,
    mpsl: &'d MultiprotocolServiceLayer<'_>,
    mem: &'d mut sdc::Mem<N>,
) -> Result<nrf_sdc::SoftdeviceController<'d>, nrf_sdc::Error> {
    sdc::Builder::new()?
        .support_adv()
        .support_peripheral()
        .support_dle_peripheral()
        .support_phy_update_peripheral()
        .support_le_2m_phy()
        .default_tx_power(TX_POWER)?
        .peripheral_count(2)? // the old link may still be up while the next one connects
        .buffer_cfg(L2CAP_MTU as u16, L2CAP_MTU as u16, L2CAP_TXQ, L2CAP_RXQ)?
        .build(p, rng, mpsl, mem)
}

#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

const IRQS: &'static [embassy_nrf::interrupt::Interrupt] = {
    use embassy_nrf::interrupt::Interrupt::*;
    &[
        CLOCK_POWER,
        RADIO,
        RNG,
        GPIOTE,
        WDT,
        TIMER0,
        ECB,
        AAR_CCM,
        TEMP,
        RTC0,
        IPC,
        SERIAL0,
        EGU0,
        RTC1,
        TIMER1,
        TIMER2,
        SWI0,
        SWI1,
        SWI2,
        SWI3,
    ]
};

fn set_irq_prios(p: Priority) {
    for irq in IRQS {
        irq.set_priority(p);
    }
}

/// Runs the bridge. Returns only when ICMSG can't be set up.
pub async fn run(spawner: Spawner, version: &'static Version) {
    set_irq_prios(Priority::P2);
    let mut config = embassy_nrf::config::Config::default();
    config.time_interrupt_priority = Priority::P2;
    let p = embassy_nrf::init(config);

    // Mark firmware as booted by erasing the state page.
    static NVMC: StaticCell<Mutex<NoopRawMutex, RefCell<Nvmc<'static>>>> = StaticCell::new();
    let nvmc = NVMC.init_with(|| Mutex::new(RefCell::new(Nvmc::new(p.NVMC))));
    clear_boot_state(nvmc);

    let mut ipc = Ipc::new(p.IPC, Irqs);
    ipc.event0.configure_trigger([IpcChannel::Channel0]);
    ipc.event0.configure_wait([IpcChannel::Channel1]);

    let icmsg_config = icmsg_config::get_icmsg_config();
    defmt::info!("{:?}", Debug2Format(&icmsg_config));
    // SAFETY: Linker-defined ICMSG regions are aligned shared-memory allocations owned by this
    // core and peer.
    let icmsg = unsafe {
        IcMsg::<_, _, { ALIGN }>::init(
            icmsg_config::get_icmsg_config(),
            IpcNotify {
                trigger: ipc.event0.trigger_handle(),
            },
            IpcWait { event: ipc.event0 },
            Delay,
        )
        .await
    };
    let icmsg = match icmsg {
        Err(e) => {
            defmt::error!("error: {:?}", Debug2Format(&e));
            return;
        }
        Ok(icmsg) => {
            defmt::info!("Connected!");
            icmsg
        }
    };

    // MPSL and the SoftDevice Controller.
    let mpsl_p = mpsl::Peripherals::new(
        p.RTC0, p.TIMER0, p.TIMER1, p.TEMP, p.PPI_CH0, p.PPI_CH1, p.PPI_CH2,
    );
    let lfclk_cfg = mpsl::raw::mpsl_clock_lfclk_cfg_t {
        // The BC40P module's 20 ppm crystal, started by the app core. 50 ppm leaves margin for
        // temperature and ageing.
        source: mpsl::raw::MPSL_CLOCK_LF_SRC_XTAL as u8,
        rc_ctiv: 0,
        rc_temp_ctiv: 0,
        accuracy_ppm: 50,
        skip_wait_lfclk_started: mpsl::raw::MPSL_DEFAULT_SKIP_WAIT_LFCLK_STARTED != 0,
    };
    static MPSL: StaticCell<MultiprotocolServiceLayer<'_>> = StaticCell::new();
    let mpsl = MPSL.init(unwrap!(MultiprotocolServiceLayer::new(
        mpsl_p, Irqs, lfclk_cfg
    )));
    spawner.spawn(unwrap!(mpsl_task(&*mpsl)));

    let sdc_p = sdc::Peripherals::new(
        p.PPI_CH3, p.PPI_CH4, p.PPI_CH5, p.PPI_CH6, p.PPI_CH7, p.PPI_CH8, p.PPI_CH9, p.PPI_CH10,
        p.PPI_CH11, p.PPI_CH12,
    );

    static RNG_CELL: StaticCell<Rng<'_, Async>> = StaticCell::new();
    let rng = RNG_CELL.init(Rng::new(p.RNG, Irqs));

    static SDC_MEM: StaticCell<sdc::Mem<SDC_MEMORY_SIZE>> = StaticCell::new();
    let sdc_mem = SDC_MEM.init(sdc::Mem::new());
    static SDC_CELL: StaticCell<sdc::SoftdeviceController<'_>> = StaticCell::new();
    let sdc = SDC_CELL.init(unwrap!(build_sdc(sdc_p, rng, mpsl, sdc_mem)));

    let (send, recv) = icmsg.split();

    static SEND: StaticCell<
        Mutex<NoopRawMutex, RefCell<icmsg::Sender<IpcNotify<'static>, ALIGN>>>,
    > = StaticCell::new();
    let send = SEND.init(Mutex::new(RefCell::new(send)));
    spawner.spawn(unwrap!(receive_task(send, recv, sdc, version)));

    const OUT_MAX: usize = nrf_sdc::raw::HCI_MSG_BUFFER_MAX_SIZE as usize + 1;
    let mut buffer = [0u8; OUT_MAX];

    loop {
        let pkt_data = &mut buffer[1..];
        let kind = unwrap!(sdc.hci_get(pkt_data).await);
        let used = unwrap!(packet_len(kind, pkt_data));

        assert!(1 + used <= buffer.len());

        buffer[0] = kind as u8;
        let n = 1 + used;

        defmt::trace!("send {}: {=[u8]:x}", n, &buffer[..n]);
        send.lock(|x| x.borrow_mut().send(&buffer[..n]).unwrap());
    }
}

fn packet_len(kind: PacketKind, data: &[u8]) -> Result<usize, FromHciBytesError> {
    Ok(match kind {
        PacketKind::Cmd => {
            if data.len() < 3 {
                return Err(FromHciBytesError::InvalidSize);
            } else {
                data[2] as usize + 3
            }
        }
        PacketKind::AclData => AclPacketHeader::from_hci_bytes(data)?.0.data_len() + 4,
        PacketKind::SyncData => SyncPacketHeader::from_hci_bytes(data)?.0.data_len() + 3,
        PacketKind::Event => EventPacketHeader::from_hci_bytes(data)?.0.params_len as usize + 2,
        PacketKind::IsoData => IsoPacketHeader::from_hci_bytes(data)?.0.data_load_len() + 4,
    })
}

type CmdErr = cmd::Error<sdc::Error>;

fn parse_cmd_after_h4(rest: &[u8]) -> Result<(Opcode, &[u8]), CmdErr> {
    if rest.len() < 3 {
        return Err(cmd::Error::Hci(param::Error::INVALID_HCI_PARAMETERS));
    }
    let raw = u16::from_le_bytes([rest[0], rest[1]]);
    let ogf = OpcodeGroup::new(((raw >> 10) & 0x3F) as u8);
    let ocf = raw & 0x03FF;
    let plen = rest[2] as usize;
    if 3 + plen > rest.len() {
        return Err(cmd::Error::Hci(param::Error::INVALID_HCI_PARAMETERS));
    }
    Ok((Opcode::new(ogf, ocf), &rest[3..3 + plen]))
}

macro_rules! hci {
    ($e:expr) => {
        $e.map_err(|_| cmd::Error::Hci(param::Error::INVALID_HCI_PARAMETERS))
    };
}
macro_rules! io {
    ($e:expr) => {
        $e.map_err(cmd::Error::Io)
    };
}

async fn exec_h4_to_sdc(
    send: &'static Mutex<NoopRawMutex, RefCell<icmsg::Sender<IpcNotify<'static>, ALIGN>>>,
    sdc: &sdc::SoftdeviceController<'static>,
    version: &Version,
    pkt: &[u8],
) -> Result<(), CmdErr> {
    let (kind, rest) = hci!(PacketKind::from_hci_bytes(pkt))?;
    match kind {
        PacketKind::Cmd => {
            let (opcode, payload) = parse_cmd_after_h4(rest)?;
            defmt::debug!("opcode {}", opcode);
            if opcode.to_raw() == OPCODE_READ_VERSION {
                return send
                    .lock(|x| x.borrow_mut().send(&version.0))
                    .map_err(|_| cmd::Error::Io(sdc::Error::EIO));
            }
            match exec_cmd_by_opcode::<sdc::Error>(send, sdc, opcode, payload).await {
                Err(cmd::Error::Hci(error)) => {
                    // The dispatcher rejects unknown opcodes and invalid parameters before the SDC
                    // can emit an event. Return the command credit and the error so the app core
                    // is not left waiting forever. Async success stays SDC-owned.
                    let [lo, hi] = opcode.to_raw().to_le_bytes();
                    let status = error.to_status().into_inner();
                    let reply = if error == param::Error::UNKNOWN_CMD {
                        // An unrecognized opcode uses CommandComplete with no return parameters.
                        [0x04, 0x0E, 4, 1, lo, hi, status]
                    } else {
                        // Known commands rejected before execution use CommandStatus.
                        [0x04, 0x0F, 4, status, 1, lo, hi]
                    };
                    send.lock(|x| x.borrow_mut().send(&reply))
                        .map_err(|_| cmd::Error::Io(sdc::Error::EIO))
                }
                result => result,
            }
        }
        PacketKind::AclData | PacketKind::IsoData => {
            // The SDC methods assert these lengths before calling the controller. ICMSG input
            // is fallible, so reject malformed data here instead of panicking the core.
            if rest.len() < 4
                || usize::from(u16::from_le_bytes([rest[2], rest[3]])) > rest.len() - 4
            {
                return Err(cmd::Error::Hci(param::Error::INVALID_HCI_PARAMETERS));
            }
            if matches!(kind, PacketKind::AclData) {
                io!(sdc.hci_data_put(rest))
            } else {
                io!(sdc.hci_iso_data_put(rest))
            }
        }
        PacketKind::SyncData => Err(cmd::Error::Hci(param::Error::UNSUPPORTED)),
        PacketKind::Event => Err(cmd::Error::Hci(param::Error::UNSPECIFIED)),
    }
}

#[embassy_executor::task]
async fn receive_task(
    send: &'static Mutex<NoopRawMutex, RefCell<icmsg::Sender<IpcNotify<'static>, ALIGN>>>,
    mut recv: icmsg::Receiver<IpcWait<'static>, ALIGN>,
    sdc: &'static sdc::SoftdeviceController<'static>,
    version: &'static Version,
) {
    let mut buf = [0; nrf_sdc::raw::HCI_MSG_BUFFER_MAX_SIZE as usize];
    loop {
        let n = match recv.recv(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                defmt::error!("Recv error: {:?}", Debug2Format(&e));
                return;
            }
        };
        defmt::info!("Received {} bytes: {=[u8]:x}", n, &buf[..n]);

        if let Err(e) = exec_h4_to_sdc(send, sdc, version, &buf[..n]).await {
            defmt::warn!("TX->SDC error: {:?}", e);
        }
    }
}

struct IpcNotify<'d> {
    trigger: ipc::EventTrigger<'d>,
}

struct IpcWait<'d> {
    event: ipc::Event<'d>,
}

impl Notifier for IpcNotify<'_> {
    fn notify(&mut self) {
        self.trigger.trigger();
    }
}

impl WaitForNotify for IpcWait<'_> {
    fn wait_for_notify(&mut self) -> impl Future<Output = ()> {
        self.event.wait()
    }
}

fn clear_boot_state(nvmc: &'static Mutex<NoopRawMutex, RefCell<Nvmc<'static>>>) {
    unsafe extern "C" {
        static __bootloader_state_start: u32;
    }
    // SAFETY: Linker script places this symbol at the start of the boot-state flash page.
    let state_base = unsafe { &__bootloader_state_start as *const u32 as u32 };
    let state_end = state_base + PAGE_SIZE as u32;
    nvmc.lock(|cell| {
        let mut nvmc = cell.borrow_mut();
        let _ = nvmc.erase(state_base, state_end);
    });
}
