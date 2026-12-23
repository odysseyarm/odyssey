//! The `Internal` RPCs for the Odyssey app and support tools: aim calibration, accessories,
//! images, OTA, unit config, pairing, bonds, transport mode and naming.
//!
//! They carry no compatibility promise. Most forward a command to a unit's handler or a
//! dongle's hub manager and wait for its answer.

use std::sync::Arc;

use nalgebra::{Isometry3, Matrix3, Point2, Point3, Translation3, UnitQuaternion, Vector3};
use odyssey_hub_common as common;
use odyssey_hub_common::config::ScreenPlace;
use odyssey_hub_server_interface::internal_server::Internal;
use odyssey_hub_server_interface::{
    ActivateScreenGroupRequest, AimCalibrationRequest, AimFrame, AutoExposureReply, Bond,
    CancelDonglePairingRequest, CancelPairingRequest, ClearBondRequest, ClearDongleBondsRequest,
    Device, DongleListReply, EmptyReply, EmptyRequest, ExchangeOtaReply, ExchangeOtaRequest,
    ExposureState, GroupExposureUndo, ListBondsReply, ListBondsRequest, MarkerOtaReply,
    MarkerOtaRequest, MarkerView, PairSystemBluetoothReply, PairSystemBluetoothRequest,
    PlaceScreenReply, PlaceScreenRequest, ReadConfigReply, ReadConfigRequest, RemoveBondRequest,
    RemoveScreenGroupRequest, SaveScreenGroupReply, SaveScreenGroupRequest, ScreenGroupListReply,
    ScreenGroupsReply, SetAutoExposureRequest, SetCalibrationExposureRequest, SetDeviceNameRequest,
    SetTransportModeRequest, ShareGroupExposureReply, SightOffsetReply, StartDonglePairingRequest,
    StartPairingRequest, SubscribeDongleListRequest, SystemPairingResult, TrackerExposureUndo,
    TransportModeReply, Vector2, WriteConfigRequest, ZeroRequest, place_screen_request,
};
use tokio::sync::mpsc;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::{ReceiverStream, WatchStream};
use tonic::{Response, Status};

/// Marker views go out at most this often.
const MARKER_VIEW_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

use super::HubServer;
use super::accessory_info::accept;
use super::device_uuid::{requested_uuid, uuid_from_bytes};
use super::hub_server::{SUBSCRIPTION_BUFFER, save_accessory_info};
use super::rpc_error::RpcError;
use super::service::{ok_empty, request_byte, tracking_event_from_proto};
use crate::accessories::ResetMarkerModeError;
use crate::device_tasks::{
    DeviceTaskMessage, DongleTaskMessage, GroupChoice, SystemPairingOutcome, check_exposure,
};
use crate::screen_group_store::{screen_powers, wire_list, wire_mode};

fn marker_power(wire: i32) -> Result<odyssey_common::MarkerPower, RpcError> {
    use odyssey_hub_server_interface::MarkerPower;
    match MarkerPower::try_from(wire) {
        Ok(MarkerPower::Low) => Ok(odyssey_common::MarkerPower::Low),
        Ok(MarkerPower::High) => Ok(odyssey_common::MarkerPower::High),
        Err(_) => Err(RpcError::InvalidField("marker power")),
    }
}

fn exposure_preset(
    wire: &odyssey_hub_server_interface::TrackingExposurePreset,
) -> Result<common::config::ScreenExposurePreset, RpcError> {
    Ok(common::config::ScreenExposurePreset {
        exposure_us: u16::try_from(wire.exposure_us)
            .map_err(|_error| RpcError::InvalidField("exposure"))?,
        gain: u8::try_from(wire.gain).map_err(|_error| RpcError::InvalidField("gain"))?,
    })
}

fn wire_preset(
    preset: common::config::ScreenExposurePreset,
) -> odyssey_hub_server_interface::TrackingExposurePreset {
    odyssey_hub_server_interface::TrackingExposurePreset {
        exposure_us: preset.exposure_us.into(),
        gain: preset.gain.into(),
    }
}

