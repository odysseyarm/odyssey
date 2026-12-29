//! Pairing a tracker with a dongle while both are plugged into this computer.
//!
//! The computer makes the key and gives it to both. That needs no radio, no pairing window and no
//! waiting, and nobody can listen in on it.

use odyssey_protocol::control::{MAX_BONDS, ble_address};
use odyssey_protocol::v1::{BondRecord, Capabilities, PairingError};
use tracing::{info, warn};

use super::hex_address::HexAddress;
use super::{MuxDevice, VmDevice};
use crate::{Error, Result};

/// A tracker and a dongle that now have the same key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paired {
    /// Bluetooth address of the tracker, which is how the dongle lists it.
    pub tracker: [u8; 6],
    /// Bluetooth address of the dongle, which is how the tracker lists it.
    pub dongle: [u8; 6],
    /// Another dongle or computer holds the tracker's Bluetooth link. The tracker connects to
    /// this dongle once that link ends.
    pub connected_elsewhere: bool,
}

impl MuxDevice {
    /// Pairs the dongle with `tracker`. Both have to be connected over USB. The dongle forgets the
    /// tracker that it had, and connects to this one as soon as it is in range.
    ///
    /// # Errors
    /// Returns [`Error::Pairing`] with [`PairingError::BondsFull`] when the tracker has no place
    /// for another pairing, [`Error::InvalidArgument`] when its firmware can't be paired like
    /// this, plus transport and request errors. The dongle keeps the tracker that it had if the
    /// new one takes no key.
    pub async fn pair_tracker(&self, tracker: &VmDevice) -> Result<Paired> {
        if !tracker
            .hello()
            .capabilities
            .contains(Capabilities::DERIVED_BLE_ADDRESS | Capabilities::BOND_MANAGEMENT)
        {
            return Err(Error::InvalidArgument(
                "the tracker can't be paired over USB",
            ));
        }
        let tracker_address = ble_address(tracker.hello().serial);
        let dongle_address = ble_address(self.hello().serial);

        let bonds = tracker.list_bonds().await?;
        let mut others = bonds.iter().filter(|bond| bond.addr != dongle_address);
        if others.clone().count() >= MAX_BONDS {
            return Err(Error::Pairing(PairingError::BondsFull));
        }

        let key = rand::random();
        // The dongle forgets its last tracker for the new one, so it goes last.
        tracker
            .add_bond(BondRecord::with_key(dongle_address, key))
            .await?;
        if let Err(error) = self
            .add_bond(BondRecord::with_key(tracker_address, key))
            .await
        {
            // Otherwise a key that no dongle has would keep one of the tracker's few places.
            if let Err(error) = tracker.remove_bond(dongle_address).await {
                warn!("could not take back the key of a failed pairing: {error}");
            }
            return Err(error);
        }
        info!(
            "paired tracker {} with dongle {} over USB",
            HexAddress(tracker_address),
            HexAddress(dongle_address)
        );
        Ok(Paired {
            tracker: tracker_address,
            dongle: dongle_address,
            connected_elsewhere: others.any(|bond| bond.connected),
        })
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::List;
    use odyssey_protocol::v1::{
        BondRef, BondSlot, DongleRequest, DongleResponse, Error as WireError, Request, Response,
    };

    use super::*;
    use crate::device::mux_device::test_dongle::{self, Dongle, dongle_hello};
    use crate::device::vm_device::test_peer::{self, Peer};

    const DONGLE: [u8; 6] = ble_address([9; 6]);
    const TRACKER: [u8; 6] = ble_address([1, 2, 3, 4, 5, 6]);

    struct Pair {
        pairing: tokio::task::JoinHandle<Result<Paired>>,
        tracker: Peer,
        dongle: Dongle,
    }

    impl Pair {
        /// Starts to pair a dongle with a tracker that has `bonds`.
        async fn start(bonds: &[BondSlot]) -> Self {
            let mut hello = test_peer::hello(512);
            hello.capabilities = Capabilities::DERIVED_BLE_ADDRESS | Capabilities::BOND_MANAGEMENT;
            let (tracker, mut peer) = Peer::behind(|outgoing, incoming| {
                VmDevice::from_hello_channels(hello, outgoing, incoming)
            });
            let (mux, dongle) = test_dongle::dongle().await;
            let pairing = tokio::spawn(async move { mux.pair_tracker(&tracker).await });
            let (id, request) = peer.request().await;
            assert!(matches!(request, Request::ListBonds));
            let mut list = List::default();
            list.0.extend_from_slice(bonds).unwrap();
            peer.answer(id, Ok(Response::Bonds(list))).await;
            Self {
                pairing,
                tracker: peer,
                dongle,
            }
        }

        async fn tracker_key(&mut self) -> (u16, BondRecord) {
            let (id, request) = self.tracker.request().await;
            let Request::AddBond(bond) = request else {
                panic!("expected a key: {request:?}");
            };
            (id, bond)
        }

        async fn dongle_key(&mut self) -> (u16, BondRecord) {
            let (id, request) = self.dongle.request().await;
            let DongleRequest::AddBond(bond) = request else {
                panic!("expected a key: {request:?}");
            };
            (id, bond)
        }
    }

    const fn slot(addr: [u8; 6], connected: bool) -> BondSlot {
        BondSlot { addr, connected }
    }

    #[tokio::test]
    async fn both_get_the_same_key_for_each_other() {
        let mut keys = Vec::new();
        for _ in 0..2 {
            let mut pair = Pair::start(&[]).await;
            let (id, of_tracker) = pair.tracker_key().await;
            assert!(
                pair.dongle.try_request().is_none(),
                "the dongle keeps its last tracker until the new one has the key"
            );
            pair.tracker.ok(id).await;
            let (id, of_dongle) = pair.dongle_key().await;
            pair.dongle.ok(id).await;
            assert_eq!((of_tracker.addr, of_dongle.addr), (DONGLE, TRACKER));
            assert_eq!(of_tracker.ltk, of_dongle.ltk);
            keys.push(of_tracker.ltk);
            assert_eq!(
                pair.pairing.await.unwrap().unwrap(),
                Paired {
                    tracker: TRACKER,
                    dongle: DONGLE,
                    connected_elsewhere: false,
                }
            );
        }
        assert_ne!(keys[0], keys[1], "every pairing has a key of its own");
    }

    #[tokio::test]
    async fn a_full_tracker_takes_only_a_dongle_that_it_knows() {
        let others: Vec<_> = (0..MAX_BONDS as u8).map(|n| slot([n; 6], false)).collect();
        let pair = Pair::start(&others).await;
        let error = pair.pairing.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::Pairing(PairingError::BondsFull)));

