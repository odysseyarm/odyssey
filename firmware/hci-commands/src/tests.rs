use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::poll_fn;
use std::task::Poll;

use bt_hci::cmd::controller_baseband::Reset;
use bt_hci::cmd::info::ReadBdAddr;
use bt_hci::cmd::le::LeSetDataLength;
use bt_hci::cmd::link_control::Disconnect;
use bt_hci::controller::{Controller, ExternalController};
use bt_hci::data::{AclPacket, IsoPacket, SyncPacket};
use bt_hci::param::{BdAddr, ConnHandle, DisconnectReason};
use bt_hci::{ControllerToHostPacket, ReadHciError};
use bt_hci_transport::{PacketToController, PacketToHost, Transport};
use embassy_futures::select::{Either, select};
use embassy_futures::{block_on, poll_once};

use super::*;

const LINK: u16 = 0x0102;

/// The error of the transport and the library.
#[derive(Debug)]
struct Broken;

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("broken")
    }
}

impl std::error::Error for Broken {}

impl embedded_io::Error for Broken {
    fn kind(&self) -> embedded_io::ErrorKind {
        embedded_io::ErrorKind::Other
    }
}

impl From<ReadHciError<Infallible>> for Broken {
    fn from(_: ReadHciError<Infallible>) -> Self {
        Self
    }
}

/// A controller that is called as a function, like Nordic's.
#[derive(Default)]
struct Library {
    failure: Cell<Option<Failure>>,
}

#[derive(Clone, Copy)]
enum Failure {
    Refused,
    Broken,
}

impl Library {
    fn failing(failure: Failure) -> Self {
        Self {
            failure: Cell::new(Some(failure)),
        }
    }

    fn outcome<T>(&self, value: T) -> Result<T, Error<Broken>> {
        match self.failure.get() {
            None => Ok(value),
            Some(Failure::Refused) => Err(Error::Hci(HciError::UNKNOWN_CONN_IDENTIFIER)),
            Some(Failure::Broken) => Err(Error::Io(Broken)),
        }
    }
}

impl embedded_io::ErrorType for Library {
    type Error = Broken;
}

impl Controller for Library {
    type Buffer<'a> = [u8; 0];

    fn alloc_buf(&self) -> Result<Self::Buffer<'_>, Broken> {
        unreachable!("only commands are tested")
    }

    async fn write_acl_data(&self, _: &AclPacket<'_>) -> Result<(), Broken> {
        unreachable!("only commands are tested")
    }

    async fn write_sync_data(&self, _: &SyncPacket<'_>) -> Result<(), Broken> {
        unreachable!("only commands are tested")
    }

    async fn write_iso_data(&self, _: &IsoPacket<'_>) -> Result<(), Broken> {
        unreachable!("only commands are tested")
    }

    async fn read<'a>(
        &self,
        _: &'a mut Self::Buffer<'_>,
    ) -> Result<ControllerToHostPacket<'a>, Broken> {
        unreachable!("only commands are tested")
    }
}

impl ControllerCmdAsync<Disconnect> for Library {
    async fn exec(&self, _: &Disconnect) -> Result<(), Error<Broken>> {
        self.outcome(())
    }
}

impl ControllerCmdSync<Reset> for Library {
    async fn exec(&self, _: &Reset) -> Result<(), Error<Broken>> {
        self.outcome(())
    }
}

impl ControllerCmdSync<ReadBdAddr> for Library {
    async fn exec(&self, _: &ReadBdAddr) -> Result<BdAddr, Error<Broken>> {
        self.outcome(BdAddr::new([1, 2, 3, 4, 5, 6]))
    }
}

impl ControllerCmdSync<LeSetDataLength> for Library {
    async fn exec(&self, _: &LeSetDataLength) -> Result<ConnHandle, Error<Broken>> {
        self.outcome(ConnHandle::new(LINK))
    }
}

fn disconnect(library: &Library, parameters: &[u8]) -> Reply {
    block_on(run_later::<Disconnect, _>(library, parameters))
}

#[test]
fn a_started_command_is_confirmed() {
    let reply = disconnect(&Library::default(), &[0x02, 0x01, 0x13]);
    assert_eq!(reply.as_bytes(), [0x04, 0x0F, 4, 0, 1, 0x06, 0x04]);
}

#[test]
fn a_command_that_cannot_start_is_refused() {
    for (failure, status) in [(Failure::Refused, 0x02), (Failure::Broken, 0x03)] {
        let reply = disconnect(&Library::failing(failure), &[0x02, 0x01, 0x13]);
        assert_eq!(reply.as_bytes(), [0x04, 0x0F, 4, status, 1, 0x06, 0x04]);
    }
}

