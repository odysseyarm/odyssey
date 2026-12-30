#[derive(Debug)]
pub enum Message {
    ServerInit(Result<Vec<odyssey_hub_common::config::UnreadableConfig>, std::io::Error>),
    BringToFront,
    Stop,
}
