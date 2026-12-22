//! The hub's gRPC server: `HubServer` and its implementations of the public `Service` RPCs
//! and the app-only `Internal` RPCs.

mod accessory_info;
mod device_uuid;
mod hub_server;
mod internal;
mod rpc_error;
mod service;
mod task_sender;

pub(crate) use hub_server::HubServer;
