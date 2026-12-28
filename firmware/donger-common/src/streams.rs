//! Which report streams the host on each link switched on.
//!
//! A host switches only its own, and what the unit measures and sends follows the link that carries
//! the reports. So a computer that stops every stream over USB leaves those of another one on
//! Bluetooth alone, and its reports go on when the cable comes out.

use core::cell::Cell;

use odyssey_protocol::v1::{Error, Stream, StreamAction, StreamUpdate};

use crate::links::Link;

/// The streams that are on for one host. All of them start off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSet {
    pub imu: bool,
    pub impact: bool,
    pub markers: bool,
    /// Stays off on a unit that has no spots to send, see [`Streams::without_spots`].
    pub spots: bool,
    pub battery: bool,
}

/// The connection or session that switched its streams last, and those.
type LastSet = Cell<(u32, StreamSet)>;

/// The streams of the host on each link. They end with its connection or session.
#[derive(Debug, Default)]
pub struct Streams {
    usb: LastSet,
    ble: LastSet,
    without_spots: bool,
}

impl Streams {
    /// The streams of a unit that refuses [`Stream::Spots`].
    pub fn without_spots() -> Self {
        Self {
            without_spots: true,
            ..Self::default()
        }
    }

    fn last(&self, link: Link) -> (&LastSet, u32) {
        match link {
            Link::Usb { generation } => (&self.usb, generation),
            Link::Ble { session } => (&self.ble, session),
        }
    }

    /// What the host on `link` switched on.
    pub fn on(&self, link: Link) -> StreamSet {
        let (last, id) = self.last(link);
        let (set_id, set) = last.get();
        if set_id == id {
            set
        } else {
            StreamSet::default()
        }
    }

    /// Does what the host on `link` asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unsupported`] for a stream or an action that this unit does not have.
    pub fn update(&self, link: Link, update: StreamUpdate) -> Result<(), Error> {
        defmt::info!("StreamUpdate: {:?}", update);
        let mut set = self.on(link);
        let enable = match update.action {
            StreamAction::DisableAll => None,
            StreamAction::Enable => Some(true),
            StreamAction::Disable => Some(false),
            StreamAction::Unknown(_) => return Err(Error::Unsupported),
        };
        if let Some(enable) = enable {
            let stream = match update.stream {
                Stream::Spots if self.without_spots => return Err(Error::Unsupported),
                Stream::Spots => &mut set.spots,
                Stream::Markers => &mut set.markers,
                Stream::Imu => &mut set.imu,
                Stream::Impact => &mut set.impact,
                Stream::Battery => &mut set.battery,
                Stream::Unknown(_) => return Err(Error::Unsupported),
            };
            *stream = enable;
        } else {
            set = StreamSet::default();
        }
        let (last, id) = self.last(link);
        last.set((id, set));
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
