//! The public `Service` RPCs: device and accessory lists, events, marker holds, zeroing,
//! sensor registers, vendor packets and shot delays.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures::stream::BoxStream;
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_hub_common as common;
use odyssey_hub_server_interface::service_server::Service;
use odyssey_hub_server_interface::{
    AccessoryInfoMap, AccessoryMapReply, AccessoryMapRequest, AssignAccessoryRequest, Device,
    DeviceListReply, DeviceListRequest, EmptyReply, Event, FlashSettingsRequest,
    ForgetAccessoryRequest, GetShotDelayReply, HoldMarkersRequest, ReadRegisterReply,
    ReadRegisterRequest, ResetShotDelayReply, ScreenInfoByIdRequest, ScreenInfoReply,
    ScreenListReply, ScreenListRequest, SetShotDelayRequest, SubscribeAccessoryMapRequest,
    SubscribeDeviceListRequest, SubscribeEventsRequest, SubscribeScreenListRequest,
    SubscribeShotDelayRequest, WriteRegisterRequest, WriteVendorRequest, ZeroReply, ZeroRequest,
    camera_from_wire,
};
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Response, Status};

use super::HubServer;
use super::accessory_info::{assign, forget, replace};
use super::device_uuid::{requested_uuid, uuid_from_bytes};
use super::hub_server::reply_stream;
use super::rpc_error::RpcError;
use crate::device_tasks::DeviceTaskMessage;
use crate::screen_watch::Calibrations;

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

/// The screen a request is about, if the hub tracks it.
fn requested_screen(id: u32) -> Result<ScreenId, RpcError> {
    let id = ScreenId::try_from(id).ok().filter(|id| id.is_tracked());
    id.ok_or(RpcError::InvalidField("screen id"))
}

/// The corners of a calibrated screen, or `None` if its calibration puts them nowhere.
fn screen_info(id: ScreenId, calibration: &ScreenCalibration<f32>) -> Option<common::ScreenInfo> {
    let bounds = calibration.bounds()?;
    Some(common::ScreenInfo {
        id,
        bounds: [
            bounds.top_left.coords,
            bounds.top_right.coords,
            bounds.bottom_left.coords,
            bounds.bottom_right.coords,
        ],
    })
}

/// The screens an app can use. One without corners is as good as not calibrated.
fn screen_list_reply(calibrations: &Calibrations) -> ScreenListReply {
    let screens = calibrations
        .iter()
        .filter_map(|(id, calibration)| screen_info(id, calibration));
    screens.collect::<Vec<_>>().into()
}

