//! Pairing a tracker, and the computers it remembers.

use odyssey_protocol::v1::{Capabilities, Request};
use tokio::sync::oneshot;

use super::{
    FakeLink, Harness, Owner, WAIT, fake_bonds, over_cable, over_dongle, over_radio,
    start_handler_with_links,
};
use crate::device_tasks::messages::{DeviceTaskMessage, TaskError};

#[tokio::test]
async fn pairing_is_refused_over_the_bluetooth_link_that_it_would_end() {
    for controls in [true, false] {
        let mut link = FakeLink::new();
        let links = over_radio(link.device.clone(), &Owner::default(), controls);
        let harness = start_handler_with_links(links);
        harness
            .ask(|reply| DeviceTaskMessage::PairSystemBluetooth {
                timeout_ms: 1000,
                reply,
            })
            .await
            .expect_err("there is no cable");
        let mut requests = link.requests().into_iter();
        assert!(!requests.any(|request| matches!(request, Request::StartPairing(_))));
    }
}

#[tokio::test]
async fn bond_requests_through_a_dongle_are_refused() {
    let mut link = FakeLink::new();
    let harness = start_handler_with_links(over_dongle(link.device.clone()));
    let refused = harness
        .ask(|reply| DeviceTaskMessage::ListBonds { reply })
        .await;
    assert!(matches!(refused, Err(TaskError::NotConnected(_))));
    let bd_addr = [9; 6];
    harness
        .ask(|reply| DeviceTaskMessage::RemoveBond { bd_addr, reply })
        .await
        .expect_err("no control link");
    assert_eq!(bonds::bond_requests(&mut link).len(), 0);
}

mod bonds {
    use odyssey_hub_common::bond::Bond;

    use super::*;

    fn handler_with(link: &FakeLink) -> Harness {
        start_handler_with_links(over_cable(link.device.clone()))
    }

    async fn list(harness: &Harness) -> Result<Vec<Bond>, TaskError> {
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

    pub(super) fn bond_requests(link: &mut FakeLink) -> Vec<Request> {
        let is_about_bonds =
            |request: &Request| matches!(request, Request::ListBonds | Request::RemoveBond(_));
        link.requests().into_iter().filter(is_about_bonds).collect()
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
