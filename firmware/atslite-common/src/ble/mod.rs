mod board;
pub mod host;

pub(crate) use board::NETCORE_VERSION_RECORD;
pub use board::run;
pub use tracker_link::{l2cap_bridge, netcore, peripheral};
