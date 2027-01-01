//! The public `Service` calls, which every app and every released SDK can use.

use std::convert::Infallible;

use futures::StreamExt as _;
use futures::stream::BoxStream;
use nalgebra::{Point2, Translation3, Vector2, Vector3};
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
use odyssey_protocol::v1::VendorData;
use tonic::{Request, Response, Status};

use super::accessory_info::replace;
use super::request::{
    request_byte, requested_pose, requested_screen, requested_uuid, uuid_from_bytes,
};
use super::status::RequestError;
use super::{Rpc, ok_empty, reply_stream};
use crate::hub_service::{HubDevice, HubError, updates};
use crate::screen_watch::Calibrations;

/// The tags that vendor packets may have.
const VENDOR_TAGS: std::ops::RangeInclusive<u8> = 0x81..=0xfe;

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

fn device_list_reply(devices: Vec<common::device::Device>) -> DeviceListReply {
    DeviceListReply {
        device_list: devices.into_iter().map(Into::into).collect(),
    }
}

impl Rpc {
    /// The device that a request consists of.
    fn device(&self, device: &Device) -> Result<HubDevice, RequestError> {
        Ok(self.0.device(uuid_from_bytes(&device.uuid)?))
    }

    /// The device that a request names.
    fn named_device(&self, device: Option<Device>) -> Result<HubDevice, RequestError> {
        Ok(self.0.device(requested_uuid(device)?))
    }
}

#[tonic::async_trait]
impl Service for Rpc {
    type SubscribeDeviceListStream = BoxStream<'static, Result<DeviceListReply, Status>>;
    type SubscribeAccessoryMapStream = BoxStream<'static, Result<AccessoryMapReply, Status>>;
    type SubscribeScreenListStream = BoxStream<'static, Result<ScreenListReply, Status>>;
    type SubscribeEventsStream = BoxStream<'static, Result<Event, Status>>;
    type HoldMarkersStream = BoxStream<'static, Result<EmptyReply, Status>>;
    type SubscribeShotDelayStream = BoxStream<'static, Result<GetShotDelayReply, Status>>;

    async fn get_device_list(
        &self,
        request: Request<DeviceListRequest>,
    ) -> Result<Response<DeviceListReply>, Status> {
        let _ = request;
        Ok(Response::new(device_list_reply(self.0.device_list())))
    }

    async fn subscribe_device_list(
        &self,
        request: Request<SubscribeDeviceListRequest>,
    ) -> Result<Response<Self::SubscribeDeviceListStream>, Status> {
        let _ = request;
        let devices = self.0.subscribe_device_list();
        Ok(reply_stream(devices, device_list_reply))
    }

    async fn get_accessory_map(
        &self,
        request: Request<AccessoryMapRequest>,
    ) -> Result<Response<AccessoryMapReply>, Status> {
        let _ = request;
        Ok(Response::new(self.0.accessory_map().into()))
    }

    async fn subscribe_accessory_map(
        &self,
        request: Request<SubscribeAccessoryMapRequest>,
    ) -> Result<Response<Self::SubscribeAccessoryMapStream>, Status> {
        let _ = request;
        let maps = self.0.subscribe_accessory_map();
        Ok(reply_stream(maps, Into::into))
    }

    async fn update_accessory_info_map(
        &self,
        request: Request<AccessoryInfoMap>,
    ) -> Result<Response<EmptyReply>, Status> {
        let incoming = request.into_inner();
        let edit = |accessories: &mut _| replace(accessories, incoming);
        let edited = self.0.accessories.edit(edit).await;
        edited.map_err(HubError::from)?;
        Ok(ok_empty())
    }

    async fn forget_accessory(
        &self,
        request: Request<ForgetAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let address = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        self.0.forget_accessory(address).await?;
        Ok(ok_empty())
    }

    async fn assign_accessory(
        &self,
        request: Request<AssignAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let (address, assignment) = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        self.0.assign_accessory(address, assignment).await?;
        Ok(ok_empty())
    }

    async fn get_shot_delay(
        &self,
        request: Request<Device>,
    ) -> Result<Response<GetShotDelayReply>, Status> {
        let lookback = self.device(request.get_ref())?.shot_lookback().await;
        Ok(Response::new(GetShotDelayReply {
            delay_ms: lookback.into(),
        }))
    }

    async fn subscribe_shot_delay(
        &self,
        request: Request<SubscribeShotDelayRequest>,
    ) -> Result<Response<Self::SubscribeShotDelayStream>, Status> {
        let device = self.named_device(request.into_inner().device)?;
        let lookbacks = updates(device.watch_shot_lookback().await, |ms| ms);
        Ok(reply_stream(lookbacks, |ms| GetShotDelayReply {
            delay_ms: ms.into(),
        }))
    }

    async fn set_shot_delay(
        &self,
        request: Request<SetShotDelayRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let SetShotDelayRequest { device, delay_ms } = request.into_inner();
        let device = self.named_device(device)?;
        let ms = u16::try_from(delay_ms).map_err(|_too_long| RequestError::Invalid("delay_ms"))?;
        device.set_shot_lookback(ms);
        Ok(ok_empty())
    }

    async fn reset_shot_delay(
        &self,
        request: Request<Device>,
    ) -> Result<Response<ResetShotDelayReply>, Status> {
        let lookback = self.device(request.get_ref())?.reset_shot_lookback();
        Ok(Response::new(ResetShotDelayReply {
            delay_ms: lookback.into(),
        }))
    }

    async fn save_shot_delay(
        &self,
        request: Request<Device>,
    ) -> Result<Response<EmptyReply>, Status> {
        self.device(request.get_ref())?.save_shot_lookback().await?;
        Ok(ok_empty())
    }

