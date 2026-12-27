//! The public `Service` RPCs: device and accessory lists, events, marker holds, zeroing,
//! sensor registers, vendor packets and shot delays.

use std::pin::Pin;
use std::task::{Context, Poll};

use odyssey_hub_common as common;
use odyssey_hub_server_interface::service_server::Service;
use odyssey_hub_server_interface::{
    AccessoryInfoMap, AccessoryMapReply, AccessoryMapRequest, Device, DeviceListReply,
    DeviceListRequest, EmptyReply, Event, FlashSettingsRequest, GetShotDelayReply,
    HoldMarkersRequest, ReadRegisterReply, ReadRegisterRequest, ResetShotDelayReply, ScreenBounds,
    ScreenInfoByIdRequest, ScreenInfoReply, SetShotDelayRequest, SubscribeAccessoryMapRequest,
    SubscribeDeviceListRequest, SubscribeEventsRequest, SubscribeShotDelayRequest, Vector2,
    WriteRegisterRequest, WriteVendorRequest, ZeroRequest, device_event,
};
use tokio::sync::{broadcast, mpsc};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::{BroadcastStream, ReceiverStream};
use tonic::{Response, Status};

use super::HubServer;
use super::accessory_info::accept_map;
use super::device_uuid::{requested_uuid, uuid_from_bytes};
use super::hub_server::{SUBSCRIPTION_BUFFER, save_accessory_info};
use super::rpc_error::RpcError;
use crate::device_tasks::DeviceTaskMessage;

/// Capacity of the event stream. Tracking events arrive fast, so it is deeper
/// than the other subscriptions.
const EVENT_SUBSCRIPTION_BUFFER: usize = 128;

pub(crate) struct EventSubscription {
    events: ReceiverStream<Result<Event, Status>>,
    _demand: Option<crate::accessories::MarkerDemandGuard>,
}

impl futures::Stream for EventSubscription {
    type Item = Result<Event, Status>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        futures::Stream::poll_next(Pin::new(&mut self.get_mut().events), cx)
    }
}

/// Shot delay a device falls back to when reset.
const DEFAULT_SHOT_DELAY_MS: u16 = 0;

pub(super) fn ok_empty() -> Response<EmptyReply> {
    Response::new(EmptyReply {})
}

/// Narrows a request field to a byte no larger than `maximum`, rejecting anything else.
///
/// Truncation could enqueue a command for a different sensor, register or config than the
/// caller asked for.
pub(super) fn request_byte(value: u32, maximum: u8, field: &'static str) -> Result<u8, RpcError> {
    u8::try_from(value)
        .ok()
        .filter(|value| *value <= maximum)
        .ok_or(RpcError::InvalidField(field))
}

/// Clients number the cameras: 0 is the near-field one, 1 the wide-field one.
fn sensor_port(port: u32) -> Result<odyssey_protocol::Port, RpcError> {
    match port {
        0 => Ok(odyssey_protocol::Port::Nf),
        1 => Ok(odyssey_protocol::Port::Wf),
        _ => Err(RpcError::InvalidField("port")),
    }
}

pub(super) fn tracking_event_from_proto(
    event: device_event::TrackingEvent,
) -> Result<common::events::TrackingEvent, RpcError> {
    let pose = event
        .pose
        .ok_or(RpcError::MissingField("tracking_event.pose"))?;
    let pose = common::events::Pose {
        rotation: pose
            .rotation
            .ok_or(RpcError::MissingField("tracking_event.pose.rotation"))?
            .into(),
        translation: pose
            .translation
            .ok_or(RpcError::MissingField("tracking_event.pose.translation"))?
            .into(),
    };
    let aim_pose = match event.aim_pose {
        Some(aim_pose) => aim_pose
            .try_into()
            .map_err(|()| RpcError::MissingField("tracking_event.aim_pose"))?,
        None => pose,
    };
    Ok(common::events::TrackingEvent {
        timestamp: event.timestamp,
        aimpoint: event
            .aimpoint
            .ok_or(RpcError::MissingField("tracking_event.aimpoint"))?
            .into(),
        pose,
        aim_pose,
        distance: event.distance,
        screen_id: event.screen_id,
    })
}

