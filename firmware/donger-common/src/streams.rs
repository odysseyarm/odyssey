//! Which report streams are on. One set serves the whole unit, so a stream that was enabled over
//! one link goes on when reports move to the other.

use core::cell::Cell;

use odyssey_protocol::v1::{Error, Stream, StreamAction, StreamUpdate};

/// Whether one report stream is on.
#[derive(Debug, Default)]
pub struct StreamInfo(Cell<bool>);

impl StreamInfo {
    pub fn enabled(&self) -> bool {
        self.0.get()
    }
}

/// All streams start off.
#[derive(Debug, Default)]
pub struct StreamInfos {
    pub imu: StreamInfo,
    pub impact: StreamInfo,
    pub marker: StreamInfo,
    /// Stays off on a unit that has no spots to send, see [`Self::without_spots`].
    pub spots: StreamInfo,
    pub battery: StreamInfo,
    without_spots: bool,
}

impl StreamInfos {
    /// The streams of a unit that refuses [`Stream::Spots`].
    pub fn without_spots() -> Self {
        Self {
            without_spots: true,
            ..Self::default()
        }
    }

    /// Does what a host asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unsupported`] for a stream or an action that this unit does not have.
    pub fn update(&self, update: StreamUpdate) -> Result<(), Error> {
        defmt::info!("StreamUpdate: {:?}", update);
        let enable = match update.action {
            StreamAction::DisableAll => {
                let Self {
                    imu,
                    impact,
                    marker,
                    spots,
                    battery,
                    without_spots: _,
                } = self;
                for stream in [imu, impact, marker, spots, battery] {
                    stream.0.set(false);
                }
                return Ok(());
            }
            StreamAction::Enable => true,
            StreamAction::Disable => false,
            StreamAction::Unknown(_) => return Err(Error::Unsupported),
        };
        let stream = match update.stream {
            Stream::Spots if self.without_spots => return Err(Error::Unsupported),
            Stream::Spots => &self.spots,
            Stream::Markers => &self.marker,
            Stream::Imu => &self.imu,
            Stream::Impact => &self.impact,
            Stream::Battery => &self.battery,
            Stream::Unknown(_) => return Err(Error::Unsupported),
        };
        stream.0.set(enable);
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

    fn on(streams: &StreamInfos) -> [bool; 5] {
        let StreamInfos {
            imu,
            impact,
            marker,
            spots,
            battery,
            without_spots: _,
        } = streams;
        [imu, impact, marker, spots, battery].map(StreamInfo::enabled)
    }

    #[test]
    fn each_stream_is_switched_alone_and_all_can_be_stopped_together() {
        let streams = StreamInfos::default();
        for (index, stream) in ALL.into_iter().enumerate() {
            let update = |action| streams.update(StreamUpdate { stream, action });
            update(StreamAction::Enable).unwrap();
            let mut expected = [false; 5];
            expected[index] = true;
            assert_eq!(on(&streams), expected);
            update(StreamAction::Disable).unwrap();
            assert_eq!(on(&streams), [false; 5]);
        }
        for stream in ALL {
            let action = StreamAction::Enable;
            streams.update(StreamUpdate { stream, action }).unwrap();
        }
        let action = StreamAction::DisableAll;
        let stream = Stream::Imu;
        streams.update(StreamUpdate { stream, action }).unwrap();
        assert_eq!(on(&streams), [false; 5]);
    }

    #[test]
    fn a_unit_without_spots_refuses_only_their_stream() {
        let streams = StreamInfos::without_spots();
        for stream in ALL {
            let action = StreamAction::Enable;
            let result = streams.update(StreamUpdate { stream, action });
            assert_eq!(result.is_err(), stream == Stream::Spots);
        }
        let action = StreamAction::DisableAll;
        let stream = Stream::Spots;
        streams.update(StreamUpdate { stream, action }).unwrap();
        assert_eq!(on(&streams), [false; 5]);
    }
}
