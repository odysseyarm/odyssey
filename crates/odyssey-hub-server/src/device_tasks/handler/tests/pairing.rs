//! Pairing a tracker, and the computers it remembers.

use odyssey_hub_common::device::{Device, Transport};
use odyssey_hub_common::events::DeviceEventKind;
use odyssey_protocol::DeviceName;
use odyssey_protocol::v1::{BondedDevice, Capabilities, PairingResult, Request, UnitMsg};
use tokio::sync::oneshot;

use super::{
    FakeLink, Harness, WAIT, device, encode, fake_bonds, start_handler, start_handler_with_links,
};
use crate::device_tasks::messages::{DeviceTaskMessage, TaskError};

#[tokio::test]
async fn pairing_started_twice_reports_one_outcome() {
    let link = FakeLink::new();
    let plugged_in = Device {
        transport: Transport::Usb,
        ..device(true)
    };
    let mut harness = start_handler_with_links(plugged_in, None, Some(link.device.clone()), None);
    for _ in 0..2 {
        let (reply, started) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::StartPairing {
                timeout_ms: 1000,
                reply,
            })
            .await;
        started.await.unwrap().expect("the unit starts pairing");
        // Lets the watcher of this attempt start waiting.
        tokio::task::yield_now().await;
    }
    link.to_host
        .send(encode(&UnitMsg::PairingResult(PairingResult {
            result: Ok(BondedDevice {
                addr: [9; 6],
                name: DeviceName::from_str_lossy("dongle"),
            }),
        })))
        .await
        .expect("fake unit is running");
    loop {
        if let DeviceEventKind::PairingResult {
            success,
            paired_address,
            ..
        } = harness.next_device_event().await
        {
            assert!(success, "the replaced attempt reports nothing");
            assert_eq!(paired_address, [9; 6]);
            break;
        }
    }
}

#[tokio::test]
async fn pairing_is_refused_over_the_bluetooth_link_that_it_would_end() {
    let mut link = FakeLink::new();
    let harness = start_handler_with_links(device(true), None, Some(link.device.clone()), None);
    let (reply, started) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::StartPairing {
            timeout_ms: 1000,
            reply,
        })
        .await;
    let refused = started.await.unwrap();
    assert!(matches!(refused, Err(TaskError::NotConnected(_))));
    let mut requests = link.requests().into_iter();
    assert!(!requests.any(|request| matches!(request, Request::StartPairing(_))));
}

#[tokio::test]
async fn bond_requests_without_a_control_link_are_refused() {
    let harness = start_handler(Device {
        events_connected: true,
        ..device(false)
    });
    let (reply, answer) = oneshot::channel();
    harness.send(DeviceTaskMessage::ListBonds { reply }).await;
    let refused = answer.await.unwrap();
    assert!(matches!(refused, Err(TaskError::NotConnected(_))));
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::RemoveBond {
            bd_addr: [9; 6],
            reply,
        })
        .await;
    answer.await.unwrap().expect_err("no control link");
}

mod bonds {
    use super::*;
    use crate::device_tasks::messages::BondInfo;

    /// The events link keeps the handler's startup config read off the control link, which
    /// lists only `capabilities`.
    fn handler_with(link: &FakeLink) -> Harness {
        start_handler_with_links(
            Device {
                events_connected: true,
                ..device(true)
            },
            None,
            Some(link.device.clone()),
            Some(FakeLink::new().device),
        )
    }

    async fn list(harness: &Harness) -> Result<Vec<BondInfo>, TaskError> {
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::ListBonds { reply }).await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    async fn remove(harness: &Harness, bd_addr: [u8; 6]) -> Result<(), TaskError> {
        let (reply, answer) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::RemoveBond { bd_addr, reply })
            .await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    /// The requests the unit got that are not the handler's startup config reads.
    fn bond_requests(link: &mut FakeLink) -> Vec<Request> {
        link.requests()
            .into_iter()
            .filter(|request| !matches!(request, Request::ReadConfig(_)))
            .collect()
    }

    #[tokio::test]
    async fn bond_management_without_the_capability_sends_nothing_to_the_unit() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::default());
        let harness = handler_with(&link);
        list(&harness)
            .await
            .expect_err("bond management is not listed");
        remove(&harness, [1; 6])
            .await
            .expect_err("bond management is not listed");
        assert!(bond_requests(&mut link).is_empty());
    }

    #[tokio::test]
    async fn list_bonds_returns_the_units_slots() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::BOND_MANAGEMENT);
        let harness = handler_with(&link);
        let bonds = list(&harness).await.expect("listed");
        assert_eq!(
            bonds
                .iter()
                .map(|bond| (bond.bd_addr, bond.connected))
                .collect::<Vec<_>>(),
            fake_bonds().map(|slot| (slot.addr, slot.connected))
        );
        assert!(matches!(
            bond_requests(&mut link).as_slice(),
            [Request::ListBonds]
        ));
    }

    #[tokio::test]
    async fn remove_bond_sends_the_address() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::BOND_MANAGEMENT);
        let harness = handler_with(&link);
        remove(&harness, [1, 2, 3, 4, 5, 6]).await.expect("removed");
        assert!(matches!(
            bond_requests(&mut link).as_slice(),
            [Request::RemoveBond(bond)] if bond.addr == [1, 2, 3, 4, 5, 6]
        ));
    }
}
