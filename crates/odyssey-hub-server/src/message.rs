use odyssey_hub_common::config::UnreadableConfig;

use crate::hub_service::HubService;

/// What the hub tells the program that runs it.
#[derive(Debug)]
pub enum Message {
    ServerInit(Result<Started, std::io::Error>),
    /// Someone started Odyssey again.
    BringToFront,
    /// The hub stopped after it ran.
    Stop,
}

/// The hub runs.
#[derive(Debug)]
pub struct Started {
    /// To call it directly, without its socket.
    pub hub: HubService,
    /// The settings that were damaged. The hub started with the defaults for them.
    pub unreadable: Vec<UnreadableConfig>,
}
