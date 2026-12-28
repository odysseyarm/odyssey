//! What the hub sends about screen groups. The hub builds these messages itself, so they only
//! convert one way.

use odyssey_hub_common::config::ScreenId;
use odyssey_hub_common::screens::{
    CalibratedScreen, LookAlike, MarkerMove, ScreenGroupChanged, ScreenGroupInfo, ScreenGroupList,
    ScreensInUse, TrackerScreens,
};

use crate::tracker_screens_reply::Uses;

fn screen(id: u32) -> Result<ScreenId, &'static str> {
    id.try_into()
        .map_err(|_conversion_error| "screen id out of range")
}

fn screens(ids: Vec<u32>) -> Result<Vec<ScreenId>, &'static str> {
    ids.into_iter().map(screen).collect()
}

impl TryFrom<crate::ScreenGroup> for ScreenGroupInfo {
    type Error = &'static str;

    fn try_from(group: crate::ScreenGroup) -> Result<Self, Self::Error> {
        Ok(Self {
            id: group.id.into(),
            marker_power: group.power().into(),
            name: group.name,
            screens: screens(group.screen_ids)?,
            exposure: group.preset.map(TryInto::try_into).transpose()?,
            automatic: group.automatic,
        })
    }
}

impl TryFrom<crate::CalibratedScreen> for CalibratedScreen {
    type Error = &'static str;

    fn try_from(calibrated: crate::CalibratedScreen) -> Result<Self, Self::Error> {
        Ok(Self {
            id: screen(calibrated.id)?,
            marker_power: calibrated.power().into(),
            markers: calibrated.markers.into_iter().map(Into::into).collect(),
            width_m: calibrated.width_m,
            height_m: calibrated.height_m,
            looks_like: screens(calibrated.looks_like)?,
        })
    }
}

impl TryFrom<crate::MarkerMove> for MarkerMove {
    type Error = &'static str;

    fn try_from(fix: crate::MarkerMove) -> Result<Self, Self::Error> {
        Ok(Self {
            marker: fix.marker as usize,
            to: fix.to.ok_or("marker move missing its place")?.into(),
            distance_m: fix.distance_m,
        })
    }
}

impl TryFrom<crate::LookAlike> for LookAlike {
    type Error = &'static str;

    fn try_from(found: crate::LookAlike) -> Result<Self, Self::Error> {
        Ok(Self {
            screen: screen(found.screen)?,
            like: screen(found.like)?,
            fix: found.r#move.map(TryInto::try_into).transpose()?,
        })
    }
}

impl TryFrom<crate::ScreenGroupListReply> for ScreenGroupList {
    type Error = &'static str;

    fn try_from(reply: crate::ScreenGroupListReply) -> Result<Self, Self::Error> {
        let overrides = reply.exposure_overrides.into_iter();
        Ok(Self {
            groups: all(reply.groups)?,
            screens: all(reply.screens)?,
            exposure_overrides: overrides
                .map(|tracker| {
                    let mode = tracker.mode().into();
                    let uuid = <[u8; 6]>::try_from(tracker.uuid)
                        .map_err(|_wrong_length| "tracker uuid must be 6 bytes")?;
                    Ok((uuid, mode))
                })
                .collect::<Result<_, Self::Error>>()?,
            start_group: reply.start_group.map(Into::into),
            look_alikes: all(reply.look_alikes)?,
        })
    }
}

fn all<W, T: TryFrom<W>>(items: Vec<W>) -> Result<Vec<T>, T::Error> {
    items.into_iter().map(TryInto::try_into).collect()
}

impl TryFrom<crate::TrackerScreensReply> for TrackerScreens {
    type Error = &'static str;

    fn try_from(reply: crate::TrackerScreensReply) -> Result<Self, Self::Error> {
        Ok(Self {
            exposure_mode: reply.exposure_mode().into(),
            uses: match reply.uses {
                Some(Uses::Group(id)) => Some(ScreensInUse::Group(id.into())),
                Some(Uses::Chosen(chosen)) => Some(ScreensInUse::Chosen(chosen.try_into()?)),
                None => None,
            },
            chosen_screens: screens(reply.chosen_screens)?,
            detected_screens: screens(reply.detected_screens)?,
            presets_supported: reply.presets_supported,
            apply_error: reply.apply_error,
        })
    }
}

