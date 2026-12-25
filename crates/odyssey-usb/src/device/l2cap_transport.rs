//! A unit reached over the host's own Bluetooth adapter, through `BlueZ` kernel sockets.
//!
//! The unit is the peripheral. It accepts two LE credit-based L2CAP channels, the
//! control PSM first and the data PSM second. Each SDU is one transfer of framed `v1`
//! messages. The host sends on the control channel only; the unit sends responses and events on
//! it and reports on the data channel. The unit closes the link unless the central is a stored
//! bond and the link is encrypted, so both sockets ask the kernel for medium security before
//! connecting.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use odyssey_protocol::v1::Channel;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use self::sys::Socket;
use crate::{Error, Result};

/// PSM of the control channel: commands and their responses
/// (`firmware/atslite-common/src/ble/peripheral.rs`, `firmware/dongle-fw/src/ble/central.rs`).
const PSM_CONTROL: u16 = 0x0080;
/// PSM of the data channel: streamed reports.
const PSM_DATA: u16 = 0x0081;

/// Larger than the biggest SDU the unit sends (`BLE_SDU`), so `recv` never truncates a
/// transfer.
const RECV_BUFFER_SIZE: usize = 4096;

/// Per channel. The unit gives up on an unanswered accept after 10 s, and the
/// kernel first has to find the unit's advertisement and encrypt the link.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// `BDADDR_ANY`: let the kernel pick the adapter.
const BDADDR_ANY: [u8; 6] = [0; 6];
/// `BDADDR_LE_PUBLIC` from `include/net/bluetooth/bluetooth.h`. The local side only
/// has to say that the socket is an LE one.
const BDADDR_LE_PUBLIC: u8 = 0x01;
/// `BDADDR_LE_RANDOM` from `include/net/bluetooth/bluetooth.h`. The firmware
/// advertises with a static random address, `odyssey_protocol::control::ble_address`.
const BDADDR_LE_RANDOM: u8 = 0x02;
/// `BTPROTO_L2CAP` from `include/net/bluetooth/bluetooth.h`.
const BTPROTO_L2CAP: libc::c_int = 0;
/// `BT_SECURITY` from `include/net/bluetooth/bluetooth.h`, a `SOL_BLUETOOTH` option.
const BT_SECURITY: libc::c_int = 4;
/// `BT_SECURITY_MEDIUM`: encrypted link, unauthenticated pairing allowed.
const BT_SECURITY_MEDIUM: u8 = 2;

/// `struct sockaddr_l2` from `include/net/bluetooth/l2cap.h`. The `libc` crate has no
/// definition of it.
///
/// `l2_psm` and `l2_cid` are stored little-endian. `l2_bdaddr` is a `bdaddr_t`, least
/// significant byte first: the order the unit's firmware stores its address in and the order
/// of an Odyssey device UUID. `BlueZ` tools print it reversed.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_field_names,
    reason = "field names match the kernel's struct sockaddr_l2"
)]
struct SockAddrL2 {
    l2_family: libc::sa_family_t,
    l2_psm: u16,
    l2_bdaddr: [u8; 6],
    l2_cid: u16,
    l2_bdaddr_type: u8,
}

impl SockAddrL2 {
    fn new(psm: u16, bdaddr: [u8; 6], bdaddr_type: u8) -> Self {
        Self {
            l2_family: libc::sa_family_t::try_from(libc::AF_BLUETOOTH)
                .expect("AF_BLUETOOTH (31) fits sa_family_t"),
            l2_psm: psm.to_le(),
            l2_bdaddr: bdaddr,
            l2_cid: 0,
            l2_bdaddr_type: bdaddr_type,
        }
    }
}

const fn psm(channel: Channel) -> u16 {
    match channel {
        Channel::Control => PSM_CONTROL,
        Channel::Data => PSM_DATA,
    }
}

#[expect(
    unsafe_code,
    reason = "BlueZ L2CAP sockets: neither std nor libc define the sockaddr or the socket options"
)]
mod sys {
    use std::io;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    use super::{
        BDADDR_ANY, BDADDR_LE_PUBLIC, BDADDR_LE_RANDOM, BT_SECURITY, BT_SECURITY_MEDIUM,
        BTPROTO_L2CAP, Channel, SockAddrL2, psm,
    };