    async fn get_screen_info_by_id(
        &self,
        request: Request<ScreenInfoByIdRequest>,
    ) -> Result<Response<ScreenInfoReply>, Status> {
        let id = requested_screen(request.into_inner().id)?;
        let calibrations = self.0.screen_calibrations.load();
        let calibration = calibrations
            .get(id)
            .ok_or_else(|| Status::not_found(format!("screen {} is not calibrated", id.get())))?;
        let info = screen_info(id, calibration)
            .ok_or_else(|| Status::failed_precondition("screen calibration has invalid bounds"))?;
        Ok(Response::new(info.into()))
    }

    async fn get_screen_list(
        &self,
        request: Request<ScreenListRequest>,
    ) -> Result<Response<ScreenListReply>, Status> {
        let _ = request;
        let calibrations = self.0.screen_calibrations.load();
        Ok(Response::new(screen_list_reply(&calibrations)))
    }

    async fn subscribe_screen_list(
        &self,
        request: Request<SubscribeScreenListRequest>,
    ) -> Result<Response<Self::SubscribeScreenListStream>, Status> {
        let _ = request;
        let calibrations = updates(self.0.screen_calibrations.subscribe(), |screens| screens);
        Ok(reply_stream(calibrations, |screens| {
            screen_list_reply(&screens)
        }))
    }

    async fn subscribe_events(
        &self,
        request: Request<SubscribeEventsRequest>,
    ) -> Result<Response<Self::SubscribeEventsStream>, Status> {
        let request = request.into_inner();
        let screen = request.screen_id.map(requested_screen).transpose()?;
        // One that only watches doesn't mind when the hub stops.
        let app = (!request.passive_tracking).then(|| self.0.app_use.start());
        let events = match (request.passive_tracking, screen) {
            (true, _) => self.0.subscribe_events_passive(),
            (false, None) => self.0.subscribe_events(),
            (false, Some(screen)) => self.0.subscribe_events_for_screen(screen)?,
        };
        Ok(reply_stream(events, move |event| {
            // Counts as long as the stream lives.
            let _ = &app;
            event.into()
        }))
    }

    async fn hold_markers(
        &self,
        request: Request<HoldMarkersRequest>,
    ) -> Result<Response<Self::HoldMarkersStream>, Status> {
        let screen = requested_screen(request.into_inner().screen_id)?;
        let hold = self.0.hold_markers(screen)?;
        // It says nothing, and keeps the markers lit as long as it lives.
        let silence = futures::stream::pending::<Infallible>().boxed();
        Ok(reply_stream(silence, move |never| {
            let _ = &hold;
            match never {}
        }))
    }

    async fn write_vendor(
        &self,
        request: Request<WriteVendorRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let WriteVendorRequest { device, tag, data } = request.into_inner();
        let tag = u8::try_from(tag)
            .ok()
            .filter(|tag| VENDOR_TAGS.contains(tag))
            .ok_or(RequestError::Invalid("vendor tag (expected 0x81..=0xfe)"))?;
        if data.len() > VendorData::CAPACITY {
            return Err(Status::invalid_argument(format!(
                "vendor payload exceeds {} bytes",
                VendorData::CAPACITY
            )));
        }
        self.named_device(device)?.write_vendor(tag, data)?;
        Ok(ok_empty())
    }

    async fn read_register(
        &self,
        request: Request<ReadRegisterRequest>,
    ) -> Result<Response<ReadRegisterReply>, Status> {
        let request = request.into_inner();
        let port = camera_from_wire(request.port).ok_or(RequestError::Invalid("port"))?;
        let bank = request_byte(request.bank, "bank")?;
        let address = request_byte(request.address, "address")?;
        let device = self.named_device(request.device)?;
        let data = device.read_register(port, bank, address).await?;
        Ok(Response::new(ReadRegisterReply { data: data.into() }))
    }

    async fn write_register(
        &self,
        request: Request<WriteRegisterRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let request = request.into_inner();
        let port = camera_from_wire(request.port).ok_or(RequestError::Invalid("port"))?;
        let bank = request_byte(request.bank, "bank")?;
        let address = request_byte(request.address, "address")?;
        let data = request_byte(request.data, "data")?;
        let device = self.named_device(request.device)?;
        device.write_register(port, bank, address, data).await?;
        Ok(ok_empty())
    }

    async fn flash_settings(
        &self,
        request: Request<FlashSettingsRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let device = self.named_device(request.into_inner().device)?;
        device.flash_settings().await?;
        Ok(ok_empty())
    }

    async fn clear_zero(&self, request: Request<Device>) -> Result<Response<ZeroReply>, Status> {
        let outcome = self.device(request.get_ref())?.clear_zero().await?;
        Ok(Response::new(outcome.into()))
    }

    async fn reset_zero(&self, request: Request<Device>) -> Result<Response<ZeroReply>, Status> {
        let outcome = self.device(request.get_ref())?.reset_zero().await?;
        Ok(Response::new(outcome.into()))
    }

    async fn save_zero(&self, request: Request<Device>) -> Result<Response<ZeroReply>, Status> {
        let outcome = self.device(request.get_ref())?.save_zero().await?;
        Ok(Response::new(outcome.into()))
    }

    async fn zero(&self, request: Request<ZeroRequest>) -> Result<Response<ZeroReply>, Status> {
        let request = request.into_inner();
        let device = self.named_device(request.device)?;
        let sight = request
            .translation
            .map(|sight| Translation3::from(Vector3::from(sight)));
        let target = request.target.ok_or(RequestError::Missing("target"))?;
        let target = Point2::from(Vector2::from(target));
        let aim = requested_pose(request.tracking_event)?;
        let outcome = device.zero(sight, target, aim).await?;
        Ok(Response::new(outcome.into()))
    }
}