impl From<crate::ScreenGroupChangeReply> for ScreenGroupChanged {
    fn from(reply: crate::ScreenGroupChangeReply) -> Self {
        Self {
            group: reply.group.into(),
            change: reply.change.into(),
            problem: reply.problem,
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::config::{ExposureMode, MarkerPower, ScreenExposurePreset};

    use super::*;
    use crate::{ExposureOverride, TrackingExposurePreset, Vector2};

    fn group(screen_ids: Vec<u32>) -> crate::ScreenGroup {
        crate::ScreenGroup {
            id: 0x1_0003,
            name: "Screens 1 and 4".to_owned(),
            power: crate::MarkerPower::High.into(),
            screen_ids,
            automatic: true,
            preset: Some(TrackingExposurePreset {
                exposure_us: 500,
                gain: 1,
            }),
        }
    }

    #[test]
    fn the_screens_and_groups_arrive_as_they_were_sent() {
        let list = ScreenGroupList::try_from(crate::ScreenGroupListReply {
            groups: vec![group(vec![0, 3])],
            screens: vec![crate::CalibratedScreen {
                id: 3,
                power: crate::MarkerPower::High.into(),
                markers: vec![Vector2 { x: 0.25, y: 1.0 }],
                width_m: 1.5,
                height_m: 0.75,
                looks_like: vec![2],
            }],
            exposure_overrides: vec![ExposureOverride {
                uuid: vec![7; 6],
                mode: crate::ExposureMode::Auto.into(),
            }],
            start_group: Some(0x1_0003),
            look_alikes: vec![crate::LookAlike {
                screen: 3,
                like: 2,
                r#move: Some(crate::MarkerMove {
                    marker: 5,
                    to: Some(Vector2 { x: 0.5, y: 0.0 }),
                    distance_m: 0.2,
                }),
            }],
        })
        .unwrap();
        let shown = ScreenGroupInfo {
            id: 0x1_0003.into(),
            name: "Screens 1 and 4".to_owned(),
            marker_power: MarkerPower::High,
            screens: vec![ScreenId::new(0), ScreenId::new(3)],
            exposure: Some(ScreenExposurePreset {
                exposure_us: 500,
                gain: 1,
            }),
            automatic: true,
        };
        assert_eq!(
            list,
            ScreenGroupList {
                groups: vec![shown.clone()],
                screens: vec![CalibratedScreen {
                    id: ScreenId::new(3),
                    marker_power: MarkerPower::High,
                    markers: vec![[0.25, 1.0].into()],
                    width_m: 1.5,
                    height_m: 0.75,
                    looks_like: vec![ScreenId::new(2)],
                }],
                exposure_overrides: vec![([7; 6], ExposureMode::Auto)],
                start_group: Some(shown.id),
                look_alikes: vec![LookAlike {
                    screen: ScreenId::new(3),
                    like: ScreenId::new(2),
                    fix: Some(MarkerMove {
                        marker: 5,
                        to: [0.5, 0.0].into(),
                        distance_m: 0.2,
                    }),
                }],
            }
        );

        let tracker = TrackerScreens::try_from(crate::TrackerScreensReply {
            uses: Some(Uses::Chosen(group(vec![0, 3]))),
            chosen_screens: vec![0, 3, 4],
            detected_screens: vec![3],
            exposure_mode: crate::ExposureMode::Fixed.into(),
            presets_supported: true,
            apply_error: Some("busy".to_owned()),
        });
        assert_eq!(
            tracker,
            Ok(TrackerScreens {
                uses: Some(ScreensInUse::Chosen(shown)),
                chosen_screens: [0, 3, 4].map(ScreenId::new).to_vec(),
                detected_screens: vec![ScreenId::new(3)],
                exposure_mode: ExposureMode::Fixed,
                presets_supported: true,
                apply_error: Some("busy".to_owned()),
            })
        );
    }

    #[test]
    fn a_number_that_no_screen_can_have_is_refused() {
        ScreenGroupInfo::try_from(group(vec![0, 256])).unwrap_err();
        TrackerScreens::try_from(crate::TrackerScreensReply {
            detected_screens: vec![256],
            ..crate::TrackerScreensReply::default()
        })
        .unwrap_err();
    }
}
