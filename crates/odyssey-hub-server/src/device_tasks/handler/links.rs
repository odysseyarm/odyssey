//! What a unit is reached by: its cable, a Bluetooth link, or both.
//!
//! Firmware streams over USB while plugged in and over BLE otherwise, and keeps the BLE connection
//! the whole time. So the cable is the link in use while there is one, and the Bluetooth link
//! waits next to it with its streams subscribed. When the cable is pulled, the reports the
//! firmware sends over BLE straight away are forwarded before the USB scan notices.
//!
//! Everything a client sees about a unit's connection is worked out from [`Links`].

use std::sync::Arc;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_usb::device::{MuxDevice, VmDevice};
use tracing::info;

use crate::device_tasks::availability;
use crate::device_tasks::connection::{gate, streams_refused};
use crate::device_tasks::sensor_streams::{DeviceStreamEvent, SensorStreams};

/// Stands for the task that found a Bluetooth link. A unit may already have moved to another
/// dongle while the old one's task finishes, and only the task that added a link can remove it.
pub(in crate::device_tasks) type Owner = Arc<()>;

/// An open link and the sensor streams that come over it.
pub(in crate::device_tasks) struct Link {
    pub(super) device: VmDevice,
    pub(super) sensors: SensorStreams,
}

impl Link {
    /// Its streams are not started yet.
    pub(in crate::device_tasks) fn new(device: VmDevice) -> Self {
        Self {
            device,
            sensors: SensorStreams::stopped(),
        }
    }

    /// Whether reports can come over it.
    pub(super) fn can_stream(&self) -> bool {
        self.device.control_ready() && !streams_refused(self.device.hello())
    }

    /// Stops the streams of a link that is gone, without the Disable for each that their drop
    /// would send.
    ///
    /// The unit may have firmware that shares one set of subscriptions between its links, and the
    /// link that stays still needs them.
    pub(super) fn detach(mut self) {
        self.device.forget_streams();
        self.sensors.stop();
    }

    /// The reports of the next transfer, or `None` once when the streams end.
    async fn next_transfer(&mut self) -> Option<Vec<DeviceStreamEvent>> {
        let reports = self.sensors.next_transfer().await;
        if reports.is_none() {
            info!("Sensor streams over {} ended", self.device.link_name());
            self.sensors.stop();
        }
        reports
    }
}

/// A USB cable, which always carries control.
struct Cable<L> {
    link: L,
    /// The unit's application takes the request that starts a firmware update over DFU.
    dfu: bool,
}

/// A Bluetooth link.
pub(in crate::device_tasks) struct Radio<L> {
    pub(in crate::device_tasks) link: L,
    pub(in crate::device_tasks) owner: Owner,
    /// Whether the unit can be controlled over it: over the computer's own Bluetooth, but not
    /// through a dongle.
    pub(in crate::device_tasks) controls: bool,
    /// The dongle it goes through and the unit's address there.
    pub(in crate::device_tasks) dongle: Option<(MuxDevice, [u8; 6])>,
}

/// The links of one unit. `L` is [`Link`], and a number in tests.
pub(in crate::device_tasks) struct Links<L = Link> {
    cable: Option<Cable<L>>,
    radio: Option<Radio<L>>,
}

impl<L> Default for Links<L> {
    fn default() -> Self {
        Self {
            cable: None,
            radio: None,
        }
    }
}

impl<L> Links<L> {
    pub(in crate::device_tasks) fn over_cable(link: L, dfu: bool) -> Self {
        let mut links = Self::default();
        links.add_cable(link, dfu);
        links
    }

    pub(in crate::device_tasks) fn over_radio(radio: Radio<L>) -> Self {
        let mut links = Self::default();
        links.add_radio(radio);
        links
    }

    /// Returns the link of a cable that was there before. It is from before a reboot or a
    /// re-enumeration.
    pub(super) fn add_cable(&mut self, link: L, dfu: bool) -> Option<L> {
        self.cable
            .replace(Cable { link, dfu })
            .map(|cable| cable.link)
    }

