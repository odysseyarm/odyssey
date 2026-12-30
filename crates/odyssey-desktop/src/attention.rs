//! What on the Devices page needs someone to act, for the mark beside it in the menu.

use odyssey_hub_common::device::{DeviceGate, DfuMode};

use crate::hub::Hub;
use crate::views::accessories::radios::accessory_problem_text;
use crate::views::{device_name_in, dongle_message, gate_message};

/// One line for each problem, starting with the name of the device.
pub(crate) fn problems(hub: &Hub) -> Vec<String> {
    let trackers = hub.devices.iter().filter_map(|device| {
        let problem = match gate_message(device.gate) {
            // The dongle is in this list too, and it is what has to be updated.
            Some(_) if device.gate == DeviceGate::DongleUpdateRequired => return None,
            Some(message) => message,
            None if device.dfu != DfuMode::None && !device.control => {
                "In update mode. Finish or restart its firmware update."
            }
            None => return None,
        };
        Some((device_name_in(device, &hub.devices), problem.to_owned()))
    });
    let dongles = hub.dongles.iter().filter_map(|dongle| {
        let problem = dongle_message(dongle.state)?;
        Some((hub.dongle_name(&dongle.id), problem.to_owned()))
    });
    let mut accessories: Vec<_> = hub
        .accessory_radios
        .iter()
        .flat_map(|radio| &radio.connections)
        .filter_map(|connection| {
            let (info, _) = hub.accessories.get(&connection.address)?;
            let problem = connection.problem.as_ref()?;
            let text = accessory_problem_text(&info.radio, connection.state, problem);
            Some((info.name.clone(), text))
        })
        .collect();
    accessories.sort();
    trackers
        .chain(dongles)
        .chain(accessories)
        .map(|(name, problem)| format!("{name}: {problem}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use odyssey_hub_common::accessory::{
        AccessoryConnectionInfo, AccessoryConnectionState, AccessoryInfo, AccessoryProblem,
        AccessoryRadio, AccessoryRadioInfo, AccessoryType,
    };
    use odyssey_hub_common::device::Device;

    use super::*;
    use crate::hub::HubHandle;
    use crate::test_app::{start, tracker};

    #[gpui::test]
    fn only_what_someone_has_to_fix_is_a_problem(cx: &mut TestAppContext) {
        start(cx);
        cx.update(|cx| {
            let hub = cx.global::<HubHandle>().0.clone();
            hub.update(cx, |hub, _| {
                hub.devices = vec![
                    tracker([1; 6]),
                    Device {
                        gate: DeviceGate::UpdateRequired,
                        name: Device::name_bytes("Red pistol"),
                        ..tracker([2; 6])
                    },
                    // Its dongle is what has to be updated.
                    Device {
                        gate: DeviceGate::DongleUpdateRequired,
                        ..tracker([7; 6])
                    },
                    // It is being updated right now.
                    Device {
                        dfu: DfuMode::Bootloader,
                        ..tracker([3; 6])
                    },
                    Device {
                        dfu: DfuMode::Bootloader,
                        control: false,
                        name: Device::name_bytes("Blue pistol"),
                        ..tracker([4; 6])
                    },
                ];
                let board = |name: &str| {
                    AccessoryInfo::with_defaults(name, AccessoryType::MarkerControlBoard)
                };
                hub.accessories = [
                    ([5; 6], (board("Left board"), false)),
                    ([6; 6], (board("Right board"), false)),
                    ([7; 6], (board("Board that is off"), false)),
                ]
                .into();
                hub.accessory_radios = vec![AccessoryRadioInfo {
                    connections: [
                        ([5; 6], AccessoryConnectionState::Connected, None),
                        (
                            [6; 6],
                            AccessoryConnectionState::Failed,
                            Some(AccessoryProblem::BoardOutdated),
                        ),
                        ([7; 6], AccessoryConnectionState::OutOfRange, None),
                    ]
                    .map(|(address, state, problem)| AccessoryConnectionInfo {
                        address,
                        state,
                        problem,
                        firmware_version: None,
                    })
                    .into(),
                    radio: AccessoryRadio::System,
                    name: String::new(),
                    is_default: true,
                    available: true,
                    accessory_supported: true,
                    connected_accessories: 1,
                    connecting_accessories: 0,
                    connected_trackers: 0,
                    capacity: None,
                    accessory_capacity: None,
                    nearby: vec![],
                    problem: None,
                }];
            });
            let problems = problems(hub.read(cx));
            let names: Vec<&str> = problems
                .iter()
                .filter_map(|problem| problem.split(':').next())
                .collect();
            assert_eq!(names, ["Red pistol", "Blue pistol", "Right board"]);
        });
    }
}