fn wire_undo(before: &common::config::SharedExposure) -> GroupExposureUndo {
    GroupExposureUndo {
        group: before.group,
        preset: before.exposure.map(wire_preset),
        trackers: before
            .trackers
            .iter()
            .map(|tracker| TrackerExposureUndo {
                uuid: tracker.uuid.to_vec(),
                mode: wire_mode(tracker.mode).into(),
                preset: tracker.preset.map(wire_preset),
            })
            .collect(),
    }
}

fn shared_exposure(undo: &GroupExposureUndo) -> Result<common::config::SharedExposure, RpcError> {
    Ok(common::config::SharedExposure {
        group: undo.group,
        exposure: undo.preset.as_ref().map(exposure_preset).transpose()?,
        trackers: undo
            .trackers
            .iter()
            .map(|tracker| {
                Ok(common::config::ReplacedExposure {
                    uuid: tracker
                        .uuid
                        .as_slice()
                        .try_into()
                        .map_err(|_error| RpcError::InvalidField("tracker"))?,
                    mode: exposure_mode(tracker.mode)?,
                    preset: tracker.preset.as_ref().map(exposure_preset).transpose()?,
                })
            })
            .collect::<Result<_, RpcError>>()?,
    })
}

fn exposure_mode(wire: i32) -> Result<common::config::ExposureMode, RpcError> {
    use odyssey_hub_server_interface::ExposureMode;
    match ExposureMode::try_from(wire) {
        Ok(ExposureMode::Group) => Ok(common::config::ExposureMode::Group),
        Ok(ExposureMode::Auto) => Ok(common::config::ExposureMode::Auto),
        Ok(ExposureMode::Fixed) => Ok(common::config::ExposureMode::Fixed),
        Err(_) => Err(RpcError::InvalidField("exposure mode")),
    }
}

fn count<T>(items: impl Iterator<Item = T>) -> u32 {
    u32::try_from(items.count()).unwrap_or(u32::MAX)
}

/// Which connected trackers didn't change, and why.
fn problem(failures: &[([u8; 6], String)]) -> Option<String> {
    let reasons: Vec<&str> = failures.iter().map(|(_, reason)| reason.as_str()).collect();
    (!reasons.is_empty())
        .then(|| format!("Not every connected tracker changed. {}", reasons.join(" ")))
}

impl HubServer {
    /// Has each connected tracker take its exposure from where `mode` says. Returns the ones that
    /// didn't, with their name and why.
    async fn take_exposures(
        &self,
        devices: &[common::device::Device],
        mode: impl Fn([u8; 6]) -> common::config::ExposureMode,
    ) -> Vec<([u8; 6], String)> {
        let changes = devices.iter().map(|device| {
            let mode = mode(device.uuid);
            async move {
                let task = self.device_task("take_exposures", device.uuid)?;
                task.request(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
                    .await
            }
        });
        futures::future::join_all(changes)
            .await
            .into_iter()
            .zip(devices)
            .filter_map(|(changed, device)| {
                let error: RpcError = changed.err()?;
                Some((device.uuid, format!("{}: {error}", device.name())))
            })
            .collect()
    }

    async fn save_screen_groups(&self) -> Result<(), RpcError> {
        self.screen_groups.save().await.map_err(|error| {
            tracing::warn!(%error, "Could not save the screen groups");
            RpcError::TaskFailed(
                "The groups changed, but Odyssey couldn't save them for next time. Make the change again to retry.".into(),
            )
        })
    }
}

#[tonic::async_trait]
impl Internal for HubServer {
    type SubscribeAccessoryRadiosStream =
        ReceiverStream<Result<odyssey_hub_server_interface::AccessoryRadiosReply, Status>>;
    type SubscribeDongleListStream = ReceiverStream<Result<DongleListReply, Status>>;
    type StreamImagesStream = crate::device_tasks::image_stream::ImageResponseStream;
    type HoldCalibrationExposureStream = ReceiverStream<Result<ExposureState, Status>>;
    type SubscribeMarkerViewStream =
        futures::stream::BoxStream<'static, Result<MarkerView, Status>>;
    type SubscribeAimsStream = futures::stream::BoxStream<'static, Result<AimFrame, Status>>;
    type SubscribeScreenGroupListStream = ReceiverStream<Result<ScreenGroupListReply, Status>>;
    type SubscribeScreenGroupsStream =
        futures::stream::BoxStream<'static, Result<ScreenGroupsReply, Status>>;