#[test]
fn a_finished_command_returns_its_values() {
    let library = Library::default();
    let reply = block_on(run::<Reset, _>(&library, &[]));
    assert_eq!(reply.as_bytes(), [0x04, 0x0E, 4, 1, 0x03, 0x0C, 0]);

    let reply = block_on(run::<ReadBdAddr, _>(&library, &[]));
    assert_eq!(
        reply.as_bytes(),
        [0x04, 0x0E, 10, 1, 0x09, 0x10, 0, 1, 2, 3, 4, 5, 6]
    );
}

#[test]
fn a_failed_command_names_its_link_and_keeps_its_length() {
    for (failure, status) in [(Failure::Refused, 0x02), (Failure::Broken, 0x03)] {
        let library = Library::failing(failure);
        let parameters = [0x02, 0x01, 251, 0, 0x48, 0x08];
        let reply = block_on(run::<LeSetDataLength, _>(&library, &parameters));
        assert_eq!(
            reply.as_bytes(),
            [0x04, 0x0E, 6, 1, 0x22, 0x20, status, 0x02, 0x01]
        );

        let reply = block_on(run::<ReadBdAddr, _>(&library, &[]));
        assert_eq!(
            reply.as_bytes(),
            [0x04, 0x0E, 10, 1, 0x09, 0x10, status, 0, 0, 0, 0, 0, 0]
        );
    }
}

#[test]
fn wrong_parameters_and_unknown_commands_are_refused() {
    let library = Library::default();
    let reply = disconnect(&library, &[0x02]);
    assert_eq!(reply.as_bytes(), [0x04, 0x0F, 4, 0x12, 1, 0x06, 0x04]);
    let reply = block_on(run::<LeSetDataLength, _>(&library, &[0x02]));
    assert_eq!(reply.as_bytes(), [0x04, 0x0F, 4, 0x12, 1, 0x22, 0x20]);

    let reply = Reply::unknown(Disconnect::OPCODE);
    assert_eq!(reply.as_bytes(), [0x04, 0x0E, 4, 1, 0x06, 0x04, 0x01]);
}

/// The way between the host and a [`Library`] behind HCI.
struct Hci {
    library: Library,
    events: RefCell<VecDeque<Reply>>,
}

impl embedded_io::ErrorType for Hci {
    type Error = Broken;
}

impl Transport for Hci {
    async fn read<'a, P: PacketToHost<'a>>(&self, rx: &'a mut [u8]) -> Result<P, Broken> {
        let reply = poll_fn(|_| {
            let next = self.events.borrow_mut().pop_front();
            next.map_or(Poll::Pending, Poll::Ready)
        })
        .await;
        P::read_hci(PacketKind::Event, &mut &reply.as_bytes()[1..], rx).map_err(|_| Broken)
    }

    async fn write<P: PacketToController>(&self, command: &P) -> Result<(), Broken> {
        let mut bytes = Vec::new();
        command.write_hci(&mut bytes).map_err(|_| Broken)?;
        let (opcode, parameters) = (&bytes[..2], &bytes[3..]);
        let reply = match u16::from_le_bytes([opcode[0], opcode[1]]) {
            code if code == Disconnect::OPCODE.to_raw() => {
                run_later::<Disconnect, _>(&self.library, parameters).await
            }
            _ => run::<Reset, _>(&self.library, parameters).await,
        };
        self.events.borrow_mut().push_back(reply);
        Ok(())
    }
}

/// A tracker that ended a connection never became visible again: its host waited for the answer to
/// `Disconnect`, and all other commands waited for that one.
#[test]
fn the_host_goes_on_after_it_ends_a_connection() {
    let host = ExternalController::<_, 2>::new(Hci {
        library: Library::default(),
        events: RefCell::default(),
    });
    let commands = async {
        Disconnect::new(
            ConnHandle::new(LINK),
            DisconnectReason::RemoteUserTerminatedConn,
        )
        .exec(&host)
        .await?;
        Reset::new().exec(&host).await
    };
    let mut buffer = host.alloc_buf().expect("a buffer");
    let mut both = std::pin::pin!(select(commands, host.read(&mut buffer)));
    let done = (0..10).find_map(|_| match poll_once(both.as_mut()) {
        Poll::Ready(Either::First(result)) => Some(result),
        Poll::Ready(Either::Second(_)) => panic!("nothing but answers arrives"),
        Poll::Pending => None,
    });
    assert!(matches!(done, Some(Ok(()))), "still waiting for an answer");
}