    /// `None` if the cable was removed before.
    pub(super) fn remove_cable(&mut self) -> Option<L> {
        self.cable.take().map(|cable| cable.link)
    }

    /// Returns the link that this one replaces: a unit has one Bluetooth link at a time.
    pub(super) fn add_radio(&mut self, radio: Radio<L>) -> Option<L> {
        self.radio.replace(radio).map(|radio| radio.link)
    }

    /// `None` if the Bluetooth link isn't, or is no longer, the one that `owner` added.
    pub(super) fn remove_radio(&mut self, owner: &Owner) -> Option<L> {
        self.radio
            .take_if(|radio| Arc::ptr_eq(&radio.owner, owner))
            .map(|radio| radio.link)
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.cable.is_none() && self.radio.is_none()
    }

    pub(super) fn cable(&self) -> Option<&L> {
        self.cable.as_ref().map(|cable| &cable.link)
    }

    pub(super) const fn radio(&self) -> Option<&Radio<L>> {
        self.radio.as_ref()
    }

    /// Every link, in the order to try them for a request.
    pub(super) fn iter(&self) -> impl Iterator<Item = &L> {
        self.cable()
            .into_iter()
            .chain(self.radio().map(|radio| &radio.link))
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut L> {
        let cable = self.cable.as_mut().map(|cable| &mut cable.link);
        let radio = self.radio.as_mut().map(|radio| &mut radio.link);
        cable.into_iter().chain(radio)
    }

    /// The link that the unit's reports come over.
    pub(super) fn in_use(&self) -> Option<&L> {
        self.iter().next()
    }

    /// The link for what only a cable or the computer's own Bluetooth carries.
    pub(super) fn control(&self) -> Option<&L> {
        self.cable()
            .or_else(|| Some(&self.radio().filter(|radio| radio.controls)?.link))
    }
}

impl Links {
    pub(super) fn are_streaming(&self) -> bool {
        self.iter().any(|link| link.sensors.is_running())
    }

    /// The next reports over any link, or `None` once when the streams of one end. Reports reach
    /// the Bluetooth link before the scan sees the cable go, and count like any other.
    pub(super) async fn next_transfer(&mut self) -> Option<Vec<DeviceStreamEvent>> {
        async fn of(link: Option<&mut Link>) -> Option<Vec<DeviceStreamEvent>> {
            match link {
                Some(link) if link.sensors.is_running() => link.next_transfer().await,
                _ => std::future::pending().await,
            }
        }
        let mut links = self.iter_mut();
        let (first, second) = (links.next(), links.next());
        tokio::select! {
            biased;
            reports = of(first) => reports,
            reports = of(second) => reports,
        }
    }