    fn check(ret: libc::c_int) -> io::Result<libc::c_int> {
        if ret == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret)
        }
    }

    fn socket() -> io::Result<OwnedFd> {
        // SAFETY: socket(2) with constant arguments touches no Rust memory.
        let fd = check(unsafe {
            libc::socket(
                libc::AF_BLUETOOTH,
                libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                BTPROTO_L2CAP,
            )
        })?;
        // SAFETY: `fd` was just returned by socket(2) and nothing else owns it.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// Must run before `connect`: the kernel evaluates the level while connecting.
    fn require_medium_security(fd: &OwnedFd) -> io::Result<()> {
        /// `struct bt_security`.
        #[repr(C)]
        struct BtSecurity {
            level: u8,
            key_size: u8,
        }
        let security = BtSecurity {
            level: BT_SECURITY_MEDIUM,
            key_size: 0,
        };
        // SAFETY: the pointer and length describe `security`, which outlives the call.
        check(unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_BLUETOOTH,
                BT_SECURITY,
                (&raw const security).cast(),
                size_of::<BtSecurity>() as libc::socklen_t,
            )
        })
        .map(drop)
    }

    fn bind(fd: &OwnedFd, address: &SockAddrL2) -> io::Result<()> {
        // SAFETY: the pointer and length describe `address`, which outlives the call.
        check(unsafe {
            libc::bind(
                fd.as_raw_fd(),
                std::ptr::from_ref(address).cast(),
                size_of::<SockAddrL2>() as libc::socklen_t,
            )
        })
        .map(drop)
    }

    /// `EINPROGRESS` is the normal result on a non-blocking socket.
    fn connect(fd: &OwnedFd, address: &SockAddrL2) -> io::Result<()> {
        // SAFETY: the pointer and length describe `address`, which outlives the call.
        check(unsafe {
            libc::connect(
                fd.as_raw_fd(),
                std::ptr::from_ref(address).cast(),
                size_of::<SockAddrL2>() as libc::socklen_t,
            )
        })
        .map(drop)
    }

    /// The asynchronous result of a connect that returned `EINPROGRESS`.
    fn take_error(fd: &OwnedFd) -> io::Result<Option<io::Error>> {
        let mut error: libc::c_int = 0;
        let mut length = size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `error` and `length` are valid for writes of the sizes passed.
        check(unsafe {
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&raw mut error).cast(),
                &raw mut length,
            )
        })?;
        Ok((error != 0).then(|| io::Error::from_raw_os_error(error)))
    }

    fn recv(fd: &OwnedFd, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the pointer and length describe `buffer`, which is valid for writes.
        let received =
            unsafe { libc::recv(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len(), 0) };
        usize::try_from(received).map_err(|_negative| io::Error::last_os_error())
    }

    fn send(fd: &OwnedFd, buffer: &[u8]) -> io::Result<usize> {
        // SAFETY: the pointer and length describe `buffer`, which is valid for reads.
        let sent = unsafe {
            libc::send(
                fd.as_raw_fd(),
                buffer.as_ptr().cast(),
                buffer.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        usize::try_from(sent).map_err(|_negative| io::Error::last_os_error())
    }

    /// One connected L2CAP channel. Dropping the last reference closes it.
    #[derive(Debug)]
    pub(super) struct Socket(AsyncFd<OwnedFd>);

    impl Socket {
        /// A channel whose far end is the returned stream.
        #[cfg(test)]
        pub(super) fn pair() -> io::Result<(Self, std::os::unix::net::UnixStream)> {
            let (ours, unit) = std::os::unix::net::UnixStream::pair()?;
            ours.set_nonblocking(true)?;
            // SAFETY: The private field owns the fd and never exposes mutable access to it.
            let socket = unsafe { AsyncFd::register(ours.into()) }?;
            Ok((Self(socket), unit))
        }

        pub(super) async fn connect(address: [u8; 6], channel: Channel) -> io::Result<Self> {
            let fd = socket()?;
            bind(&fd, &SockAddrL2::new(0, BDADDR_ANY, BDADDR_LE_PUBLIC))?;
            require_medium_security(&fd)?;
            // SAFETY: The private field owns the fd and never exposes mutable access to it.
            let socket = unsafe { AsyncFd::register(fd) }?;
            let peer = SockAddrL2::new(psm(channel), address, BDADDR_LE_RANDOM);
            match connect(socket.get_ref(), &peer) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::EINPROGRESS) => {
                    // Preserve write readiness for the first send.
                    drop(socket.writable().await?);
                    if let Some(e) = take_error(socket.get_ref())? {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
            Ok(Self(socket))
        }

        pub(super) async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0
                .async_io(Interest::READABLE, |fd| recv(fd, buffer))
                .await
        }

        pub(super) async fn send(&self, sdu: &[u8]) -> io::Result<usize> {
            self.0
                .async_io(Interest::WRITABLE, |fd| send(fd, sdu))
                .await
        }
    }
}

/// Both channels of an established link.
#[derive(Debug)]
pub(super) struct L2capLink {
    control: Socket,
    data: Socket,
}

#[cfg(test)]
impl L2capLink {
    /// A link without Bluetooth, and the unit's ends of its control and data channel.
    pub(super) fn pair() -> io::Result<(Self, [std::os::unix::net::UnixStream; 2])> {
        let (control, unit_control) = Socket::pair()?;
        let (data, unit_data) = Socket::pair()?;
        Ok((Self { control, data }, [unit_control, unit_data]))
    }
}

/// Opens the control channel, then the data channel (the unit accepts them in that
/// order). Dropping the result closes the link.
pub(super) async fn connect(address: [u8; 6]) -> Result<L2capLink> {
    let open = async |channel| {
        tokio::time::timeout(CONNECT_TIMEOUT, Socket::connect(address, channel))
            .await
            .map_err(|_elapsed| Error::Bluetooth(io::ErrorKind::TimedOut.into()))?
            .map_err(Error::Bluetooth)
    };
    let control = open(Channel::Control).await?;
    let data = open(Channel::Data).await?;
    debug!("l2cap: both channels open to {address:02x?}");
    Ok(L2capLink { control, data })
}

/// Starts the reader and writer of `link`. Both end, and close the sockets, when
/// `cancel` fires, when the unit closes a channel, or on an I/O error, and then
/// cancel `cancel` themselves.
pub(super) fn spawn(
    link: L2capLink,
    writer_rx: mpsc::Receiver<Vec<u8>>,
    incoming_tx: mpsc::Sender<super::transport::Incoming>,
    cancel: &CancellationToken,
) {
    let L2capLink { control, data } = link;
    let (control, data) = (Arc::new(control), Arc::new(data));
    tokio::spawn(write_transfers(
        Arc::clone(&control),
        writer_rx,
        cancel.clone(),
    ));
    tokio::spawn(read_transfers(control, data, incoming_tx, cancel.clone()));
}

async fn read_transfers(
    control: Arc<Socket>,
    data: Arc<Socket>,
    incoming_tx: mpsc::Sender<super::transport::Incoming>,
    cancel: CancellationToken,
) {
    let mut control_buffer = vec![0; RECV_BUFFER_SIZE];
    let mut data_buffer = vec![0; RECV_BUFFER_SIZE];
    loop {
        let (channel, received) = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = incoming_tx.closed() => break,
            received = control.recv(&mut control_buffer) => (Channel::Control, received),
            received = data.recv(&mut data_buffer) => (Channel::Data, received),
        };
        let length = match received {
            // A zero-length read is the kernel's end of file; the unit sends no empty SDUs.
            Ok(0) => {
                info!("l2cap {channel:?} channel closed by the unit");
                break;
            }
            Ok(length) => length,
            Err(e) => {
                warn!("l2cap {channel:?} receive failed: {e}");
                break;
            }
        };
        let sdu = match channel {
            Channel::Control => &control_buffer[..length],
            Channel::Data => &data_buffer[..length],
        };
        tokio::select! {
            () = cancel.cancelled() => break,
            result = incoming_tx.send((channel, sdu.to_vec())) => if result.is_err() { break; },
        }
    }
    cancel.cancel();
    info!("l2cap reader exits");
}

