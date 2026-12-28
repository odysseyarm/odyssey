//! The tracker's network core: it runs the commands of the tracker's host on the simulated
//! controller and answers them with `hci-commands`, as `atslite-net-core` does on Nordic's.

use std::io;

use bt_hci::cmd::controller_baseband::{
    HostBufferSize, Reset, SetControllerToHostFlowControl, SetEventMask, SetEventMaskPage2,
};
use bt_hci::cmd::info::ReadBdAddr;
use bt_hci::cmd::le::{
    LeAddDeviceToFilterAcceptList, LeAddDeviceToResolvingList, LeClearFilterAcceptList,
    LeClearResolvingList, LeConnUpdate, LeLongTermKeyRequestNegativeReply,
    LeLongTermKeyRequestReply, LeReadBufferSize, LeReadFilterAcceptListSize,
    LeReadLocalSupportedFeatures, LeRemoveDeviceFromResolvingList, LeSetAddrResolutionEnable,
    LeSetAdvData, LeSetAdvEnable, LeSetAdvParams, LeSetDataLength, LeSetEventMask,
    LeSetHostFeatureV2, LeSetPrivacyMode, LeSetRandomAddr, LeSetResolvablePrivateAddrTimeout,
    LeSetScanResponseData,
};
use bt_hci::cmd::link_control::Disconnect;
use bt_hci::cmd::{Opcode, OpcodeGroup};
use bt_hci::controller::{Controller, ExternalController};
use bt_hci::data::AclPacket;
use bt_hci::transport::{PacketKind, PacketToController, PacketToHost, Transport, WithIndicator};
use bt_hci::{ControllerToHostPacket, FromHciBytes, ReadHciError};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::channel::Channel;
use hci_commands::answer;

use crate::HostController;

/// Packets that wait on their way between the two cores.
const QUEUE: usize = 16;
/// The host's command queue depth, as in atslite-common.
const HOST_SLOTS: usize = 10;

/// What goes wrong between a host and its controller.
type Fault = bt_hci_serial::Error<io::Error>;

const INVALID: Fault = bt_hci_serial::Error::Read(ReadHciError::InvalidValue);

type Packets = Channel<NoopRawMutex, Vec<u8>, QUEUE>;

/// The two directions between the application core and the network core. Each packet starts with
/// its indicator.
pub(crate) struct Link {
    to_netcore: Packets,
    to_host: Packets,
}

impl Link {
    pub(crate) const fn new() -> Self {
        Self {
            to_netcore: Channel::new(),
            to_host: Channel::new(),
        }
    }

    /// The controller as the tracker's host sees it.
    pub(crate) fn controller(&self) -> ExternalController<Host<'_>, HOST_SLOTS> {
        ExternalController::new(Host(self))
    }

    /// Runs the network core until the controller fails.
    pub(crate) async fn run(&self, controller: &HostController<'_>) -> Fault {
        let from_host = async {
            loop {
                let packet = self.to_netcore.receive().await;
                if let Err(error) = self.serve(controller, &packet).await {
                    return error;
                }
            }
        };
        let from_controller = async {
            loop {
                let mut buffer = match controller.alloc_buf() {
                    Ok(buffer) => buffer,
                    Err(error) => return error,
                };
                match controller.read(&mut buffer).await {
                    Ok(packet) => self.to_host.send(bytes(&packet)).await,
                    Err(error) => return error,
                }
            }
        };
        match select(from_host, from_controller).await {
            Either::First(error) | Either::Second(error) => error,
        }
    }

    async fn serve(&self, controller: &HostController<'_>, packet: &[u8]) -> Result<(), Fault> {
        match packet {
            [1, low, high, _, parameters @ ..] => {
                let opcode = Opcode::new(
                    OpcodeGroup::new(*high >> 2),
                    u16::from_le_bytes([*low, *high & 3]),
                );
                // What the tracker's host sends. It does not start if one of them is missing here.
                let reply = answer!(controller, opcode, parameters, [
                    @async Disconnect,
                    Reset,
                    SetEventMask,
                    SetEventMaskPage2,
                    SetControllerToHostFlowControl,
                    HostBufferSize,
                    ReadBdAddr,
                    LeSetEventMask,
                    LeSetHostFeatureV2,
                    LeSetRandomAddr,
                    LeReadBufferSize,
                    LeReadLocalSupportedFeatures,
                    LeReadFilterAcceptListSize,
                    LeClearFilterAcceptList,
                    LeAddDeviceToFilterAcceptList,
                    LeClearResolvingList,
                    LeAddDeviceToResolvingList,
                    LeRemoveDeviceFromResolvingList,
                    LeSetAddrResolutionEnable,
                    LeSetResolvablePrivateAddrTimeout,
                    LeSetPrivacyMode,
                    LeSetAdvParams,
                    LeSetAdvData,
                    LeSetScanResponseData,
                    LeSetAdvEnable,
                    LeSetDataLength,
                    @async LeConnUpdate,
                    LeLongTermKeyRequestReply,
                    LeLongTermKeyRequestNegativeReply,
                ]);
                self.to_host.send(reply.as_bytes().to_vec()).await;
                Ok(())
            }
            [2, acl @ ..] => {
                let acl = AclPacket::from_hci_bytes_complete(acl).map_err(|_| INVALID)?;
                controller.write_acl_data(&acl).await
            }
            _ => Err(INVALID),
        }
    }
}

/// A packet of the controller as the network core passes it on.
fn bytes(packet: &ControllerToHostPacket<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    match packet {
        ControllerToHostPacket::Event(event) => {
            bytes.extend([
                PacketKind::Event as u8,
                event.kind.0,
                event.data.len() as u8,
            ]);
            bytes.extend(event.data);
        }
        ControllerToHostPacket::Acl(acl) => {
            bytes.push(PacketKind::AclData as u8);
            let Ok(()) = PacketToController::write_hci(acl, &mut bytes);
        }
        ControllerToHostPacket::Sync(_) | ControllerToHostPacket::Iso(_) => {
            unreachable!("the tracker has no audio")
        }
    }
    bytes
}

/// The transport of the application core.
pub(crate) struct Host<'l>(&'l Link);

impl embedded_io::ErrorType for Host<'_> {
    type Error = Fault;
}

impl Transport for Host<'_> {
    async fn read<'a, P: PacketToHost<'a>>(&self, rx: &'a mut [u8]) -> Result<P, Fault> {
        let packet = self.0.to_host.receive().await;
        let mut data = packet.as_slice();
        let kind = PacketKind::read(&mut data)?;
        Ok(P::read_hci(kind, &mut data, rx)?)
    }

    async fn write<P: PacketToController>(&self, tx: &P) -> Result<(), Fault> {
        let mut packet = Vec::new();
        let Ok(()) = WithIndicator::new(tx).write_hci(&mut packet);
        self.0.to_netcore.send(packet).await;
        Ok(())
    }
}
