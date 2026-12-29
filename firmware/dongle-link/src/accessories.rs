//! The dongle's links to marker boards and magazines, and what the host waits for on each.

use odyssey_protocol::accessory::{ACCESSORY_CAPACITY, Error, Profile};

use crate::Address;

/// A request of the host that is answered later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub id: u32,
    /// The USB connection it came from. A later one doesn't get the answer.
    pub generation: u32,
}

/// The accessories that have a slot.
///
/// A slot belongs to one accessory from the request to connect until its link has closed and the
/// host knows. Every request to connect or disconnect that gets `Ok` here is handed back once, by
/// the method that says when to answer it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accessories([Option<Accessory>; ACCESSORY_CAPACITY]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Accessory {
    address: Address,
    profile: Profile,
    state: State,
    /// The host that asked to disconnect waits for the answer.
    disconnect: Option<Ticket>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The host that asked to connect waits for the answer.
    Connecting(Ticket),
    Connected,
    /// The link is on its way down. `connect` waits for the answer that it failed.
    Closing {
        connect: Option<Ticket>,
    },
}

impl Accessory {
    /// Starts closing, unless it has started before.
    fn close(&mut self) {
        self.state = match self.state {
            State::Connecting(ticket) => State::Closing {
                connect: Some(ticket),
            },
            State::Connected => State::Closing { connect: None },
            closing @ State::Closing { .. } => closing,
        };
    }
}

impl Accessories {
    #[must_use]
    pub const fn new() -> Self {
        Self([None; ACCESSORY_CAPACITY])
    }

    /// Takes a slot for the accessory at `address`. The caller connects to it, and answers `ticket`
    /// before it calls [`Self::connected`].
    ///
    /// # Errors
    ///
    /// [`Error::Busy`] if the accessory has a slot, and [`Error::Capacity`] if there is none left.
    pub fn connect(
        &mut self,
        address: Address,
        profile: Profile,
        ticket: Ticket,
    ) -> Result<usize, Error> {
        if self.find(address).is_some() {
            return Err(Error::Busy);
        }
        let slot = self.0.iter().position(Option::is_none);
        let slot = slot.ok_or(Error::Capacity)?;
        self.0[slot] = Some(Accessory {
            address,
            profile,
            state: State::Connecting(ticket),
            disconnect: None,
        });
        Ok(slot)
    }

    /// The host knows that the accessory in `slot` is connected, and can send it commands.
    pub fn connected(&mut self, slot: usize) {
        if let Some(accessory) = &mut self.0[slot]
            && let State::Connecting(_) = accessory.state
        {
            accessory.state = State::Connected;
        }
    }

    #[must_use]
    pub fn is_connecting(&self, slot: usize) -> bool {
        self.0[slot].is_some_and(|accessory| matches!(accessory.state, State::Connecting(_)))
    }

    /// The slot of the marker board at `address`, if it takes commands now.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidProfile`] if it is another accessory, and otherwise
    /// [`Error::NotConnected`].
    pub fn marker_board(&self, address: Address) -> Result<usize, Error> {
        let (slot, accessory) = self.find(address).ok_or(Error::NotConnected)?;
        if accessory.profile != Profile::MarkerControlBoard {
            return Err(Error::InvalidProfile);
        }
        match accessory.state {
            State::Connected => Ok(slot),
            State::Connecting(_) | State::Closing { .. } => Err(Error::NotConnected),
        }
    }

    /// The host asks to disconnect the accessory at `address`. The caller stops the returned slot,
    /// and gets `ticket` back from [`Self::closed`].
    ///
    /// # Errors
    ///
    /// [`Error::NotConnected`] if the accessory has no slot, and [`Error::Busy`] if another request
    /// to disconnect waits already.
    pub fn disconnect(&mut self, address: Address, ticket: Ticket) -> Result<usize, Error> {
        let (slot, _) = self.find(address).ok_or(Error::NotConnected)?;
        let accessory = self.0[slot].as_mut().ok_or(Error::NotConnected)?;
        if accessory.disconnect.is_some() {
            return Err(Error::Busy);
        }
        accessory.disconnect = Some(ticket);
        accessory.close();
        Ok(slot)
    }

    /// The host is gone, and with it everybody who waits for an answer. The caller stops every
    /// slot.
    pub fn usb_lost(&mut self) {
        for accessory in self.0.iter_mut().flatten() {
            accessory.state = State::Closing { connect: None };
            accessory.disconnect = None;
        }
    }

    /// The link of `slot` closes now, whatever the reason. Returns the request to connect if it is
    /// still open. The caller answers it once the link has closed.
    pub fn closing(&mut self, slot: usize) -> Option<Ticket> {
        let accessory = self.0[slot].as_mut()?;
        accessory.close();
        match &mut accessory.state {
            State::Closing { connect } => connect.take(),
            State::Connecting(_) | State::Connected => None,
        }
    }

    /// The link of `slot` has closed, and the host knows. Returns a request to disconnect, which the
    /// caller answers before it calls this again. With `None`, the slot is free.
    pub fn closed(&mut self, slot: usize) -> Option<Ticket> {
        let ticket = self.0[slot].as_mut()?.disconnect.take();
        if ticket.is_none() {
            self.0[slot] = None;
        }
        ticket
    }

    /// How many are connected, and how many are connecting.
    #[must_use]
    pub fn count(&self) -> (usize, usize) {
        let count = |wanted: fn(&State) -> bool| {
            let accessories = self.0.iter().flatten();
            accessories.filter(|a| wanted(&a.state)).count()
        };
        (
            count(|state| matches!(state, State::Connected)),
            count(|state| matches!(state, State::Connecting(_))),
        )
    }

    fn find(&self, address: Address) -> Option<(usize, Accessory)> {
        let mut slots = self.0.iter().enumerate();
        slots.find_map(|(slot, accessory)| {
            accessory
                .filter(|accessory| accessory.address == address)
                .map(|accessory| (slot, accessory))
        })
    }
}

#[cfg(test)]
mod tests;