#[tonic::async_trait]
impl Service for HubServer {
    // Concrete tokio_stream wrappers, so the crate needs no futures_core.
    type SubscribeDeviceListStream = ReceiverStream<Result<DeviceListReply, Status>>;
    type SubscribeAccessoryMapStream = ReceiverStream<Result<AccessoryMapReply, Status>>;
    type SubscribeEventsStream = EventSubscription;
    type HoldMarkersStream = ReceiverStream<Result<EmptyReply, Status>>;
    type SubscribeShotDelayStream = ReceiverStream<Result<GetShotDelayReply, Status>>;
    async fn get_device_list(
        &self,
        request: tonic::Request<DeviceListRequest>,
    ) -> Result<Response<DeviceListReply>, Status> {
        let _ = request;
        Ok(Response::new(self.device_list_reply()))
    }

    async fn subscribe_device_list(
        &self,
        request: tonic::Request<SubscribeDeviceListRequest>,
    ) -> Result<Response<Self::SubscribeDeviceListStream>, Status> {
        let _ = request;
        Ok(Response::new(self.device_list_updates()))
    }

    async fn get_accessory_map(
        &self,
        request: tonic::Request<AccessoryMapRequest>,
    ) -> Result<Response<AccessoryMapReply>, Status> {
        let _ = request;
        Ok(Response::new(AccessoryMapReply::from(
            self.accessory_map_snapshot(),
        )))
    }

