//! Runs HCI commands on a Bluetooth controller that is a library, and answers each one.
//!
//! A controller behind HCI confirms every command with an event. Nordic's controller is called as
//! a function instead and only returns the outcome, so whoever forwards commands to it has to make
//! that event. The host sends one command at a time: a single missing answer stops all
//! commands after it, and with them Bluetooth.
//!
//! [`run`] and [`run_later`] therefore return a [`Reply`] for every outcome, errors included. The
//! bounds pick the right one for a command: [`SyncCmd`] or [`AsyncCmd`].

#![cfg_attr(not(test), no_std)]

#[doc(hidden)]
pub use bt_hci::cmd::Cmd;
use bt_hci::cmd::{AsyncCmd, CmdReturnBuf, Error, Opcode, SyncCmd};
use bt_hci::controller::{ControllerCmdAsync, ControllerCmdSync};
use bt_hci::event::{CommandComplete, CommandStatus, EventParams};
use bt_hci::param::{Error as HciError, Status};
use bt_hci::{AsHciBytes, FromHciBytes, PacketKind};

/// Packet indicator, event code, parameter length and the longest parameters.
const REPLY_MAX: usize = 3 + 255;

/// How many commands the host may send after an answer. It gets back the one it used.
const CREDITS: u8 = 1;

/// The event that answers a command, as an H4 packet.
#[derive(Clone, Copy, Debug)]
#[must_use = "the host waits for the answer before it sends another command"]
pub struct Reply {
    bytes: [u8; REPLY_MAX],
    len: usize,
}

impl Reply {
    /// The answer to a command that nobody knows.
    pub fn unknown(opcode: Opcode) -> Self {
        Self::complete(opcode, HciError::UNKNOWN_CMD.to_status(), 0, &[])
    }

    /// The packet, starting with its indicator.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&self.bytes)
    }

    /// Command Complete with `values` as the return parameters, padded with zeros to `len`.
    fn complete(opcode: Opcode, status: Status, len: usize, values: &[u8]) -> Self {
        let [low, high] = opcode.to_raw().to_le_bytes();
        Self::event(
            CommandComplete::EVENT_CODE,
            [CREDITS, low, high, status.into_inner()],
            len,
            values,
        )
    }

    /// Command Status: the command has started, or was refused.
    fn status(opcode: Opcode, status: Status) -> Self {
        let [low, high] = opcode.to_raw().to_le_bytes();
        Self::event(
            CommandStatus::EVENT_CODE,
            [status.into_inner(), CREDITS, low, high],
            0,
            &[],
        )
    }

    fn event(code: u8, start: [u8; 4], len: usize, values: &[u8]) -> Self {
        let [a, b, c, d] = start;
        let mut bytes = [0; REPLY_MAX];
        let head = [
            PacketKind::Event as u8,
            code,
            (start.len() + len) as u8,
            a,
            b,
            c,
            d,
        ];
        for (to, from) in bytes.iter_mut().zip(head.iter().chain(values)) {
            *to = *from;
        }
        Self {
            bytes,
            len: head.len() + len,
        }
    }
}

/// Runs the command with `opcode` if it is in the list, and returns its [`Reply`]. `@async` marks
/// the commands that the controller only starts. The wrong mark does not compile.
#[macro_export]
macro_rules! answer {
    (
        $controller:expr, $opcode:expr, $parameters:expr,
        [ $( $(@ $async:tt)? $command:ty ),* $(,)? ]
    ) => {
        match $opcode {
            $(
                <$command as $crate::Cmd>::OPCODE =>
                    $crate::answer!(@run { $($async)? } $command, $controller, $parameters),
            )*
            unknown => $crate::Reply::unknown(unknown),
        }
    };
    (@run {async} $command:ty, $controller:expr, $parameters:expr) => {
        $crate::run_later::<$command, _>($controller, $parameters).await
    };
    (@run {} $command:ty, $controller:expr, $parameters:expr) => {
        $crate::run::<$command, _>($controller, $parameters).await
    };
}

/// Runs a command that is done when `controller` returns.
pub async fn run<'a, T, C>(controller: &C, parameters: &'a [u8]) -> Reply
where
    T: SyncCmd + From<<T as Cmd>::Params>,
    T::Params: FromHciBytes<'a>,
    T::Return: AsHciBytes,
    T::Handle: AsHciBytes,
    C: ControllerCmdSync<T>,
{
    let command = match command::<T>(parameters) {
        Ok(command) => command,
        Err(status) => return Reply::status(T::OPCODE, status),
    };
    let len = <T::ReturnBuf as CmdReturnBuf>::LEN;
    match command.exec(controller).await {
        Ok(values) => Reply::complete(T::OPCODE, Status::SUCCESS, len, values.as_hci_bytes()),
        // The handle tells the host which command failed.
        Err(error) => Reply::complete(
            T::OPCODE,
            refusal(&error),
            len,
            command.param_handle().as_hci_bytes(),
        ),
    }
}

/// Runs a command that `controller` only starts. Its own event reports the end.
pub async fn run_later<'a, T, C>(controller: &C, parameters: &'a [u8]) -> Reply
where
    T: AsyncCmd + From<<T as Cmd>::Params>,
    T::Params: FromHciBytes<'a>,
    C: ControllerCmdAsync<T>,
{
    let status = match command::<T>(parameters) {
        Ok(command) => match command.exec(controller).await {
            Ok(()) => Status::SUCCESS,
            Err(error) => refusal(&error),
        },
        Err(status) => status,
    };
    Reply::status(T::OPCODE, status)
}

fn command<'a, T>(parameters: &'a [u8]) -> Result<T, Status>
where
    T: Cmd + From<<T as Cmd>::Params>,
    T::Params: FromHciBytes<'a>,
{
    T::Params::from_hci_bytes_complete(parameters)
        .map(T::from)
        .map_err(|_| HciError::INVALID_HCI_PARAMETERS.to_status())
}

fn refusal<E>(error: &Error<E>) -> Status {
    match error {
        Error::Hci(error) => error.to_status(),
        Error::Io(_) => HciError::HARDWARE_FAILURE.to_status(),
    }
}

#[cfg(test)]
mod tests;