async fn write_transfers(
    control: Arc<Socket>,
    mut writer_rx: mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
) {
    loop {
        let sdu = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            sdu = writer_rx.recv() => match sdu {
                Some(sdu) => sdu,
                None => break,
            },
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            result = control.send(&sdu) => result,
        };
        match result {
            Ok(_) => {}
            // Larger than the unit's MTU: this transfer can never be sent, the link is fine.
            Err(e) if e.raw_os_error() == Some(libc::EMSGSIZE) => {
                warn!(
                    "l2cap control transfer of {} bytes exceeds the MTU",
                    sdu.len()
                );
            }
            Err(e) => {
                error!("l2cap control send failed: {e}");
                break;
            }
        }
    }
    cancel.cancel();
    info!("l2cap writer exits");
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn sockaddr_l2_matches_the_kernel_layout() {
        assert_eq!(size_of::<SockAddrL2>(), 14);
        assert_eq!(offset_of!(SockAddrL2, l2_family), 0);
        assert_eq!(offset_of!(SockAddrL2, l2_psm), 2);
        assert_eq!(offset_of!(SockAddrL2, l2_bdaddr), 4);
        assert_eq!(offset_of!(SockAddrL2, l2_cid), 10);
        assert_eq!(offset_of!(SockAddrL2, l2_bdaddr_type), 12);
    }

    #[test]
    fn sockaddr_keeps_address_order_and_stores_psm_little_endian() {
        let address = [0x01, 0x02, 0x03, 0x04, 0x05, 0xC6];
        let sockaddr = SockAddrL2::new(PSM_CONTROL, address, BDADDR_LE_RANDOM);
        assert_eq!(sockaddr.l2_bdaddr, address);
        assert_eq!(sockaddr.l2_psm.to_ne_bytes(), [0x80, 0x00]);
        assert_eq!(sockaddr.l2_cid, 0);
        assert_eq!(sockaddr.l2_bdaddr_type, BDADDR_LE_RANDOM);
        assert_eq!(i32::from(sockaddr.l2_family), libc::AF_BLUETOOTH);
    }

    #[test]
    fn channels_map_to_their_psms() {
        assert_eq!(psm(Channel::Control), 0x0080);
        assert_eq!(psm(Channel::Data), 0x0081);
    }
}
