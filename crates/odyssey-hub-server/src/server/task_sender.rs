use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};

use super::rpc_error::{RpcError, Task};
use crate::device_tasks::Reply;

/// The command channel of one device task or dongle task.
pub(super) struct TaskSender<Message> {
    /// For error messages.
    task: Task,
    sender: mpsc::Sender<Message>,
}

impl<Message> TaskSender<Message> {
    pub(super) fn new(task: Task, sender: mpsc::Sender<Message>) -> Self {
        Self { task, sender }
    }

    /// Sends the command that `command` builds around a fresh reply channel and
    /// waits for the task's answer. Waits for room in the channel if it is full.
    pub(super) async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Message,
    ) -> Result<T, RpcError> {
        let (reply, answer) = oneshot::channel();
        let task = self.task;
        self.sender.send(command(reply)).await.map_err(|cause| {
            tracing::debug!("{task} task closed its command channel: {cause}");
            RpcError::TaskEnded(task)
        })?;
        match answer.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(RpcError::TaskFailed(task, error)),
            Err(cause) => {
                tracing::debug!("{task} task dropped its reply: {cause}");
                Err(RpcError::ReplyDropped(task))
            }
        }
    }

    /// Sends a command that has no reply, failing at once if the channel is full.
    pub(super) fn send_now(&self, command: Message) -> Result<(), RpcError> {
        let task = self.task;
        self.sender.try_send(command).map_err(|cause| {
            tracing::debug!("{task} task rejected a command: {cause}");
            match cause {
                TrySendError::Full(_) => RpcError::TaskBusy(task),
                TrySendError::Closed(_) => RpcError::TaskEnded(task),
            }
        })
    }
}
