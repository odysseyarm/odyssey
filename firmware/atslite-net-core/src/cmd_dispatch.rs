//! Dispatch of HCI commands from the application core to the SoftDevice Controller by opcode.

use bt_hci::cmd::Opcode;
use bt_hci::cmd::controller_baseband::*;
use bt_hci::cmd::info::*;
use bt_hci::cmd::le::*;
use bt_hci::cmd::link_control::*;
use bt_hci::cmd::status::*;
use hci_commands::{Reply, answer};
use nrf_sdc::SoftdeviceController;
use nrf_sdc::vendor::*;

/// Runs a command and returns its answer.
pub(crate) async fn answer(
    ctrl: &SoftdeviceController<'_>,
    opcode: Opcode,
    payload: &[u8],
) -> Reply {
    answer!(ctrl, opcode, payload, [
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
