//! Player settings, saved as JSON in the user's configuration directory.

use std::path::{Path, PathBuf};

use app_dirs2::{AppDataType, AppInfo};
use bevy::prelude::{ResMut, Resource};
use odyssey_common::ScreenId;
use serde::{Deserialize, Serialize};

const APP: AppInfo = AppInfo {
    name: "odyssey-playground",
    author: "odysseyarm",
};

#[derive(Resource, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) ray_tracing: bool,
    /// Rays per pixel: 1, 2 or 4.
    pub(crate) samples: u32,
    /// Percentage of the player's movement the view follows.
    pub(crate) window_effect: u32,
    /// Centimeters from the tracker back to the player's eyes.
    pub(crate) eye_distance: u32,
    /// Percentage.
    pub(crate) volume: u32,
    /// Percentage of the volume.
    pub(crate) music: u32,
    pub(crate) crosshairs: bool,
    pub(crate) reduced_motion: bool,
    pub(crate) fullscreen: bool,
    /// The mouse is a player of its own next to the trackers.
    pub(crate) mouse_player: bool,
    /// Screen id the player last chose among several calibrated ones.
    pub(crate) screen: Option<ScreenId>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ray_tracing: true,
            samples: 2,
            window_effect: 100,
            eye_distance: 60,
            volume: 70,
            music: 50,
            crosshairs: true,
            reduced_motion: false,
            fullscreen: true,
            mouse_player: false,
            screen: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    RayTracing,
    Detail,
    WindowEffect,
    EyeDistance,
    Volume,
    Music,
    Crosshairs,
    ReducedMotion,
    Fullscreen,
    MousePlayer,
}

impl Setting {
    pub(crate) const ALL: [Self; 10] = [
        Self::RayTracing,
        Self::Detail,
        Self::WindowEffect,
        Self::EyeDistance,
        Self::Volume,
        Self::Music,
        Self::Crosshairs,
        Self::ReducedMotion,
        Self::Fullscreen,
        Self::MousePlayer,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::RayTracing => "Ray tracing",
            Self::Detail => "Detail",
            Self::WindowEffect => "ParaLXR",
            Self::EyeDistance => "ATS to eyes",
            Self::Volume => "Volume",
            Self::Music => "Music",
            Self::Crosshairs => "Crosshairs",
            Self::ReducedMotion => "Reduce motion",
            Self::Fullscreen => "Full screen",
            Self::MousePlayer => "Mouse joins as a player",
        }
    }
}

impl Settings {
    pub(crate) fn load() -> Self {
        path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let written = path().map(|path| write(&path, &serde_json::to_vec_pretty(self)?));
        if let Some(Err(error)) = written {
            bevy::log::warn!("settings were not saved: {error}");
        }
    }

    /// Moves a setting by one step. At the end of its range nothing happens, and the resource does
    /// not count as changed.
    pub(crate) fn step(settings: &mut ResMut<Self>, setting: Setting, up: bool) {
        if let Some(changed) = settings.stepped(setting, up) {
            changed.save();
            **settings = changed;
        }
    }

    /// Remembers the screen that the player chose.
    pub(crate) fn play_on(&mut self, id: ScreenId) {
        self.screen = Some(id);
        self.save();
    }

    /// The volume, from 0 to 1.
    pub(crate) fn loudness(&self) -> f32 {
        self.volume as f32 / 100.0
    }

    pub(crate) fn value(&self, setting: Setting) -> String {
        let on = |value: bool| if value { "On" } else { "Off" }.to_owned();
        match setting {
            Setting::RayTracing => on(self.ray_tracing),
            Setting::Detail => match self.samples {
                1 => "Low",
                2 => "Medium",
                _ => "High",
            }
            .to_owned(),
            Setting::WindowEffect if self.window_effect == 0 => on(false),
            Setting::WindowEffect => format!("{}%", self.window_effect),
            Setting::EyeDistance => format!("{} cm", self.eye_distance),
            Setting::Volume => format!("{}%", self.volume),
            Setting::Music if self.music == 0 => on(false),
            Setting::Music => format!("{}%", self.music),
            Setting::Crosshairs => on(self.crosshairs),
            Setting::ReducedMotion => on(self.reduced_motion),
            Setting::Fullscreen => on(self.fullscreen),
            Setting::MousePlayer => on(self.mouse_player),
        }
    }

    /// The settings after one step up or down, or `None` at the end of the range.
    fn stepped(&self, setting: Setting, up: bool) -> Option<Self> {
        let step = |value: u32, by: u32, low: u32, high: u32| {
            if up {
                value + by
            } else {
                value.saturating_sub(by)
            }
            .clamp(low, high)
        };
        let mut next = self.clone();
        match setting {
            Setting::RayTracing => next.ray_tracing = up,
            Setting::Detail => {
                next.samples = if up {
                    self.samples * 2
                } else {
                    self.samples / 2
                }
                .clamp(1, 4);
            }
            Setting::WindowEffect => next.window_effect = step(self.window_effect, 25, 0, 100),
            Setting::EyeDistance => next.eye_distance = step(self.eye_distance, 5, 20, 100),
            Setting::Volume => next.volume = step(self.volume, 10, 0, 100),
            Setting::Music => next.music = step(self.music, 10, 0, 100),
            Setting::Crosshairs => next.crosshairs = up,
            Setting::ReducedMotion => next.reduced_motion = up,
            Setting::Fullscreen => next.fullscreen = up,
            Setting::MousePlayer => next.mouse_player = up,
        }
        (next != *self).then_some(next)
    }
}

/// Replaces the file by renaming a complete one over it, because two copies of the game may
/// save and load it at once.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let complete = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&complete, bytes)?;
    std::fs::rename(complete, path)
}

fn path() -> Option<PathBuf> {
    let root = app_dirs2::get_app_root(AppDataType::UserConfig, &APP).ok()?;
    Some(root.join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_stops_at_both_ends() {
        for setting in Setting::ALL {
            for up in [true, false] {
                let mut settings = Settings::default();
                let mut steps = 0;
                while let Some(next) = settings.stepped(setting, up) {
                    settings = next;
                    steps += 1;
                    assert!(steps < 30, "{setting:?} never stops");
                }
            }
        }
    }

    #[test]
    fn an_older_file_keeps_defaults_for_new_settings() {
        let settings: Settings = serde_json::from_str(r#"{ "volume": 20 }"#).unwrap();
        assert_eq!(
            settings,
            Settings {
                volume: 20,
                ..Settings::default()
            }
        );
    }
}
