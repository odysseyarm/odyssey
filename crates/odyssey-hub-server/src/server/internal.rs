//! The `Internal` RPCs for the Odyssey app and support tools: zeroing, accessories,
//! images, OTA, unit config, pairing, bonds, transport mode and naming.
//!
//! They carry no compatibility promise. Most forward a command to a unit's handler or a
//! dongle's hub manager and wait for its answer.

use std::sync::Arc;

use futures::stream::BoxStream;
use nalgebra::Point2;
use odyssey_hub_common as common;
use odyssey_hub_common::config::{ScreenGroupChange, ScreenGroupId};
use odyssey_hub_server_interface::internal_server::Internal;
use odyssey_hub_server_interface::{
    AutoExposureReply, Bond, CancelDonglePairingRequest, CancelPairingRequest,
    ChooseScreensRequest, ClearBondRequest, ClearDongleBondsRequest, Device, DongleListReply,
    EmptyReply, EmptyRequest, ExchangeOtaReply, ExchangeOtaRequest, ExposureMode, ListBondsReply,
    ListBondsRequest, MarkerOtaReply, MarkerOtaRequest, MoveAllTrackersRequest,
    MoveTrackersRequest, PairSystemBluetoothReply, PairSystemBluetoothRequest, PairWithDongleReply,
    PairWithDongleRequest, ReadConfigReply, ReadConfigRequest, RemoveBondRequest,
    RemoveScreenGroupRequest, ScreenGroupChangeReply, ScreenGroupListReply, SetDeviceNameRequest,
    SetGroupExposureRequest, SetTrackerExposureRequest, SetTransportModeRequest, SightOffsetReply,
    StartDonglePairingRequest, StartPairingRequest, SubscribeDongleListRequest,
    SystemPairingResult, TrackerScreensReply, TrackingExposurePreset, TransportModeReply,
    UndoScreenGroupChangeRequest, Vector2, WriteConfigRequest, ZeroReply, ZeroRequest,
    camera_from_wire,
};
use odyssey_protocol::image::ImageStreamConfig;
use tokio::sync::mpsc;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Response, Status};

use super::HubServer;
use super::accessory_info::accept;
use super::device_uuid::{requested_trackers, requested_uuid};
use super::hub_server::reply_stream;
use super::rpc_error::RpcError;
use super::service::{ok_empty, request_byte};
use crate::accessories::ResetMarkerModeError;
use crate::device_tasks::{
    DeviceTaskMessage, DongleTaskMessage, SystemPairingOutcome, check_exposure,
};
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::wire_list;

/// The exposure and gain of a request.
fn requested_exposure(
    preset: Option<TrackingExposurePreset>,
) -> Result<common::config::ScreenExposurePreset, RpcError> {
    preset
        .ok_or(RpcError::InvalidField("exposure"))?
        .try_into()
        .map_err(RpcError::InvalidField)
}

impl HubServer {
    /// Brings every connected tracker in line with its group. A tracker that can't follow right
    /// now doesn't stop the others.
    async fn follow_groups(&self) -> Result<(), RpcError> {
        let devices = self.device_list.snapshot();
        let changes = devices.iter().map(|device| async move {
            let task = self.device_task("follow_groups", device.uuid)?;
            task.request(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
                .await
        });
        let reasons: Vec<String> = futures::future::join_all(changes)
            .await
            .into_iter()
            .zip(&devices)
            .filter_map(|(changed, device)| {
                let error: RpcError = changed.err()?;
                Some(format!("{}: {error}", device.name()))
            })
            .collect();
        if reasons.is_empty() {
            return Ok(());
        }
        let reasons = reasons.join(" ");
        Err(RpcError::Failed(format!(
            "Not every connected tracker changed. {reasons}"
        )))
    }

    /// Has the connected trackers follow a change to the groups that is already made and saved.
    async fn changed_groups(
        &self,
        group: ScreenGroupId,
        change: ScreenGroupChange,
    ) -> Result<ScreenGroupChangeReply, RpcError> {
        self.save_screen_groups().await?;
        let problem = self.follow_groups().await.err();
        Ok(ScreenGroupChangeReply {
            group: group.into(),
            change: change.into(),
            problem: problem.map(|error| error.to_string()),
        })
    }

    async fn save_screen_groups(&self) -> Result<(), RpcError> {
        self.screen_groups.save().await.map_err(|error| {
            tracing::warn!(%error, "Could not save the screen groups");
            RpcError::Failed(
                "The change is made, but Odyssey couldn't save it for next time. Make it again to retry.".into(),
            )
        })
    }
}

#[tonic::async_trait]
impl Internal for HubServer {
    type SubscribeAccessoryRadiosStream =
        BoxStream<'static, Result<odyssey_hub_server_interface::AccessoryRadiosReply, Status>>;
    type SubscribeDongleListStream = BoxStream<'static, Result<DongleListReply, Status>>;
    type StreamImagesStream = crate::device_tasks::image_stream::ImageResponseStream;
    type SubscribeScreenGroupListStream = ReceiverStream<Result<ScreenGroupListReply, Status>>;
    type SubscribeTrackerScreensStream = BoxStream<'static, Result<TrackerScreensReply, Status>>;

