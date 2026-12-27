//! The running handlers, one per unit. A unit can be found on its cable, through a dongle and over
//! the computer's own Bluetooth at the same time, by separate tasks.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use odyssey_hub_common::device::{Device, Transport};
use odyssey_protocol::control::ble_address;
use odyssey_usb::device::MuxDevice;
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tracing::info;

use super::context::{DeviceAddress, DeviceTaskContext};
use super::handler::{DeviceConnections, DeviceHandler, DeviceHandlerInit};
use super::messages::{DeviceChannels, DeviceTaskMessage, Message};

/// Capacity of a handler's control channel.
const HANDLER_CHANNEL_CAPACITY: usize = 32;

/// How the tasks that find a unit's links reach its handler.
#[derive(Clone, Debug)]
pub(super) struct RunningHandler {
    pub(super) commands: mpsc::Sender<DeviceTaskMessage>,
    /// Whether the handler has the unit's cable or is about to get it, so that no scan opens the
    /// unit again. The scan sets it when it queues the cable, and the handler when it attaches or
    /// loses one.
    pub(super) cable_in_use: Arc<AtomicBool>,
}

#[derive(Debug)]
struct HandlerTask {
    handler: RunningHandler,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HandlerTask {
    fn drop(&mut self) {
        // A dropped manager or a replaced slot must not detach a handler that
        // still owns USB streams and event broadcasters.
        self.task.abort();
    }
}

/// The handlers by device UUID, shared by every task that finds units.
#[derive(Clone, Debug, Default)]
pub(super) struct DeviceHandles(Arc<Mutex<HashMap<DeviceAddress, HandlerTask>>>);

impl DeviceHandles {
    /// Starts a handler for `device` and adds the unit to the device list. When a handler already
    /// serves the unit, returns that one instead, for the caller to give it the new link.
    pub(super) async fn start(
        &self,
        context: &DeviceTaskContext,
        device: Device,
        connections: DeviceConnections,
        hub_device: Option<(MuxDevice, DeviceAddress)>,
    ) -> Result<mpsc::Sender<DeviceTaskMessage>, RunningHandler> {
        let commands = {
            // Check and install under one lock, so two tasks that find the same unit at once
            // can't replace each other's handler.
            let mut handles = self.0.lock();
            if let Some(entry) = handles.get(&device.uuid)
                && !entry.task.is_finished()
            {
                return Err(entry.handler.clone());
            }
            let (commands, control_rx) = mpsc::channel(HANDLER_CHANNEL_CAPACITY);
            let cable_in_use = Arc::new(AtomicBool::new(device.transport == Transport::Usb));
            let task = DeviceHandler::spawn(DeviceHandlerInit {
                connections,
                device: device.clone(),
                control_rx,
                context: context.clone(),
                hub_device,
                self_tx: commands.downgrade(),
                cable_in_use: Arc::clone(&cable_in_use),
            });
            let handler = RunningHandler {
                commands: commands.clone(),
                cable_in_use,
            };
            handles.insert(device.uuid, HandlerTask { handler, task });
            commands
        };
        // The handler serves commands that need events (like Zero) once events are available.
        let channels = DeviceChannels {
            commands: Some(commands.clone()),
        };
        context
            .send_message(Message::Connect(device, channels))
            .await;
        Ok(commands)
    }

    /// The handler that serves a unit now.
    pub(super) fn running(&self, uuid: DeviceAddress) -> Option<RunningHandler> {
        self.0
            .lock()
            .get(&uuid)
            .filter(|entry| !entry.task.is_finished())
            .map(|entry| entry.handler.clone())
    }

    /// Whether a handler serves the unit with this BLE address, which is the unit's uuid made
    /// static random.
    pub(super) fn serves_address(&self, address: DeviceAddress) -> bool {
        self.0
            .lock()
            .iter()
            .any(|(uuid, entry)| ble_address(*uuid) == address && !entry.task.is_finished())
    }

    pub(super) fn forget_finished(&self) {
        self.0.lock().retain(|uuid, entry| {
            let running = !entry.task.is_finished();
            if !running {
                info!("Removed finished device handler for {uuid:02x?}");
            }
            running
        });
    }
}
