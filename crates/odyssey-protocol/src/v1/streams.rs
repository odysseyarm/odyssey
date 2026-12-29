//! Which report streams the host on each link switched on, and which of the two gets its reports.
//!
//! A host switches only its own streams. USB carries the reports once its host has switched one on,
//! until the cable comes out, and BLE does otherwise. So a computer that only charges the unit
//! takes nothing from the one on Bluetooth, which also gets its reports back after the cable is out.
//! Trackers and the simulator share this rule.

use super::{Error, Link, PerLink, Stream, StreamAction, StreamUpdate};

/// The streams that are on for one host. All of them start off.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSet {
    pub imu: bool,
    pub impact: bool,
    pub markers: bool,
    /// Stays off on a unit that has no spots to send, see [`Streams::without_spots`].
    pub spots: bool,
    pub battery: bool,
}

/// The streams of one host.
#[derive(Clone, Copy, Debug, Default)]
struct HostStreams {
    on: StreamSet,
    /// Whether it ever switched one on.
    asked: bool,
}

/// The streams of the host on each link.
///
/// Since: Unreleased.
#[derive(Debug, Default)]
pub struct Streams {
    hosts: PerLink<HostStreams>,
    without_spots: bool,
}

impl Streams {
    /// The streams of a unit that refuses [`Stream::Spots`].
    ///
    /// Since: Unreleased.
    pub fn without_spots() -> Self {
        Self {
            without_spots: true,
            ..Self::default()
        }
    }

    /// What the host on `link` switched on.
    ///
    /// Since: Unreleased.
    pub fn on(&self, link: Link) -> StreamSet {
        self.hosts.get(link).on
    }

    /// The link that carries the reports, while USB connection `usb` is up, if any, and BLE is in
    /// session `ble`.
    ///
    /// USB keeps them when its host stops every stream, because a host does that for a moment to
    /// change the settings.
    ///
    /// Since: Unreleased.
    pub fn report_link(&self, usb: Option<u32>, ble: u32) -> Link {
        usb.map(|generation| Link::Usb { generation })
            .filter(|&link| self.hosts.get(link).asked)
            .unwrap_or(Link::Ble { session: ble })
    }

    /// Does what the host on `link` asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unsupported`] for a stream or an action that this unit does not have.
    ///
    /// Since: Unreleased.
    pub fn update(&self, link: Link, update: StreamUpdate) -> Result<(), Error> {
        #[cfg(feature = "defmt")]
        defmt::info!("StreamUpdate: {:?}", update);
        let mut host = self.hosts.get(link);
        let enable = match update.action {
            StreamAction::DisableAll => None,
            StreamAction::Enable => Some(true),
            StreamAction::Disable => Some(false),
            StreamAction::Unknown(_) => return Err(Error::Unsupported),
        };
        if let Some(enable) = enable {
            let stream = match update.stream {
                Stream::Spots if self.without_spots => return Err(Error::Unsupported),
                Stream::Spots => &mut host.on.spots,
                Stream::Markers => &mut host.on.markers,
                Stream::Imu => &mut host.on.imu,
                Stream::Impact => &mut host.on.impact,
                Stream::Battery => &mut host.on.battery,
                Stream::Unknown(_) => return Err(Error::Unsupported),
            };
            *stream = enable;
            host.asked |= enable;
        } else {
            host.on = StreamSet::default();
        }
        self.hosts.set(link, host);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Stream; 5] = [
        Stream::Imu,
        Stream::Impact,
        Stream::Markers,
        Stream::Spots,
        Stream::Battery,
    ];
    const USB: Link = Link::Usb { generation: 3 };
    const BLE: Link = Link::Ble { session: 3 };

    fn on(streams: &Streams, link: Link) -> [bool; 5] {
        let StreamSet {
            imu,
            impact,
            markers,
            spots,
            battery,
        } = streams.on(link);
        [imu, impact, markers, spots, battery]
    }

    fn enable_all(streams: &Streams, link: Link) {
        for stream in ALL {
            let action = StreamAction::Enable;
            let update = StreamUpdate { stream, action };
            streams.update(link, update).unwrap();
        }
    }

    fn disable_all(streams: &Streams, link: Link) {
        let action = StreamAction::DisableAll;
        let stream = Stream::Imu;
        let update = StreamUpdate { stream, action };
        streams.update(link, update).unwrap();
    }

    #[test]
    fn each_stream_is_switched_alone_and_all_can_be_stopped_together() {
        let streams = Streams::default();
        for (index, stream) in ALL.into_iter().enumerate() {
            let update = |action| streams.update(USB, StreamUpdate { stream, action });
            update(StreamAction::Enable).unwrap();
            let mut expected = [false; 5];
            expected[index] = true;
            assert_eq!(on(&streams, USB), expected);
            update(StreamAction::Disable).unwrap();
            assert_eq!(on(&streams, USB), [false; 5]);
        }
        enable_all(&streams, USB);
        disable_all(&streams, USB);
        assert_eq!(on(&streams, USB), [false; 5]);
    }

    #[test]
    fn a_host_switches_only_the_streams_of_its_own_link() {
        let streams = Streams::default();
        enable_all(&streams, BLE);
        assert_eq!(on(&streams, USB), [false; 5]);
        enable_all(&streams, USB);
        disable_all(&streams, USB);
        assert_eq!(on(&streams, BLE), [true; 5]);
    }

    #[test]
    fn streams_end_with_the_connection_or_session() {
        for (link, next) in [
            (USB, Link::Usb { generation: 4 }),
            (BLE, Link::Ble { session: 4 }),
        ] {
            let streams = Streams::default();
            enable_all(&streams, link);
            assert_eq!(on(&streams, next), [false; 5]);
            let update = StreamUpdate {
                stream: Stream::Imu,
                action: StreamAction::Enable,
            };
            streams.update(next, update).unwrap();
            assert_eq!(on(&streams, next), [true, false, false, false, false]);
        }
    }

    #[test]
    fn usb_carries_the_reports_once_its_host_asked_for_some() {
        let streams = Streams::default();
        enable_all(&streams, BLE);
        // A computer that only charges the unit, or stops what an earlier app left on.
        assert_eq!(streams.report_link(Some(3), 3), BLE);
        disable_all(&streams, USB);
        assert_eq!(streams.report_link(Some(3), 3), BLE);

        let stream = Stream::Imu;
        let update = |action| streams.update(USB, StreamUpdate { stream, action });
        update(StreamAction::Enable).unwrap();
        assert_eq!(streams.report_link(Some(3), 3), USB);
        // It stops them for a moment.
        disable_all(&streams, USB);
        assert_eq!(streams.report_link(Some(3), 3), USB);
        update(StreamAction::Enable).unwrap();

        // Asleep or unplugged, and then plugged into the next computer.
        assert_eq!(streams.report_link(None, 3), BLE);
        assert_eq!(streams.report_link(Some(4), 3), BLE);
    }

    #[test]
    fn a_unit_without_spots_refuses_only_their_stream() {
        let streams = Streams::without_spots();
        for stream in ALL {
            let action = StreamAction::Enable;
            let result = streams.update(USB, StreamUpdate { stream, action });
            assert_eq!(result.is_err(), stream == Stream::Spots);
        }
        disable_all(&streams, USB);
        assert_eq!(on(&streams, USB), [false; 5]);
    }
}