#[tonic::async_trait]
impl Service for HubServer {
    type SubscribeDeviceListStream = BoxStream<'static, Result<DeviceListReply, Status>>;
    type SubscribeAccessoryMapStream = BoxStream<'static, Result<AccessoryMapReply, Status>>;
    type SubscribeScreenListStream = BoxStream<'static, Result<ScreenListReply, Status>>;
    type SubscribeEventsStream = EventSubscription;
    type HoldMarkersStream = ReceiverStream<Result<EmptyReply, Status>>;
    type SubscribeShotDelayStream = BoxStream<'static, Result<GetShotDelayReply, Status>>;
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
        Ok(Response::new(AccessoryMapReply::from(self.accessory_map())))
    }

    async fn subscribe_accessory_map(
        &self,
        request: tonic::Request<SubscribeAccessoryMapRequest>,
    ) -> Result<Response<Self::SubscribeAccessoryMapStream>, Status> {
        let _ = request;
        Ok(Response::new(self.accessory_map_updates()))
    }

    async fn update_accessory_info_map(
        &self,
        request: tonic::Request<AccessoryInfoMap>,
    ) -> Result<Response<EmptyReply>, Status> {
        let incoming = request.into_inner();
        let edit = |accessories: &mut _| replace(accessories, incoming);
        self.accessories.edit(edit).await.map_err(RpcError::from)?;
        Ok(ok_empty())
    }

    async fn forget_accessory(
        &self,
        request: tonic::Request<ForgetAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let address =
            <[u8; 6]>::try_from(request.into_inner()).map_err(Status::invalid_argument)?;
        let edit = |accessories: &mut _| forget(accessories, address);
        self.accessories.edit(edit).await.map_err(RpcError::from)?;
        Ok(ok_empty())
    }

    async fn assign_accessory(
        &self,
        request: tonic::Request<AssignAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let (address, assignment) = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        let edit = |accessories: &mut _| assign(accessories, address, assignment);
        self.accessories.edit(edit).await.map_err(RpcError::from)?;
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
        Ok(Response::new(reply_stream(
            self.shot_delays.subscribe(uuid, current),
            |ms| GetShotDelayReply {
                delay_ms: u32::from(ms),
            },
        )))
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
        let current = self.shot_delay_or_default(uuid).await;
        crate::tracker_settings::save_shot_delay(uuid, current)
            .await
            .map_err(|e| Status::internal(format!("failed to save delay: {e}")))?;
        Ok(ok_empty())
    }

    async fn get_screen_info_by_id(
        &self,
        request: tonic::Request<ScreenInfoByIdRequest>,
    ) -> Result<Response<ScreenInfoReply>, Status> {
        let id = requested_screen(request.into_inner().id)?;
        let calibrations = self.screen_calibrations.load();
        let calibration = calibrations
            .get(id)
            .ok_or_else(|| Status::not_found(format!("screen {} is not calibrated", id.get())))?;
        let info = screen_info(id, calibration)
            .ok_or_else(|| Status::failed_precondition("screen calibration has invalid bounds"))?;
        Ok(Response::new(info.into()))
    }

    async fn get_screen_list(
        &self,
        request: tonic::Request<ScreenListRequest>,
    ) -> Result<Response<ScreenListReply>, Status> {
        let _ = request;
        Ok(Response::new(screen_list_reply(
            &self.screen_calibrations.load(),
        )))
    }

    async fn subscribe_screen_list(
        &self,
        request: tonic::Request<SubscribeScreenListRequest>,
    ) -> Result<Response<Self::SubscribeScreenListStream>, Status> {
        let _ = request;
        Ok(Response::new(reply_stream(
            self.screen_calibrations.subscribe(),
            |calibrations| screen_list_reply(&calibrations),
        )))
    }

    async fn subscribe_events(
        &self,
        request: tonic::Request<SubscribeEventsRequest>,
    ) -> Result<Response<Self::SubscribeEventsStream>, Status> {
        let req = request.into_inner();
        let screen_id = req.screen_id.map(requested_screen).transpose()?;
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
        let screen_id = requested_screen(request.into_inner().screen_id)?;
        let demand = self.marker_demand.acquire(Some(screen_id));
        tracing::info!(screen_id = screen_id.get(), "Marker demand acquired");
        let (tx, out) = mpsc::channel(1);
        // Detached on purpose: ends by itself when the client goes away.
        tokio::spawn(async move {
            tx.closed().await;
            drop(demand);
            tracing::info!(screen_id = screen_id.get(), "Marker demand released");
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
        let port = camera_from_wire(inner.port).ok_or(RpcError::InvalidField("port"))?;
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
        let port = camera_from_wire(inner.port).ok_or(RpcError::InvalidField("port"))?;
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
    ) -> Result<Response<ZeroReply>, Status> {
        let task = self.device_task("clear_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        Ok(Response::new(
            task.request(DeviceTaskMessage::ClearZero).await?.into(),
        ))
    }

    async fn reset_zero(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<ZeroReply>, Status> {
        let task = self.device_task("reset_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        Ok(Response::new(
            task.request(DeviceTaskMessage::ResetZero).await?.into(),
        ))
    }

    async fn save_zero(
        &self,
        request: tonic::Request<Device>,
    ) -> Result<Response<ZeroReply>, Status> {
        let task = self.device_task("save_zero", uuid_from_bytes(&request.into_inner().uuid)?)?;
        Ok(Response::new(
            task.request(DeviceTaskMessage::SaveZero).await?.into(),
        ))
    }

    async fn zero(
        &self,
        request: tonic::Request<ZeroRequest>,
    ) -> Result<Response<ZeroReply>, Status> {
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
        let tracking_event = tracking_event
            .map(TryInto::try_into)
            .transpose()
            .map_err(RpcError::MissingField)?;

        let task = self.device_task("zero", uuid)?;
        let outcome = task
            .request(|reply| DeviceTaskMessage::Zero {
                translation: Some(nalgebra::Translation3::from(translation)),
                target: nalgebra::Point2::from(target),
                tracking_event,
                reply,
            })
            .await?;
        Ok(Response::new(outcome.into()))
    }
}
