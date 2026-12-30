//! The hub's gRPC server on the local socket, for every program but Desktop: the public `Service` and
//! the few `Internal` calls of our own tools.
//!
//! [`Rpc`] checks what a request says, calls [`HubService`] and turns the answer into a message.

mod accessory_info;
mod internal;
mod request;
mod service;
mod status;

use futures::StreamExt as _;
use futures::stream::BoxStream;
use odyssey_hub_server_interface::EmptyReply;
use tonic::{Response, Status};

use crate::hub_service::HubService;

/// Serves the hub to other programs.
#[derive(Clone)]
pub(crate) struct Rpc(pub HubService);

fn ok_empty() -> Response<EmptyReply> {
    Response::new(EmptyReply {})
}

/// Sends a client a reply for each item of `states`.
fn reply_stream<T: 'static, Reply: 'static>(
    states: BoxStream<'static, T>,
    reply: impl Fn(T) -> Reply + Send + 'static,
) -> Response<BoxStream<'static, Result<Reply, Status>>> {
    Response::new(Box::pin(states.map(move |state| Ok(reply(state)))))
}

#[cfg(test)]
mod tests;