        let mut known = others;
        known[2] = slot(DONGLE, true);
        let mut pair = Pair::start(&known).await;
        let (id, _) = pair.tracker_key().await;
        pair.tracker.ok(id).await;
        let (id, _) = pair.dongle_key().await;
        pair.dongle.ok(id).await;
        assert!(!pair.pairing.await.unwrap().unwrap().connected_elsewhere);
    }

    #[tokio::test]
    async fn it_tells_that_another_host_has_the_tracker() {
        let mut pair = Pair::start(&[slot([7; 6], true)]).await;
        let (id, _) = pair.tracker_key().await;
        pair.tracker.ok(id).await;
        let (id, _) = pair.dongle_key().await;
        pair.dongle.ok(id).await;
        assert!(pair.pairing.await.unwrap().unwrap().connected_elsewhere);
    }

    #[tokio::test]
    async fn a_tracker_that_refuses_the_key_leaves_the_dongle_alone() {
        let mut pair = Pair::start(&[]).await;
        let (id, _) = pair.tracker_key().await;
        pair.tracker.answer(id, Err(WireError::Failed)).await;
        let error = pair.pairing.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::Device(WireError::Failed)));
        assert!(pair.dongle.try_request().is_none());
    }

    #[tokio::test]
    async fn a_dongle_that_refuses_the_key_frees_the_place_on_the_tracker() {
        let mut pair = Pair::start(&[]).await;
        let (id, _) = pair.tracker_key().await;
        pair.tracker.ok(id).await;
        let (id, _) = pair.dongle_key().await;
        pair.dongle
            .answer(id, Err::<DongleResponse, _>(WireError::Failed))
            .await;
        let (id, request) = pair.tracker.request().await;
        assert!(matches!(
            request,
            Request::RemoveBond(BondRef { addr: DONGLE })
        ));
        pair.tracker.ok(id).await;
        let error = pair.pairing.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::Device(WireError::Failed)));
    }

    #[tokio::test]
    async fn firmware_without_an_address_of_its_own_is_not_asked() {
        let (tracker, mut peer) = test_peer::link();
        let (mux, _dongle) = test_dongle::dongle().await;
        let error = mux.pair_tracker(&tracker).await.unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        assert!(peer.try_request().is_none());
        assert_eq!(mux.hello().serial, dongle_hello().serial);
    }
}
