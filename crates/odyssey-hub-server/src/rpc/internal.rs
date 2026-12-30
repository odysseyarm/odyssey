//! The `Internal` calls of our own tools. They carry no compatibility promise.

use futures::stream::BoxStream;
use odyssey_hub_common::accessory::NewAccessory;
use odyssey_hub_server_interface::internal_server::Internal;
use odyssey_hub_server_interface::{
    AccessoryRadiosReply, EmptyReply, EmptyRequest, EnrollAccessoryRequest, ResetMarkerModeRequest,
};
use tonic::{Request, Response, Status};

use super::{Rpc, ok_empty, reply_stream};

#[tonic::async_trait]
impl Internal for Rpc {
    type SubscribeAccessoryRadiosStream = BoxStream<'static, Result<AccessoryRadiosReply, Status>>;

    async fn get_accessory_radios(
        &self,
        request: Request<EmptyRequest>,
    ) -> Result<Response<AccessoryRadiosReply>, Status> {
        let _ = request;
        Ok(Response::new(self.0.accessory_radios().into()))
    }

    async fn subscribe_accessory_radios(
        &self,
        request: Request<EmptyRequest>,
    ) -> Result<Response<Self::SubscribeAccessoryRadiosStream>, Status> {
        let _ = request;
        let radios = self.0.subscribe_accessory_radios();
        Ok(reply_stream(radios, Into::into))
    }

    async fn enroll_accessory(
        &self,
        request: Request<EnrollAccessoryRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let (address, new): ([u8; 6], NewAccessory) = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        self.0.enroll_accessory(address, new).await?;
        Ok(ok_empty())
    }

    async fn reset_marker_mode(
        &self,
        request: Request<ResetMarkerModeRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let address = request
            .into_inner()
            .try_into()
            .map_err(Status::invalid_argument)?;
        self.0.reset_marker_mode(address).await?;
        Ok(ok_empty())
    }

    async fn bring_to_front(
        &self,
        request: Request<EmptyRequest>,
    ) -> Result<Response<EmptyReply>, Status> {
        let _ = request;
        if let Err(error) = self.0.app_message_sender.send(crate::Message::BringToFront) {
            tracing::error!("Failed to send BringToFront message: {error}");
            return Err(Status::internal("Failed to bring window to front"));
        }
        Ok(ok_empty())
    }
}