    async fn rezero(
        &self,
        request: tonic::Request<ZeroRequest>,
    ) -> Result<Response<ZeroReply>, Status> {
        let request = request.into_inner();
        let task = self.device_task("rezero", requested_uuid(request.device)?)?;
        let target = request.target.ok_or(RpcError::MissingField("target"))?;
        let event = request
            .tracking_event
            .map(TryInto::try_into)
            .transpose()
            .map_err(RpcError::MissingField)?;
        let outcome = task
            .request(|reply| DeviceTaskMessage::Zero {
                translation: None,
                target: Point2::new(target.x, target.y),
                tracking_event: event,
                reply,
            })
            .await?;
        Ok(Response::new(outcome.into()))
    }

    async fn subscribe_tracker_screens(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<Self::SubscribeTrackerScreensStream>, Status> {
        let task = self.device_task(
            "subscribe_tracker_screens",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let screens = task
            .request(DeviceTaskMessage::SubscribeTrackerScreens)
            .await?;
        Ok(Response::new(reply_stream(screens, |screens| screens)))
    }

    async fn move_all_trackers(
        &self,
        request: tonic::Request<MoveAllTrackersRequest>,
    ) -> Result<Response<ScreenGroupChangeReply>, Status> {
        let group = request.into_inner().group.into();
        let screens = calibrated_screens(&self.screen_calibrations.load());
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.move_all(group, &screens))
            .map_err(RpcError::ScreenGroup)?;
        Ok(Response::new(self.changed_groups(group, change).await?))
    }

    async fn move_trackers(
        &self,
        request: tonic::Request<MoveTrackersRequest>,
    ) -> Result<Response<ScreenGroupChangeReply>, Status> {
        let request = request.into_inner();
        let trackers = requested_trackers(&request.trackers)?;
        let group = request.group.into();
        let screens = calibrated_screens(&self.screen_calibrations.load());
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.move_trackers(&trackers, group, &screens))
            .map_err(RpcError::ScreenGroup)?;
        Ok(Response::new(self.changed_groups(group, change).await?))
    }