    async fn subscribe_accessory_map(
        &self,
        request: tonic::Request<SubscribeAccessoryMapRequest>,
    ) -> Result<Response<Self::SubscribeAccessoryMapStream>, Status> {
        let _ = request;
        // The current map first, then every map the broadcast carries.
        let mut bcast = BroadcastStream::new(self.accessory_map_sender.subscribe());
        let init = self.accessory_map_snapshot();

        let (tx, rx) = mpsc::channel::<Result<AccessoryMapReply, Status>>(SUBSCRIPTION_BUFFER);
        let _ = tx.try_send(Ok(AccessoryMapReply::from(init)));

        // Detached on purpose: ends by itself when the client goes away.
        tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    () = tx.closed() => break,
                    item = bcast.next() => item,
                };
                let Some(item) = item else { break };
                match item {
                    Ok(map) => {
                        if tx.send(Ok(AccessoryMapReply::from(map))).await.is_err() {
                            break;
                        }
                    }
                    // The map is sent whole, so the next update supersedes anything
                    // missed. Dropping the subscription would freeze the accessory
                    // list for the rest of the session.
                    Err(BroadcastStreamRecvError::Lagged(n)) => {
                        tracing::debug!("accessory map subscriber lagged {n} updates");
                    }
                }
            }
        });

        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn update_accessory_info_map(
        &self,
        request: tonic::Request<AccessoryInfoMap>,
    ) -> Result<Response<EmptyReply>, Status> {
        let mut incoming: common::accessory::AccessoryInfoMap = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        let _guard = self.accessory_config_lock.lock().await;
        accept_map(&mut incoming, &self.accessory_info_sender.borrow())
            .map_err(Status::invalid_argument)?;

        save_accessory_info(&incoming)
            .await
            .map_err(|e| Status::internal(format!("failed to save accessory info map: {e}")))?;

        // Reloading gives the canonical form of what was saved.
        let fresh_result = common::config::accessory_map_async().await;
        let fresh = if fresh_result.is_corrupted() {
            tracing::warn!("Saved but file is corrupted on reload; using incoming");
            incoming
        } else {
            let saved = fresh_result.into_value();
            #[cfg(feature = "sim")]
            let saved = saved
                .into_iter()
                .chain(
                    incoming
                        .into_iter()
                        .filter(|(address, _)| !crate::sim::persists(*address)),
                )
                .collect();
            saved
        };

        // Publish canonical state before waking the accessory manager.
        self.merge_accessory_info(fresh.clone());
        self.accessory_info_sender.send_replace(fresh);
        // The whole status map goes out so the UI refreshes.
        let _ = self
            .accessory_map_sender
            .send(self.accessory_map_snapshot());

        Ok(ok_empty())
    }

    async fn get_shot_delay(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<GetShotDelayReply>, Status> {
        let uuid = uuid_from_bytes(&request.into_inner().uuid)?;
        let delay_ms = u32::from(self.shot_delay_or_default(uuid).await);
        Ok(Response::new(GetShotDelayReply { delay_ms }))
    }

    async fn subscribe_shot_delay(
        &self,
        request: tonic::Request<SubscribeShotDelayRequest>,
    ) -> Result<Response<Self::SubscribeShotDelayStream>, Status> {
        let uuid = requested_uuid(request.into_inner().device)?;

        let current = self.shot_delay_or_default(uuid).await;
        let mut rx = self.shot_delays.subscribe(uuid, current);
        let (tx, out) = mpsc::channel::<Result<GetShotDelayReply, Status>>(SUBSCRIPTION_BUFFER);

        let _ = tx.try_send(Ok(GetShotDelayReply {
            delay_ms: u32::from(*rx.borrow_and_update()),
        }));
        // Detached on purpose: ends by itself when the client goes away.
        tokio::spawn(async move {
            loop {
                let changed = tokio::select! {
                    () = tx.closed() => break,
                    changed = rx.changed() => changed,
                };
                if changed.is_err() {
                    break;
                }
                let delay_ms = u32::from(*rx.borrow_and_update());
                if tx.send(Ok(GetShotDelayReply { delay_ms })).await.is_err() {
                    break;
                }
            }
        });

        Ok(Response::new(ReceiverStream::new(out)))
    }

    async fn set_shot_delay(
        &self,
        request: tonic::Request<SetShotDelayRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let SetShotDelayRequest { device, delay_ms } = request.into_inner();
        let uuid = requested_uuid(device)?;
        let ms = u16::try_from(delay_ms)
            .map_err(|_conversion_error| RpcError::InvalidField("delay_ms"))?;

        self.shot_delays.set(uuid, ms);
        Ok(ok_empty())
    }

    async fn reset_shot_delay(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<ResetShotDelayReply>, Status> {
        let uuid = uuid_from_bytes(&request.into_inner().uuid)?;

        self.shot_delays.set(uuid, DEFAULT_SHOT_DELAY_MS);
        Ok(Response::new(ResetShotDelayReply {
            delay_ms: u32::from(DEFAULT_SHOT_DELAY_MS),
        }))
    }

    async fn save_shot_delay(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let uuid = uuid_from_bytes(&request.into_inner().uuid)?;
        #[cfg(feature = "sim")]
        if !crate::sim::persists(uuid) {
            return Ok(ok_empty());
        }
        let current = self.shot_delay_or_default(uuid).await;
        common::config::device_shot_delay_save_async(uuid, current)
            .await
            .map_err(|e| Status::internal(format!("failed to save delay: {e}")))?;
        Ok(ok_empty())
    }

    async fn get_screen_info_by_id(
        &self,
        request: tonic::Request<ScreenInfoByIdRequest>,
    ) -> Result<Response<ScreenInfoReply>, Status> {
        let id = request_byte(
            request.into_inner().id,
            odyssey_common::MAX_SCREEN_ID,
            "screen id",
        )?;
        let calibrations = self.screen_calibrations.load();
        let (_, calibration) = calibrations
            .iter()
            .find(|(screen_id, _)| *screen_id == id)
            .ok_or_else(|| Status::not_found("screen id"))?;
        let bounds = calibration
            .bounds()
            .ok_or_else(|| Status::failed_precondition("screen calibration has invalid bounds"))?;
        Ok(Response::new(ScreenInfoReply {
            id: u32::from(id),
            bounds: Some(ScreenBounds {
                tl: Some(Vector2::from(bounds[0].coords)),
                tr: Some(Vector2::from(bounds[1].coords)),
                bl: Some(Vector2::from(bounds[2].coords)),
                br: Some(Vector2::from(bounds[3].coords)),
            }),
        }))
    }

    async fn subscribe_events(
        &self,
        request: tonic::Request<SubscribeEventsRequest>,
    ) -> Result<Response<Self::SubscribeEventsStream>, Status> {
        let req = request.into_inner();
        let screen_id = req
            .screen_id
            .map(|id| request_byte(id, odyssey_common::MAX_SCREEN_ID, "screen id"))
            .transpose()?;
        let demand = (!req.passive_tracking).then(|| self.marker_demand.acquire(screen_id));
        let mut rx = self.event_sender.subscribe();
        let (tx, out) = mpsc::channel::<Result<Event, Status>>(EVENT_SUBSCRIPTION_BUFFER);

        // Detached on purpose: ends by itself when the client goes away.
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    () = tx.closed() => break,
                    event = rx.recv() => event,
                };
                match event {
                    Ok(ev) => {
                        if tx.send(Ok(Event::from(ev))).await.is_err() {
                            break;
                        }
                    }
                    // Tracking events can outrun a busy client. Skipping the dropped
                    // ones is correct. Tearing the subscription down would also lose
                    // every later impact and pairing result.
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::debug!("event subscriber lagged {n} events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(Response::new(EventSubscription {
            events: ReceiverStream::new(out),
            _demand: demand,
        }))
    }

    async fn hold_markers(
        &self,
        request: tonic::Request<HoldMarkersRequest>,
    ) -> Result<Response<Self::HoldMarkersStream>, Status> {
        let screen_id = request_byte(
            request.into_inner().screen_id,
            odyssey_common::MAX_SCREEN_ID,
            "screen id",
        )?;
        let demand = self.marker_demand.acquire(Some(screen_id));
        tracing::info!(screen_id, "Marker demand acquired");
        let (tx, out) = mpsc::channel(1);
        // Detached on purpose: ends by itself when the client goes away.
        tokio::spawn(async move {
            tx.closed().await;
            drop(demand);
            tracing::info!(screen_id, "Marker demand released");
        });
        Ok(Response::new(ReceiverStream::new(out)))
    }

    async fn write_vendor(
        &self,
        request: tonic::Request<WriteVendorRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let WriteVendorRequest { device, tag, data } = request.into_inner();
        let tag = request_byte(tag, 0xfe, "vendor tag (expected 0x81..=0xfe)")?;
        if tag < 0x81 {
            return Err(RpcError::InvalidField("vendor tag (expected 0x81..=0xfe)").into());
        }
        if data.len() > odyssey_protocol::v1::VendorData::CAPACITY {
            return Err(Status::invalid_argument(format!(
                "vendor payload exceeds {} bytes",
                odyssey_protocol::v1::VendorData::CAPACITY
            )));
        }
        let task = self.device_task("write_vendor", requested_uuid(device)?)?;
        task.send_now(DeviceTaskMessage::WriteVendor(tag, data))?;
        Ok(ok_empty())
    }

    async fn read_register(
        &self,
        request: tonic::Request<ReadRegisterRequest>,
    ) -> Result<Response<ReadRegisterReply>, Status> {
        let inner = request.into_inner();
        let port = sensor_port(inner.port)?;
        let bank = request_byte(inner.bank, u8::MAX, "bank")?;
        let address = request_byte(inner.address, u8::MAX, "address")?;
        let task = self.device_task("read_register", requested_uuid(inner.device)?)?;
        let data = task
            .request(|reply| DeviceTaskMessage::ReadRegister {
                port,
                bank,
                address,
                reply,
            })
            .await?;
        Ok(Response::new(ReadRegisterReply {
            data: u32::from(data),
        }))
    }

    async fn write_register(
        &self,
        request: tonic::Request<WriteRegisterRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let inner = request.into_inner();
        let port = sensor_port(inner.port)?;
        let bank = request_byte(inner.bank, u8::MAX, "bank")?;
        let address = request_byte(inner.address, u8::MAX, "address")?;
        let data = request_byte(inner.data, u8::MAX, "data")?;
        let task = self.device_task("write_register", requested_uuid(inner.device)?)?;
        task.request(|reply| DeviceTaskMessage::WriteRegister {
            port,
            bank,
            address,
            data,
            reply,
        })
        .await?;
        Ok(ok_empty())
    }

    async fn flash_settings(
        &self,
        request: tonic::Request<FlashSettingsRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.device_task(
            "flash_settings",
            requested_uuid(request.into_inner().device)?,
        )?;
        task.request(|reply| DeviceTaskMessage::FlashSettings { reply })
            .await?;
        Ok(ok_empty())
    }

    async fn clear_zero(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.device_task("clear_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        task.send_now(DeviceTaskMessage::ClearZero)?;
        Ok(ok_empty())
    }

    async fn reset_zero(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.device_task("reset_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        task.send_now(DeviceTaskMessage::ResetZero)?;
        Ok(ok_empty())
    }

    async fn save_zero(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        let task = self.device_task("save_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        task.send_now(DeviceTaskMessage::SaveZero)?;
        Ok(ok_empty())
    }

    async fn zero(
        &self,
        request: tonic::Request<ZeroRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let ZeroRequest {
            device,
            translation,
            target,
            tracking_event,
        } = request.into_inner();

        let uuid = requested_uuid(device)?;

        let translation: nalgebra::Vector3<f32> = translation
            .ok_or(RpcError::MissingField("translation"))?
            .into();
        let target: nalgebra::Vector2<f32> = target.ok_or(RpcError::MissingField("target"))?.into();
        let tracking_event = tracking_event.map(tracking_event_from_proto).transpose()?;

        let task = self.device_task("zero", uuid)?;
        task.send_now(DeviceTaskMessage::Zero(
            Some(nalgebra::Translation3::from(translation)),
            nalgebra::Point2::from(target),
            tracking_event,
        ))?;
        Ok(ok_empty())
    }
}
