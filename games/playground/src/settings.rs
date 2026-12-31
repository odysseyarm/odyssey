//! Player settings, saved as JSON in the user's configuration directory.

use std::path::{Path, PathBuf};

use app_dirs2::{AppDataType, AppInfo};
use bevy::prelude::{ResMut, Resource};
use odyssey_common::ScreenId;
use serde::{Deserialize, Serialize};

use crate::graphics::{AntiAliasing, Graphics, Level, Quality, Resolution};

const APP: AppInfo = AppInfo {
    name: "odyssey-playground",
    author: "odysseyarm",
};

#[derive(Resource, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// `None` until the first start has seen the graphics card.
    pub(crate) graphics: Option<Graphics>,
    pub(crate) vertical_sync: bool,
    /// Frames per second, or 0 for no limit.
    pub(crate) frame_limit: u32,
    /// Shows how many frames the game draws in a second.
    pub(crate) frame_rate: bool,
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
            graphics: None,
            vertical_sync: true,
            frame_limit: 0,
            frame_rate: false,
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
    Quality,
    Resolution,
    AntiAliasing,
    Shadows,
    AmbientOcclusion,
    Bloom,
    RayTracing,
    Fullscreen,
    VerticalSync,
    FrameLimit,
    FrameRate,
    WindowEffect,
    EyeDistance,
    Volume,
    Music,
    Crosshairs,
    ReducedMotion,
    MousePlayer,
}

impl Setting {
    pub(crate) const GRAPHICS: [Self; 11] = [
        Self::Quality,
        Self::Resolution,
        Self::AntiAliasing,
        Self::Shadows,
        Self::AmbientOcclusion,
        Self::Bloom,
        Self::RayTracing,
        Self::Fullscreen,
        Self::VerticalSync,
        Self::FrameLimit,
        Self::FrameRate,
    ];
    pub(crate) const GAME: [Self; 7] = [
        Self::WindowEffect,
        Self::EyeDistance,
        Self::Volume,
        Self::Music,
        Self::Crosshairs,
        Self::ReducedMotion,
        Self::MousePlayer,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Quality => "Graphics quality",
            Self::Resolution => "Resolution",
            Self::AntiAliasing => "Anti-aliasing",
            Self::Shadows => "Shadows",
            Self::AmbientOcclusion => "Ambient occlusion",
            Self::Bloom => "Bloom",
            Self::RayTracing => "Ray tracing",
            Self::Fullscreen => "Full screen",
            Self::VerticalSync => "V-Sync",
            Self::FrameLimit => "Frame rate limit",
            Self::FrameRate => "Show frame rate",
            Self::WindowEffect => "ParaLXR",
            Self::EyeDistance => "ATS to eyes",
            Self::Volume => "Volume",
            Self::Music => "Music",
            Self::Crosshairs => "Crosshairs",
            Self::ReducedMotion => "Reduce motion",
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

    pub(crate) fn choose_graphics(&mut self, graphics: Graphics) {
        self.graphics = Some(graphics);
        self.save();
    }

    pub(crate) fn graphics(&self) -> Graphics {
        self.graphics.unwrap_or(const { Quality::High.graphics() })
    }

    /// The volume, from 0 to 1.
    pub(crate) fn loudness(&self) -> f32 {
        self.volume as f32 / 100.0
    }

    pub(crate) fn value(&self, setting: Setting) -> String {
        let on = |value: bool| if value { "On" } else { "Off" }.to_owned();
        let graphics = self.graphics();
        match setting {
            Setting::Quality => graphics
                .quality()
                .map_or("Custom", Quality::label)
                .to_owned(),
            Setting::Resolution => graphics.resolution.label(),
            Setting::AntiAliasing => match graphics.anti_aliasing {
                AntiAliasing::Off => "Off",
                AntiAliasing::Fxaa => "FXAA",
                AntiAliasing::Smaa => "SMAA",
            }
            .to_owned(),
            Setting::Shadows => graphics.shadows.label().to_owned(),
            Setting::AmbientOcclusion => graphics.ambient_occlusion.label().to_owned(),
            Setting::Bloom => on(graphics.bloom),
            Setting::RayTracing => graphics.ray_tracing.label().to_owned(),
            Setting::Fullscreen => on(self.fullscreen),
            Setting::VerticalSync => on(self.vertical_sync),
            Setting::FrameLimit if self.frame_limit == 0 => on(false),
            Setting::FrameLimit => self.frame_limit.to_string(),
            Setting::FrameRate => on(self.frame_rate),
            Setting::WindowEffect if self.window_effect == 0 => on(false),
            Setting::WindowEffect => format!("{}%", self.window_effect),
            Setting::EyeDistance => format!("{} cm", self.eye_distance),
            Setting::Volume => format!("{}%", self.volume),
            Setting::Music if self.music == 0 => on(false),
            Setting::Music => format!("{}%", self.music),
            Setting::Crosshairs => on(self.crosshairs),
            Setting::ReducedMotion => on(self.reduced_motion),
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
        let mut graphics = self.graphics();
        match setting {
            Setting::Quality => graphics = graphics.stepped(up)?,
            Setting::Resolution => {
                graphics.resolution = beside(&Resolution::ALL, graphics.resolution, up);
            }
            Setting::AntiAliasing => {
                use AntiAliasing::{Fxaa, Off, Smaa};
                graphics.anti_aliasing = beside(&[Off, Fxaa, Smaa], graphics.anti_aliasing, up);
            }
            Setting::Shadows => graphics.shadows = beside(&LEVELS[1..], graphics.shadows, up),
            Setting::AmbientOcclusion => {
                graphics.ambient_occlusion = beside(&LEVELS, graphics.ambient_occlusion, up);
            }
            Setting::Bloom => graphics.bloom = up,
            Setting::RayTracing => {
                graphics.ray_tracing = beside(&LEVELS[..4], graphics.ray_tracing, up);
            }
            Setting::Fullscreen => next.fullscreen = up,
            Setting::VerticalSync => next.vertical_sync = up,
            Setting::FrameLimit => {
                next.frame_limit = beside(&[30, 60, 120, 144, 240, 0], self.frame_limit, up);
            }
            Setting::FrameRate => next.frame_rate = up,
            Setting::WindowEffect => next.window_effect = step(self.window_effect, 25, 0, 100),
            Setting::EyeDistance => next.eye_distance = step(self.eye_distance, 5, 20, 100),
            Setting::Volume => next.volume = step(self.volume, 10, 0, 100),
            Setting::Music => next.music = step(self.music, 10, 0, 100),
            Setting::Crosshairs => next.crosshairs = up,
            Setting::ReducedMotion => next.reduced_motion = up,
            Setting::MousePlayer => next.mouse_player = up,
        }
        if graphics != self.graphics() {
            next.graphics = Some(graphics);
        }
        (next != *self).then_some(next)
    }
}

const LEVELS: [Level; 5] = [
    Level::Off,
    Level::Low,
    Level::Medium,
    Level::High,
    Level::Ultra,
];

/// The one after or before `now`, or `now` at the end of the list.
fn beside<T: Copy + PartialEq>(all: &[T], now: T, up: bool) -> T {
    let at = all.iter().position(|one| *one == now).unwrap_or(0);
    let at = if up { at + 1 } else { at.saturating_sub(1) };
    all.get(at).copied().unwrap_or(now)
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
        for setting in Setting::GRAPHICS.into_iter().chain(Setting::GAME) {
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