    async fn rezero(
        &self,
        request: tonic::Request<ZeroRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let task = self.device_task("rezero", requested_uuid(request.device)?)?;
        let target = request.target.ok_or(RpcError::MissingField("target"))?;
        let event = request
            .tracking_event
            .map(tracking_event_from_proto)
            .transpose()?;
        task.send_now(DeviceTaskMessage::Zero(
            None,
            Point2::new(target.x, target.y),
            event,
        ))?;
        Ok(ok_empty())
    }

    async fn subscribe_aims(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<Self::SubscribeAimsStream>, Status> {
        let task = self.device_task(
            "subscribe_aims",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let frames = task.request(DeviceTaskMessage::SubscribeAims).await?;
        let stream = futures::stream::unfold(frames, |mut frames| async move {
            frames.changed().await.ok()?;
            let rays = frames
                .borrow_and_update()
                .rays
                .iter()
                .flatten()
                .map(|p| Vector2 { x: p.x, y: p.y })
                .collect();
            Some((Ok(AimFrame { rays }), frames))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn subscribe_marker_view(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<Self::SubscribeMarkerViewStream>, Status> {
        let task = self.device_task(
            "subscribe_marker_view",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let frames = task.request(DeviceTaskMessage::SubscribeAims).await?;
        let stream = futures::stream::unfold(frames, |mut frames| async move {
            // A picture people read needs about ten frames a second, not the sensor's rate.
            tokio::time::sleep(MARKER_VIEW_INTERVAL).await;
            frames.changed().await.ok()?;
            let spots = frames
                .borrow_and_update()
                .visible
                .iter()
                .map(|p| Vector2 { x: p.x, y: p.y })
                .collect();
            Some((Ok(MarkerView { spots }), frames))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn subscribe_screen_groups(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<Self::SubscribeScreenGroupsStream>, Status> {
        let task = self.device_task(
            "subscribe_screen_groups",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let groups = task
            .request(DeviceTaskMessage::SubscribeScreenGroups)
            .await?;
        Ok(Response::new(Box::pin(WatchStream::new(groups).map(Ok))))
    }

    async fn activate_screen_group(
        &self,
        request: tonic::Request<ActivateScreenGroupRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let choice = match request.group {
            Some(id) => GroupChoice::Id(id),
            None => GroupChoice::Power(marker_power(request.power)?),
        };
        let preset = request.preset.as_ref().map(exposure_preset).transpose()?;
        let task = self.device_task("activate_screen_group", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::ActivateScreenGroup {
            choice,
            preset,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn subscribe_screen_group_list(
        &self,
        request: tonic::Request<EmptyRequest>,
    ) -> Result<Response<Self::SubscribeScreenGroupListStream>, Status> {
        let _ = request;
        let mut groups = self.screen_groups.subscribe();
        let calibrations = Arc::clone(&self.screen_calibrations);
        let (tx, rx) = mpsc::channel(SUBSCRIPTION_BUFFER);
        tokio::spawn(async move {
            let mut sent = None;
            loop {
                let list = wire_list(&groups.borrow_and_update(), &calibrations.load());
                if sent.as_ref() != Some(&list) {
                    if tx.send(Ok(list.clone())).await.is_err() {
                        break;
                    }
                    sent = Some(list);
                }
                // Calibrations are swapped without a signal, so they are looked at as often as
                // the hub looks at their files.
                tokio::select! {
                    () = tx.closed() => break,
                    changed = groups.changed() => if changed.is_err() { break; },
                    () = tokio::time::sleep(crate::screen_watch::POLL_INTERVAL) => {}
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn save_screen_group(
        &self,
        request: tonic::Request<SaveScreenGroupRequest>,
    ) -> Result<Response<SaveScreenGroupReply>, Status> {
        let request = request.into_inner();
        let power = marker_power(request.power)?;
        let chosen = request
            .screen_ids
            .iter()
            .map(|id| u8::try_from(*id).map_err(|_error| RpcError::InvalidField("screen id")))
            .collect::<Result<Vec<_>, _>>()?;
        let screens = screen_powers(&self.screen_calibrations.load());
        let id = self
            .screen_groups
            .edit(|groups| groups.save_group(request.id, &request.name, power, &chosen, &screens))
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        Ok(Response::new(SaveScreenGroupReply { id }))
    }

    async fn place_screen(
        &self,
        request: tonic::Request<PlaceScreenRequest>,
    ) -> Result<Response<PlaceScreenReply>, Status> {
        let request = request.into_inner();
        let power = marker_power(request.power)?;
        let screen = request_byte(
            request.screen_id,
            odyssey_common::MAX_SCREEN_ID,
            "screen_id",
        )?;
        let mut screens = screen_powers(&self.screen_calibrations.load());
        if !screens.contains(&(screen, power))
            && let Ok(dir) = odyssey_hub_common::config::screens_dir()
        {
            // Desktop writes an automatic calibration to disk itself, and this can come before the
            // watcher sees it.
            crate::screen_watch::reload(&dir, &self.screen_calibrations).await;
            screens = screen_powers(&self.screen_calibrations.load());
        }
        let to = request.to.as_ref().map(|to| match to {
            place_screen_request::To::Group(id) => ScreenPlace::Group(*id),
            place_screen_request::To::NewGroup(name) => ScreenPlace::New(name),
        });
        let group = self
            .screen_groups
            .edit(|groups| groups.place_screen(screen, request.from, to, &screens))
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        Ok(Response::new(PlaceScreenReply { group }))
    }

    async fn remove_screen_group(
        &self,
        request: tonic::Request<RemoveScreenGroupRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let id = request.into_inner().id;
        let screens = screen_powers(&self.screen_calibrations.load());
        self.screen_groups
            .remove(id, &screens)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        Ok(ok_empty())
    }

    async fn undo_remove_screen_group(
        &self,
        request: tonic::Request<RemoveScreenGroupRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let id = request.into_inner().id;
        let screens = screen_powers(&self.screen_calibrations.load());
        self.screen_groups
            .undo_remove(id, &screens)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        Ok(ok_empty())
    }

    async fn undo_zero_change(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let uuid = requested_uuid(Some(request.into_inner()))?;
        let task = self.device_task("undo_zero_change", uuid)?;
        task.send_now(DeviceTaskMessage::UndoZeroChange)?;
        Ok(ok_empty())
    }

    async fn set_exposure_mode(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::SetExposureModeRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let mode = exposure_mode(request.mode)?;
        let task = self.device_task("set_exposure_mode", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
            .await?;
        Ok(ok_empty())
    }

    async fn share_group_exposure(
        &self,
        request: tonic::Request<odyssey_hub_server_interface::ShareGroupExposureRequest>,
    ) -> Result<Response<ShareGroupExposureReply>, Status> {
        let request = request.into_inner();
        let preset = exposure_preset(&request.preset.ok_or(RpcError::InvalidField("exposure"))?)?;
        check_exposure(preset).map_err(Status::invalid_argument)?;
        let screens = screen_powers(&self.screen_calibrations.load());
        let connected = self.device_list.snapshot();
        let is_connected = |uuid| connected.iter().any(|device| device.uuid == uuid);
        // A connected tracker's task changes its own choice below, once the tracker took it.
        let before = self
            .screen_groups
            .edit(|groups| {
                groups.share_exposure(request.group, preset, &screens, |uuid| !is_connected(uuid))
            })
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        let failures = self
            .take_exposures(&connected, |_uuid| common::config::ExposureMode::Group)
            .await;
        let switched = || {
            before
                .trackers
                .iter()
                .filter(|tracker| tracker.mode != common::config::ExposureMode::Group)
                .filter(|tracker| failures.iter().all(|(uuid, _)| *uuid != tracker.uuid))
        };
        Ok(Response::new(ShareGroupExposureReply {
            switched: count(switched()),
            switched_offline: count(switched().filter(|tracker| !is_connected(tracker.uuid))),
            problem: problem(&failures),
            undo: Some(wire_undo(&before)),
        }))
    }

    async fn undo_share_group_exposure(
        &self,
        request: tonic::Request<GroupExposureUndo>,
    ) -> Result<Response<EmptyReply>, Status> {
        let before = shared_exposure(&request.into_inner())?;
        let screens = screen_powers(&self.screen_calibrations.load());
        let connected = self.device_list.snapshot();
        self.screen_groups
            .edit(|groups| {
                groups.unshare_exposure(&before, &screens, |uuid| {
                    !connected.iter().any(|device| device.uuid == uuid)
                })
            })
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.save_screen_groups().await?;
        // A tracker whose choice changed since keeps it, so only the ones on their group's follow.
        let groups = self.screen_groups.current();
        let followers: Vec<_> = connected
            .into_iter()
            .filter(|device| {
                groups
                    .tracker(device.uuid)
                    .is_none_or(|tracker| tracker.exposure == common::config::ExposureMode::Group)
            })
            .collect();
        let failures = self
            .take_exposures(&followers, |uuid| {
                before
                    .trackers
                    .iter()
                    .find(|tracker| tracker.uuid == uuid)
                    .map_or(common::config::ExposureMode::Group, |tracker| tracker.mode)
            })
            .await;
        match problem(&failures) {
            Some(problem) => Err(Status::failed_precondition(problem)),
            None => Ok(ok_empty()),
        }
    }

    async fn hold_calibration_exposure(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<Self::HoldCalibrationExposureStream>, Status> {
        let task = self.device_task(
            "hold_calibration_exposure",
            requested_uuid(Some(request.into_inner()))?,
        )?;
        let start = task
            .request(|reply| DeviceTaskMessage::HoldExposure { reply })
            .await?;
        let (tx, out) = mpsc::channel(1);
        // Detached on purpose: ends by itself when the client goes away, and then restores
        // the tracker's exposure.
        tokio::spawn(async move {
            let state = ExposureState {
                exposure_us: u32::from(start.exposure_us),
                gain: u32::from(start.gain),
            };
            if tx.send(Ok(state)).await.is_ok() {
                tx.closed().await;
            }
            let _ = task
                .request(|reply| DeviceTaskMessage::ReleaseExposure { reply })
                .await;
        });
        Ok(Response::new(ReceiverStream::new(out)))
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

    async fn set_auto_exposure(
        &self,
        request: tonic::Request<SetAutoExposureRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let task = self.device_task("set_auto_exposure", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::SetAutoExposure {
            enabled: request.enabled,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn set_calibration_exposure(
        &self,
        request: tonic::Request<SetCalibrationExposureRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let exposure_us = u16::try_from(request.exposure_us)
            .map_err(|_error| RpcError::InvalidField("exposure"))?;
        let gain = u8::try_from(request.gain).map_err(|_error| RpcError::InvalidField("gain"))?;
        let task = self.device_task("set_calibration_exposure", requested_uuid(request.device)?)?;
        task.request(|reply| DeviceTaskMessage::SetHeldExposure {
            preset: common::config::ScreenExposurePreset { exposure_us, gain },
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn save_aim_calibration(
        &self,
        request: tonic::Request<AimCalibrationRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let power = request.marker_power();
        let task = self.device_task("save_aim_calibration", requested_uuid(request.device)?)?;
        let screen_id = request_byte(
            request.screen_id,
            odyssey_common::MAX_SCREEN_ID,
            "screen_id",
        )?;
        let zero = match (request.sight_origin_m, request.sight_direction) {
            (Some(origin), Some(direction)) => {
                let direction: Vector3<f32> = direction.into();
                if !(origin.x.hypot(origin.y) <= 1.0
                    && direction.z > 0.0
                    && (direction.norm() - 1.0).abs() < 1e-4)
                {
                    return Err(RpcError::InvalidField("sight line").into());
                }
                Some(Isometry3::from_parts(
                    Translation3::new(origin.x, origin.y, 0.0),
                    UnitQuaternion::rotation_between(&Vector3::z(), &direction)
                        .ok_or(RpcError::InvalidField("sight_direction"))?,
                ))
            }
            (None, None) => None,
            _ => return Err(RpcError::InvalidField("sight line").into()),
        };
        let screen = {
            let size = request.size_m.ok_or(RpcError::MissingField("size_m"))?;
            if ![size.x, size.y].iter().all(|d| (0.01..=100.0).contains(d))
                || request.markers_m.len() != 6
                || !request
                    .markers_m
                    .iter()
                    .all(|m| m.x.abs() <= 2.0 * size.x && m.y.abs() <= 2.0 * size.y)
            {
                return Err(RpcError::InvalidField("screen geometry").into());
            }
            let points = std::array::from_fn(|i| {
                let p = &request.markers_m[i];
                Point2::new(f64::from(p.x), f64::from(p.y))
            });
            let layout = odyssey_autocalib::placement::tracker_order(&points)
                .map_err(|_error| RpcError::InvalidField("marker placement"))?;
            Box::new(odyssey_common::ScreenCalibration {
                marker_power: match power {
                    odyssey_hub_server_interface::MarkerPower::Low => {
                        odyssey_common::MarkerPower::Low
                    }
                    odyssey_hub_server_interface::MarkerPower::High => {
                        odyssey_common::MarkerPower::High
                    }
                },
                rotation: UnitQuaternion::identity(),
                surface: None,
                homography: Matrix3::from_diagonal(&Vector3::new(
                    size.x.recip(),
                    size.y.recip(),
                    1.0,
                )),
                object_points: layout
                    .order
                    .map(|i| Point3::from(points[i].coords.cast::<f32>().push(0.0))),
            })
        };
        task.request(|reply| DeviceTaskMessage::SaveAimCalibration {
            screen_id,
            screen,
            zero,
            reply,
        })
        .await?;
        Ok(ok_empty())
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
        let mut snapshots = self.accessory_radios.snapshots.subscribe();
        let (tx, rx) = mpsc::channel(SUBSCRIPTION_BUFFER);
        let initial = snapshots.borrow_and_update().clone();
        let _ = tx.try_send(Ok(initial.into()));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tx.closed() => break,
                    changed = snapshots.changed() => if changed.is_err() { break; },
                }
                let snapshot = snapshots.borrow_and_update().clone();
                if tx.send(Ok(snapshot.into())).await.is_err() {
                    break;
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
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
        let _guard = self.accessory_config_lock.lock().await;
        let mut incoming = self.accessory_info_sender.borrow().clone();
        incoming.insert(address, info);
        save_accessory_info(&incoming).await.map_err(|error| {
            Status::internal(format!("failed to save accessory info map: {error}"))
        })?;
        self.merge_accessory_info(incoming.clone());
        self.accessory_info_sender.send_replace(incoming);
        let _ = self
            .accessory_map_sender
            .send(self.accessory_map_snapshot());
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
        let request = request.into_inner();
        let address_bytes = request.address.to_le_bytes();
        if address_bytes[6..] != [0; 2] {
            return Err(Status::invalid_argument("marker address exceeds 48 bits"));
        }
        let address = uuid_from_bytes(&address_bytes[..6])
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let desktop_version =
            semver::Version::parse(&request.desktop_version).map_err(|error| {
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
        let camera = match request.camera {
            0 => odyssey_protocol::Port::Nf,
            1 => odyssey_protocol::Port::Wf,
            _ => return Err(Status::invalid_argument("invalid image camera")),
        };
        let fps = request_byte(request.fps, 15, "image FPS (expected 1..=15)")?;
        if fps == 0 {
            return Err(Status::invalid_argument(
                "image FPS must be between 1 and 15",
            ));
        }
        let task = self.device_task("stream_images", requested_uuid(request.device)?)?;
        let stream = task
            .request(|reply| DeviceTaskMessage::StartImages {
                config: odyssey_protocol::image::ImageStreamConfig { camera, fps },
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
        let _ = self.device_list_change_sender.send(());

        Ok(ok_empty())
    }
}