    async fn choose_screens(
        &self,
        request: tonic::Request<ChooseScreensRequest>,
    ) -> Result<Response<ScreenGroupChangeReply>, Status> {
        let request = request.into_inner();
        let trackers = requested_trackers(&request.trackers)?;
        let chosen = request
            .screen_ids
            .iter()
            .map(|id| {
                (*id)
                    .try_into()
                    .map_err(|_error| RpcError::InvalidField("screen_ids"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let screens = calibrated_screens(&self.screen_calibrations.load());
        let (group, change) = self
            .screen_groups
            .change(|groups| {
                groups.choose_screens(&trackers, &chosen, &screens)?;
                Ok(groups.group_of(trackers[0]).unwrap_or_default())
            })
            .map_err(RpcError::ScreenGroup)?;
        Ok(Response::new(self.changed_groups(group, change).await?))
    }

    async fn check_screens(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task =
            self.device_task("check_screens", requested_uuid(Some(request.into_inner()))?)?;
        task.request(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn subscribe_screen_group_list(
        &self,
        request: tonic::Request<EmptyRequest>,
    ) -> Result<Response<Self::SubscribeScreenGroupListStream>, Status> {
        let _ = request;
        let mut groups = self.screen_groups.subscribe();
        let mut calibrations = self.screen_calibrations.subscribe();
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let mut sent = None;
            loop {
                let (current, screens) = (
                    Arc::clone(&groups.borrow_and_update()),
                    Arc::clone(&calibrations.borrow_and_update()),
                );
                // Finding out which marker to move takes a while.
                let list = tokio::task::spawn_blocking(move || wire_list(&current, &screens));
                let Ok(list) = list.await else { break };
                if sent.as_ref() != Some(&list) {
                    if tx.send(Ok(list.clone())).await.is_err() {
                        break;
                    }
                    sent = Some(list);
                }
                tokio::select! {
                    () = tx.closed() => break,
                    changed = groups.changed() => if changed.is_err() { break; },
                    changed = calibrations.changed() => if changed.is_err() { break; },
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn remove_screen_group(
        &self,
        request: tonic::Request<RemoveScreenGroupRequest>,
    ) -> Result<Response<ScreenGroupChangeReply>, Status> {
        let id = request.into_inner().id.into();
        let screens = calibrated_screens(&self.screen_calibrations.load());
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.remove_group(id, &screens))
            .map_err(RpcError::ScreenGroup)?;
        Ok(Response::new(self.changed_groups(id, change).await?))
    }

    async fn undo_screen_group_change(
        &self,
        request: tonic::Request<UndoScreenGroupChangeRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        self.screen_groups
            .undo(request.into_inner().change.into())
            .map_err(RpcError::ScreenGroup)?;
        self.save_screen_groups().await?;
        self.follow_groups().await?;
        Ok(ok_empty())
    }

    async fn undo_zero_change(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<ZeroReply>, Status> {
        let uuid = requested_uuid(Some(request.into_inner()))?;
        let task = self.device_task("undo_zero_change", uuid)?;
        let outcome = task.request(DeviceTaskMessage::UndoZeroChange).await?;
        Ok(Response::new(outcome.into()))
    }

    async fn set_exposure_mode(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::SetExposureModeRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let mode = ExposureMode::try_from(request.mode)
            .map_err(|_unknown| RpcError::InvalidField("exposure mode"))?
            .into();
        let task = self.device_task("set_exposure_mode", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
            .await?;
        Ok(ok_empty())
    }

    async fn set_tracker_exposure(
        &self,
        request: tonic::Request<SetTrackerExposureRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let preset = requested_exposure(request.preset)?;
        let task = self.device_task("set_tracker_exposure", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::SetOwnExposure { preset, reply })
            .await?;
        Ok(ok_empty())
    }

    async fn set_group_exposure(
        &self,
        request: tonic::Request<SetGroupExposureRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let preset = requested_exposure(request.preset)?;
        check_exposure(preset).map_err(|error| Status::invalid_argument(error.to_string()))?;
        let screens = calibrated_screens(&self.screen_calibrations.load());
        self.screen_groups
            .edit(|groups| groups.set_exposure(request.group.into(), preset, &screens))
            .map_err(RpcError::ScreenGroup)?;
        self.save_screen_groups().await?;
        self.follow_groups().await?;
        Ok(ok_empty())
    }

    async fn get_auto_exposure(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<AutoExposureReply>, Status> {
        let task = self.device_task(
            "get_auto_exposure",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let enabled = task
            .request(|reply| DeviceTaskMessage::GetAutoExposure { reply })
            .await?;
        Ok(Response::new(AutoExposureReply { enabled }))
    }

    async fn get_sight_offset(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<SightOffsetReply>, Status> {
        let task = self.device_task(
            "get_sight_offset",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let origin = task.request(DeviceTaskMessage::GetSightOffset).await?;
        Ok(Response::new(SightOffsetReply {
            origin_m: origin.map(|[x, y]| Vector2 { x, y }),
        }))
    }

    async fn get_accessory_radios(
        &self,
        request: tonic::Request<EmptyRequest>,
    ) -> Result<Response<odyssey_hub_server_interface::AccessoryRadiosReply>, Status> {
        let _ = request;
        Ok(Response::new(
            self.accessory_radios.snapshots.borrow().clone().into(),
        ))
    }

    async fn subscribe_accessory_radios(
        &self,
        request: tonic::Request<EmptyRequest>,
    ) -> Result<Response<Self::SubscribeAccessoryRadiosStream>, Status> {
        let _ = request;
        Ok(Response::new(reply_stream(
            self.accessory_radios.snapshots.subscribe(),
            Into::into,
        )))
    }

    async fn enroll_accessory(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::EnrollAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let (address, mut info): ([u8; 6], common::accessory::AccessoryInfo) = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        accept(&mut info, None).map_err(Status::invalid_argument)?;
        info.radio = self
            .accessory_radios
            .enroll(address, info.clone())
            .await
            .map_err(Status::failed_precondition)?;
        let editing = self.accessory_config_lock.lock().await;
        let mut accessories = self.accessory_info_sender.borrow().clone();
        accessories.insert(address, info);
        self.store_accessory_info(&editing, accessories).await?;
        Ok(ok_empty())
    }

    async fn reset_marker_mode(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::ResetMarkerModeRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let address: [u8; 6] = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        let configured = self.accessory_info_sender.borrow().clone();
        self.accessory_radios
            .reset_marker_mode(address, &configured)
            .await
            .map_err(|error| match error {
                ResetMarkerModeError::NotConfigured => Status::not_found(error.to_string()),
                ResetMarkerModeError::NotMarker | ResetMarkerModeError::Failed(_) => {
                    Status::failed_precondition(error.to_string())
                }
            })?;
        Ok(ok_empty())
    }
    async fn update_marker_ota(
        &self,
        request: tonic::Request<MarkerOtaRequest>,
    ) -> Result<Response<MarkerOtaReply>, Status> {
        let (address, desktop_version): ([u8; 6], String) = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        let desktop_version = semver::Version::parse(&desktop_version).map_err(|error| {
            Status::invalid_argument(format!("invalid desktop version: {error}"))
        })?;
        let configured = self.accessory_info_sender.borrow().clone();
        let version = self
            .accessory_radios
            .update_marker_ota(address, &configured, desktop_version)
            .await
            .map_err(Status::failed_precondition)?;
        Ok(Response::new(MarkerOtaReply { version }))
    }

    async fn bring_to_front(
        &self,
        request: tonic::Request<EmptyRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let _ = request;
        if let Err(e) = self.app_message_sender.send(crate::Message::BringToFront) {
            tracing::error!("Failed to send BringToFront message: {}", e);
            return Err(Status::internal("Failed to bring window to front"));
        }
        Ok(ok_empty())
    }

    async fn stream_images(
        &self,
        request: tonic::Request<
            tonic::Streaming<odyssey_hub_server_interface::StreamImagesRequest>,
        >,
    ) -> Result<Response<Self::StreamImagesStream>, Status> {
        let mut requests = request.into_inner();
        let request = requests
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("missing image stream request"))?;
        let camera = camera_from_wire(request.camera)
            .ok_or_else(|| Status::invalid_argument("invalid image camera"))?;
        let fps = u8::try_from(request.fps)
            .ok()
            .filter(|fps| ImageStreamConfig::FPS.contains(fps))
            .ok_or_else(|| Status::invalid_argument("image FPS must be between 1 and 15"))?;
        let task = self.device_task("stream_images", requested_uuid(request.device)?)?;
        let stream = task
            .request(|reply| DeviceTaskMessage::StartImages {
                config: ImageStreamConfig { camera, fps },
                renewals: crate::device_tasks::ImageRenewals(Box::pin(
                    requests.map_while(|renewal| renewal.ok().map(drop)),
                )),
                reply,
            })
            .await??;
        Ok(Response::new(stream))
    }

    async fn reboot_device(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task =
            self.device_task("reboot_device", requested_uuid(Some(request.into_inner()))?)?;
        task.request(|reply| DeviceTaskMessage::Reboot { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn exchange_ota(
        &self,
        request: tonic::Request<ExchangeOtaRequest>,
    ) -> Result<Response<ExchangeOtaReply>, Status> {
        let ExchangeOtaRequest { device, data } = request.into_inner();
        odyssey_protocol::ota::Request::decode(&data)
            .map_err(|_decode_error| Status::invalid_argument("malformed OTA frame"))?;
        let task = self.device_task("exchange_ota", requested_uuid(device)?)?;
        let status = task
            .request(|reply| DeviceTaskMessage::OtaExchange { frame: data, reply })
            .await?;
        Ok(Response::new(ExchangeOtaReply {
            data: status.to_vec(),
        }))
    }

    async fn write_ota_object(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::WriteOtaObjectRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let task = self.device_task("write_ota_object", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::WriteOtaObject {
            total: request.total,
            offset: request.offset,
            bytes: request.bytes,
            crc: request.crc,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn read_config(
        &self,
        request: tonic::Request<ReadConfigRequest>,
    ) -> Result<Response<ReadConfigReply>, Status> {
        let inner = request.into_inner();
        let kind = request_byte(inner.kind, 1, "config kind")?;
        let task = self.device_task("read_config", requested_uuid(inner.device)?)?;
        let value = task
            .request(|reply| DeviceTaskMessage::ReadConfig { kind, reply })
            .await?;
        Ok(Response::new(ReadConfigReply {
            value: u32::from(value),
        }))
    }

    async fn write_config(
        &self,
        request: tonic::Request<WriteConfigRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let inner = request.into_inner();
        let kind = request_byte(inner.kind, 1, "config kind")?;
        let value = request_byte(inner.value, u8::MAX, "config value")?;
        let task = self.device_task("write_config", requested_uuid(inner.device)?)?;
        task.request(|reply| DeviceTaskMessage::WriteConfig { kind, value, reply })
            .await?;
        Ok(ok_empty())
    }

    async fn start_pairing(
        &self,
        request: tonic::Request<StartPairingRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let inner = request.into_inner();
        let uuid = requested_uuid(inner.device)?;
        tracing::info!("start_pairing RPC for device {uuid:02x?}");
        let task = self.device_task("start_pairing", uuid)?;
        task.request(|reply| DeviceTaskMessage::StartPairing {
            timeout_ms: inner.timeout_ms,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn cancel_pairing(
        &self,
        request: tonic::Request<CancelPairingRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let uuid = requested_uuid(request.into_inner().device)?;
        tracing::info!("cancel_pairing RPC for device {uuid:02x?}");
        let task = self.device_task("cancel_pairing", uuid)?;
        task.request(|reply| DeviceTaskMessage::CancelPairing { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn clear_bond(
        &self,
        request: tonic::Request<ClearBondRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let uuid = requested_uuid(request.into_inner().device)?;
        tracing::info!("clear_bond RPC for device {uuid:02x?}");
        let task = self.device_task("clear_bond", uuid)?;
        task.request(|reply| DeviceTaskMessage::ClearBond { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn list_bonds(
        &self,
        request: tonic::Request<ListBondsRequest>,
    ) -> Result<Response<ListBondsReply>, Status> {
        let uuid = requested_uuid(request.into_inner().device)?;
        let task = self.device_task("list_bonds", uuid)?;
        let bonds = task
            .request(|reply| DeviceTaskMessage::ListBonds { reply })
            .await?;
        Ok(Response::new(ListBondsReply {
            bonds: bonds
                .into_iter()
                .map(|bond| Bond {
                    bd_addr: bond.bd_addr.to_vec(),
                    connected: bond.connected,
                    this_computer: bond.this_computer,
                })
                .collect(),
        }))
    }

    async fn remove_bond(
        &self,
        request: tonic::Request<RemoveBondRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let RemoveBondRequest { device, bd_addr } = request.into_inner();
        let uuid = requested_uuid(device)?;
        let bd_addr = bd_addr
            .try_into()
            .map_err(|_wrong_length| RpcError::InvalidField("bd_addr length (expected 6 bytes)"))?;
        tracing::info!("remove_bond RPC for device {uuid:02x?}: {bd_addr:02x?}");
        let task = self.device_task("remove_bond", uuid)?;
        task.request(|reply| DeviceTaskMessage::RemoveBond { bd_addr, reply })
            .await?;
        Ok(ok_empty())
    }

    async fn pair_system_bluetooth(
        &self,
        request: tonic::Request<PairSystemBluetoothRequest>,
    ) -> Result<Response<PairSystemBluetoothReply>, Status> {
        let PairSystemBluetoothRequest { device, timeout_ms } = request.into_inner();
        let uuid = requested_uuid(device)?;
        tracing::info!("pair_system_bluetooth RPC for device {uuid:02x?}");
        let task = self.device_task("pair_system_bluetooth", uuid)?;
        let outcome = task
            .request(|reply| DeviceTaskMessage::PairSystemBluetooth { timeout_ms, reply })
            .await?;
        let result = match outcome {
            SystemPairingOutcome::Paired => SystemPairingResult::Paired,
            SystemPairingOutcome::BondsFull => SystemPairingResult::BondsFull,
            SystemPairingOutcome::Timeout => SystemPairingResult::Timeout,
            SystemPairingOutcome::Cancelled => SystemPairingResult::Cancelled,
            SystemPairingOutcome::NotBleMode => SystemPairingResult::NotBleMode,
        };
        Ok(Response::new(PairSystemBluetoothReply {
            result: result.into(),
        }))
    }

    async fn set_transport_mode(
        &self,
        request: tonic::Request<SetTransportModeRequest>,
    ) -> Result<Response<TransportModeReply>, Status> {
        let inner = request.into_inner();
        let uuid = requested_uuid(inner.device)?;
        tracing::info!(
            "set_transport_mode RPC for device {uuid:02x?}, usb_mode={}",
            inner.usb_mode
        );
        let task = self.device_task("set_transport_mode", uuid)?;
        let usb_mode = task
            .request(|reply| DeviceTaskMessage::SetTransportMode {
                usb_mode: inner.usb_mode,
                reply,
            })
            .await
            .inspect_err(|error| tracing::warn!("set_transport_mode: {error}"))?;
        tracing::info!("set_transport_mode: reply ok usb_mode={usb_mode}");
        Ok(Response::new(TransportModeReply { usb_mode }))
    }

    async fn subscribe_dongle_list(
        &self,
        request: tonic::Request<SubscribeDongleListRequest>,
    ) -> Result<Response<Self::SubscribeDongleListStream>, Status> {
        let _ = request;
        Ok(Response::new(self.dongle_list_updates()))
    }

    async fn start_dongle_pairing(
        &self,
        request: tonic::Request<StartDonglePairingRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let inner = request.into_inner();
        let task = self.dongle_task(&inner.dongle_id)?;
        task.request(|reply| DongleTaskMessage::StartPairing {
            timeout_ms: inner.timeout_ms,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn pair_with_dongle(
        &self,
        request: tonic::Request<PairWithDongleRequest>,
    ) -> Result<Response<PairWithDongleReply>, Status> {
        let PairWithDongleRequest { device, dongle_id } = request.into_inner();
        let uuid = requested_uuid(device)?;
        tracing::info!("pair_with_dongle RPC for device {uuid:02x?} and dongle {dongle_id}");
        let dongle = self.dongle_task(&dongle_id)?;
        let tracker = self
            .device_task("pair_with_dongle", uuid)?
            .request(|reply| DeviceTaskMessage::PairingLink { reply })
            .await?;
        let paired = dongle
            .request(|reply| DongleTaskMessage::PairTracker { tracker, reply })
            .await?;
        Ok(Response::new(PairWithDongleReply {
            connected_elsewhere: paired.connected_elsewhere,
        }))
    }

    async fn cancel_dongle_pairing(
        &self,
        request: tonic::Request<CancelDonglePairingRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.dongle_task(&request.into_inner().dongle_id)?;
        task.request(|reply| DongleTaskMessage::CancelPairing { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn clear_dongle_bonds(
        &self,
        request: tonic::Request<ClearDongleBondsRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.dongle_task(&request.into_inner().dongle_id)?;
        task.request(|reply| DongleTaskMessage::ClearBonds { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn set_device_name(
        &self,
        request: tonic::Request<SetDeviceNameRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let SetDeviceNameRequest { device, name } = request.into_inner();
        let uuid = requested_uuid(device)?;

        // The firmware stores the name in flash and updates its BLE advertising.
        let task = self.device_task("set_device_name", uuid)?;
        task.request(|reply| DeviceTaskMessage::SetDeviceName {
            name: name.clone(),
            reply,
        })
        .await
        .inspect_err(|error| tracing::warn!("set_device_name: {error}"))?;

        self.device_list.rename(uuid, &name);
        self.device_list_change_sender.send_replace(());

        Ok(ok_empty())
    }
}