    /// Writes what `device` says about its connection. Nothing else changes these fields once the
    /// unit has a link, so they can't disagree with each other.
    pub(in crate::device_tasks) fn describe(&self, device: &mut Device) {
        device.control = self.control().is_some();
        device.dfu = match &self.cable {
            Some(Cable { dfu: true, .. }) => DfuMode::Application,
            _ => DfuMode::None,
        };
        let Some(link) = self.in_use() else {
            device.events_connected = false;
            return;
        };
        (device.transport, device.events_transport) = if self.cable.is_some() {
            (Transport::Usb, EventsTransport::Wired)
        } else {
            // No value names the computer's own adapter: OTA and the device list go by `UsbMux`
            // for every unit that only Bluetooth reaches.
            (Transport::UsbMux, EventsTransport::Bluetooth)
        };
        device.events_connected = link.can_stream();
        device.gate = if link.device.control_ready() {
            gate(link.device.hello())
        } else {
            DeviceGate::UpdateRequired
        };
        device.availability = availability::cached(&link.device);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn radio(link: u32, owner: &Owner, controls: bool) -> Radio<u32> {
        Radio {
            link,
            owner: Arc::clone(owner),
            controls,
            dongle: None,
        }
    }

    fn all(links: &Links<u32>) -> Vec<u32> {
        links.iter().copied().collect()
    }

    #[test]
    fn the_cable_is_used_first_and_bluetooth_goes_on_without_it() {
        let owner = Owner::default();
        let mut links = Links::over_radio(radio(1, &owner, false));
        assert_eq!((links.in_use(), links.control()), (Some(&1), None));
        assert_eq!(links.add_cable(2, false), None);
        assert_eq!((links.in_use(), links.control()), (Some(&2), Some(&2)));
        assert_eq!(all(&links), [2, 1]);
        assert_eq!(links.remove_cable(), Some(2));
        assert_eq!(links.remove_cable(), None, "the scan tells about it again");
        assert_eq!((links.in_use(), links.control()), (Some(&1), None));
    }

    /// The computer's own Bluetooth controls a unit. After the unit moved to a dongle, that link is
    /// gone, although its task says so only later.
    #[test]
    fn a_dongle_takes_over_from_the_computers_own_bluetooth() {
        let (computer, dongle) = (Owner::default(), Owner::default());
        let mut links = Links::over_radio(radio(1, &computer, true));
        assert_eq!(links.control(), Some(&1));
        assert_eq!(links.add_radio(radio(2, &dongle, false)), Some(1));
        assert_eq!((links.in_use(), links.control()), (Some(&2), None));
        assert_eq!(links.remove_radio(&computer), None);
        assert_eq!(all(&links), [2]);
        assert_eq!(links.remove_radio(&dongle), Some(2));
        assert!(links.is_empty());
    }

    #[derive(Clone, Copy, Debug)]
    enum Step {
        AddCable,
        RemoveCable,
        /// The number says who: the computer's own Bluetooth or one of two dongles.
        AddRadio(usize),
        RemoveRadio(usize),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            Just(Step::AddCable),
            Just(Step::RemoveCable),
            (0..3_usize).prop_map(Step::AddRadio),
            (0..3_usize).prop_map(Step::RemoveRadio),
        ]
    }

    proptest! {
        #[test]
        fn a_link_that_is_gone_is_never_used_again(
            steps in proptest::collection::vec(step(), 1..40),
        ) {
            const COMPUTER: usize = 0;
            let owners = [(); 3].map(Arc::new);
            let mut links = Links::default();
            // Every link that was handed in and not handed back, and what it is.
            let mut open: Vec<(u32, Option<usize>)> = Vec::new();
            for (link, step) in (1..).zip(steps) {
                let gone = match step {
                    Step::AddCable => links.add_cable(link, false),
                    Step::RemoveCable => links.remove_cable(),
                    Step::AddRadio(who) => {
                        links.add_radio(radio(link, &owners[who], who == COMPUTER))
                    }
                    Step::RemoveRadio(who) => links.remove_radio(&owners[who]),
                };
                if let Some(gone) = gone {
                    let index = open.iter().position(|(open, _)| *open == gone);
                    let (_, who) = open.remove(index.expect("a link is handed back once"));
                    match step {
                        Step::AddCable | Step::RemoveCable => prop_assert_eq!(who, None),
                        Step::AddRadio(_) => prop_assert!(who.is_some()),
                        Step::RemoveRadio(owner) => prop_assert_eq!(who, Some(owner)),
                    }
                }
                match step {
                    Step::AddCable => open.push((link, None)),
                    Step::AddRadio(who) => open.push((link, Some(who))),
                    Step::RemoveCable => prop_assert!(open.iter().all(|(_, who)| who.is_some())),
                    Step::RemoveRadio(owner) => {
                        prop_assert!(open.iter().all(|(_, who)| *who != Some(owner)));
                    }
                }
                let mut used = all(&links);
                prop_assert_eq!(links.in_use(), used.first());
                used.sort_unstable();
                let mut known: Vec<u32> = open.iter().map(|(link, _)| *link).collect();
                known.sort_unstable();
                prop_assert_eq!(used, known, "it uses exactly the links that are open");
                prop_assert_eq!(links.is_empty(), open.is_empty());
                let controls = open.iter().find(|(_, who)| who.is_none());
                let controls = controls.or_else(|| open.iter().find(|(_, who)| *who == Some(COMPUTER)));
                prop_assert_eq!(links.control(), controls.map(|(link, _)| link));
            }
        }
    }
}
