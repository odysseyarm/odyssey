//! Dispatch of HCI commands from the application core to the SoftDevice Controller by opcode.

use bt_hci::cmd::controller_baseband::*;
use bt_hci::cmd::info::*;
use bt_hci::cmd::le::*;
use bt_hci::cmd::link_control::*;
use bt_hci::cmd::status::*;
use bt_hci::cmd::{Cmd, Opcode};
use hci_commands::{Reply, run, run_later};
use nrf_sdc::SoftdeviceController;
use nrf_sdc::vendor::*;

macro_rules! dispatch_cmd {
    (
        $ctrl:expr, $opcode:expr, $payload:expr,
        [ $( $(@ $async:tt)? $ty:ty ),* $(,)? ]
    ) => {
        match $opcode {
            $(
                <$ty as Cmd>::OPCODE =>
                    dispatch_cmd!(@arm $ctrl, $payload, { $($async)? }, $ty),
            )*
            unknown => Reply::unknown(unknown),
        }
    };
    (@arm $ctrl:expr, $payload:expr, {async}, $ty:ty) => {
        run_later::<$ty, _>($ctrl, $payload).await
    };
    (@arm $ctrl:expr, $payload:expr, {}, $ty:ty) => {
        run::<$ty, _>($ctrl, $payload).await
    };
}

/// Runs a command and returns its answer. `@async` marks the commands that the controller only
/// starts.
pub(crate) async fn answer(
    ctrl: &SoftdeviceController<'_>,
    opcode: Opcode,
    payload: &[u8],
) -> Reply {
    dispatch_cmd!(ctrl, opcode, payload, [
        // §7.1 Link Control
        @async Disconnect,
        @async ReadRemoteVersionInformation,

        // §7.3 Controller & Baseband
        Reset,
        SetEventMask,
        ReadTransmitPowerLevel,
        SetControllerToHostFlowControl,
        HostBufferSize,
        SetEventMaskPage2,
        ReadAuthenticatedPayloadTimeout,
        WriteAuthenticatedPayloadTimeout,
        HostNumberOfCompletedPackets<'_>,

        // §7.4 Informational parameters
        ReadLocalVersionInformation,
        // ReadLocalSupportedCmds and LeReadSupportedStates are absent from the nrfxlib 3.x
        // controller library.
        ReadLocalSupportedFeatures,
        ReadBdAddr,

        // §7.5 Status parameters
        ReadRssi,

        // §7.8 LE Controller (legacy and extended)
        LeSetAdvParams,
        LeReadAdvPhysicalChannelTxPower,
        LeSetAdvData,
        LeSetScanResponseData,
        LeSetAdvEnable,
        LeSetScanParams,
        LeSetScanEnable,
        @async LeCreateConn,

        LeSetExtAdvParams,
        LeSetExtAdvParamsV2,
        LeReadMaxAdvDataLength,
        LeReadNumberOfSupportedAdvSets,
        LeRemoveAdvSet,
        LeClearAdvSets,
        LeSetPeriodicAdvParams,
        LeSetPeriodicAdvParamsV2,
        LeSetPeriodicAdvEnable,
        LeSetExtScanEnable,
        @async LePeriodicAdvCreateSync,
        LePeriodicAdvCreateSyncCancel,
        LePeriodicAdvTerminateSync,
        LeAddDeviceToPeriodicAdvList,
        LeRemoveDeviceFromPeriodicAdvList,
        LeClearPeriodicAdvList,
        LeReadPeriodicAdvListSize,
        LeSetPeriodicAdvSyncTransferParams,
        LeSetDefaultPeriodicAdvSyncTransferParams,

        LeSetEventMask,
        LeReadBufferSize,
        LeReadLocalSupportedFeatures,
        LeSetRandomAddr,
        LeCreateConnCancel,
        LeReadFilterAcceptListSize,
        LeClearFilterAcceptList,
        LeAddDeviceToFilterAcceptList,
        LeRemoveDeviceFromFilterAcceptList,
        @async LeConnUpdate,
        LeSetHostChannelClassification,
        LeReadChannelMap,
        @async LeReadRemoteFeatures,
        LeEncrypt,
        LeRand,
        @async LeEnableEncryption,
        LeLongTermKeyRequestReply,
        LeLongTermKeyRequestNegativeReply,
        LeSetDataLength,
        LeReadSuggestedDefaultDataLength,
        LeWriteSuggestedDefaultDataLength,
        LeAddDeviceToResolvingList,
        LeRemoveDeviceFromResolvingList,
        LeClearResolvingList,
        LeReadResolvingListSize,
        LeSetAddrResolutionEnable,
        LeSetResolvablePrivateAddrTimeout,
        LeReadMaxDataLength,
        LeReadPhy,
        LeSetDefaultPhy,
        @async LeSetPhy,
        LeSetAdvSetRandomAddr,
        LeReadTransmitPower,
        LeReadRfPathCompensation,
        LeWriteRfPathCompensation,
        LeSetPrivacyMode,
        LeSetConnectionlessCteTransmitEnable,
        LeConnCteResponseEnable,
        LeReadAntennaInformation,
        LeSetPeriodicAdvReceiveEnable,
        LePeriodicAdvSyncTransfer,
        LePeriodicAdvSetInfoTransfer,
        @async LeRequestPeerSca,
        LeEnhancedReadTransmitPowerLevel,
        @async LeReadRemoteTransmitPowerLevel,
        LeSetPathLossReportingParams,
        LeSetPathLossReportingEnable,
        LeSetTransmitPowerReportingEnable,
        LeSetDataRelatedAddrChanges,
        LeSetHostFeature,
        LeSetHostFeatureV2,

        // Zephyr and Nordic vendor commands
        ZephyrReadVersionInfo,
        ZephyrReadSupportedCommands,
        ZephyrWriteBdAddr,
        ZephyrReadKeyHierarchyRoots,
        ZephyrReadChipTemp,
        ZephyrWriteTxPower,
        ZephyrReadTxPower,

        NordicLlpmModeSet,
        NordicConnUpdate,
        NordicConnEventExtend,
        NordicQosConnEventReportEnable,
        NordicEventLengthSet,
        NordicPeriodicAdvEventLengthSet,
        NordicPeripheralLatencyModeSet,
        NordicWriteRemoteTxPower,
        NordicSetAdvRandomness,
        NordicCompatModeWindowOffsetSet,
        NordicQosChannelSurveyEnable,
        NordicSetPowerControlRequestParams,
        NordicReadAverageRssi,
        NordicCentralAclEventSpacingSet,
        NordicGetNextConnEventCounter,
        NordicAllowParallelConnectionEstablishments,
        NordicMinValOfMaxAclTxPayloadSet,
        NordicIsoReadTxTimestamp,
        NordicBigReservedTimeSet,
        NordicCigReservedTimeSet,
        NordicCisSubeventLengthSet,
        NordicScanChannelMapSet,
        NordicScanAcceptExtAdvPacketsSet,
        NordicSetRolePriority,
        NordicSetEventStartTask,
        NordicConnAnchorPointUpdateEventReportEnable,

        ZephyrReadStaticAddrs,
    ])
}
