//! BLE host side of the nRF5340 split stack: starts the network core and reaches its HCI
//! controller over ICMSG.
//!
//! [`init`] releases the network core, connects ICMSG over IPC, and returns the [`BleController`]
//! that the BLE peripheral runs on.

mod transport;
mod uninit_write_buf;

use bt_hci::controller::ExternalController;
use defmt::Debug2Format;
use embassy_nrf::ipc::{self, Ipc, IpcChannel};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::{Delay, Duration, with_timeout};
use icmsg::{IcMsg, Notifier, WaitForNotify};
use transport::MyTransport;

use crate::startup_diagnostics::Phase;

mod icmsg_config {
    unsafe extern "C" {
        static mut __icmsg_tx_start: u32;
        static __icmsg_tx_end: u32;
        static mut __icmsg_rx_start: u32;
        static __icmsg_rx_end: u32;
    }

    pub(super) const ALIGN: usize = 4;
    pub(super) fn get_icmsg_config() -> icmsg::MemoryConfig {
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

pub type BleController =
    ExternalController<MyTransport<NoopRawMutex, IpcWait<'static>, IpcNotify<'static>>, 10>;

pub async fn init(mut ipc: Ipc<'static>) -> BleController {
    Phase::NetCore.publish();
    // `nrf5340_init::init`, which every board calls first, opened the ICMSG RAM to it.
    crate::nrf5340_init::start_network_core_after_spu();

    ipc.event0.configure_trigger([IpcChannel::Channel1]);
    ipc.event0.configure_wait([IpcChannel::Channel0]);

    let icmsg_config = icmsg_config::get_icmsg_config();
    defmt::info!("ICMSG cfg (app): {:?}", Debug2Format(&icmsg_config));
    // SAFETY: the linker-defined shared regions are valid and the network core was started after
    // SPU permissions were granted.
    let icmsg = unsafe {
        IcMsg::<_, _, { icmsg_config::ALIGN }>::init(
            icmsg_config::get_icmsg_config(),
            IpcNotify {
                trigger: ipc.event0.trigger_handle(),
            },
            IpcWait { event: ipc.event0 },
            Delay,
        )
    };
    let icmsg = match with_timeout(Duration::from_secs(30), icmsg).await {
        Ok(Ok(icmsg)) => {
            defmt::info!("ICMSG connected (app)");
            icmsg
        }
        Ok(Err(e)) => {
            Phase::NetCoreError.publish();
            defmt::error!("ICMSG init error (app): {:?}", Debug2Format(&e));
            defmt::panic!("Failed to initialize IcMsg (app)");
        }
        Err(_) => {
            Phase::NetCoreTimeout.publish();
            defmt::panic!("ICMSG init timed out waiting for net core");
        }
    };

    Phase::Services.publish();
    let (send, recv) = icmsg.split();

    let driver: MyTransport<NoopRawMutex, _, _> = MyTransport::new(recv, send);
    ExternalController::new(driver)
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct IpcNotify<'d> {
    trigger: ipc::EventTrigger<'d>,
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct IpcWait<'d> {
    event: ipc::Event<'d>,
}

impl Notifier for IpcNotify<'_> {
    fn notify(&mut self) {
        defmt::trace!("notify (app)");
        self.trigger.trigger();
    }
}

impl WaitForNotify for IpcWait<'_> {
    fn wait_for_notify(&mut self) -> impl Future<Output = ()> {
        async {
            defmt::trace!("wait (app)...");
            self.event.wait().await;
            defmt::trace!("wait (app) done");
        }
    }
}
