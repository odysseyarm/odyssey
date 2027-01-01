//! The dialog about settings files that the hub server or Desktop couldn't read at startup.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use odyssey_hub_common::config::{ConfigFile, UnreadableConfig, UnreadableReason, set_aside};

use crate::components::scroll::scroll_area;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::theme::{self, Palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Tells the user which settings files couldn't be read, and offers to start new ones in place of
/// the damaged ones.
#[derive(Default)]
pub(crate) struct UnreadableSettings {
    files: Vec<UnreadableConfig>,
    /// Where the damaged files are that new ones took the place of.
    kept: Vec<PathBuf>,
    working: bool,
    failed: bool,
}

/// What came of [`start_new_files`].
struct Outcome {
    kept: Vec<PathBuf>,
    /// The files that still can't be read.
    remaining: Vec<UnreadableConfig>,
    failed: bool,
}

/// Renames the damaged ones of `files`. The next save of each starts a new file.
async fn start_new_files(files: Vec<UnreadableConfig>) -> Outcome {
    let mut outcome = Outcome {
        kept: Vec::new(),
        remaining: Vec::new(),
        failed: false,
    };
    for file in files {
        if !is_damaged(&file) {
            outcome.remaining.push(file);
            continue;
        }
        match set_aside(&file.path).await {
            Ok(kept) => outcome.kept.extend(kept),
            Err(error) => {
                tracing::error!("Couldn't rename {}: {error}", file.path.display());
                outcome.failed = true;
                outcome.remaining.push(file);
            }
        }
    }
    outcome
}

fn is_damaged(file: &UnreadableConfig) -> bool {
    matches!(file.reason, UnreadableReason::Damaged(_))
}

fn file_label(file: ConfigFile) -> String {
    match file {
        ConfigFile::ShotLookbacks => "Shot lookbacks".into(),
        ConfigFile::Zeros => "Zeros".into(),
        ConfigFile::SightOffsets => "Sight offsets".into(),
        ConfigFile::ScreenCalibration(id) => format!("Calibration of {}", screen_label(id)),
        ConfigFile::Accessories => "Paired accessories".into(),
        ConfigFile::UiState => "Displays and other choices".into(),
    }
}

impl UnreadableSettings {
    /// Adds `files` to the dialog. The hub server and Desktop each report their own.
    pub(crate) fn report(&mut self, files: Vec<UnreadableConfig>, cx: &mut Context<Self>) {
        self.files.extend(files);
        self.failed = false;
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.working {
            *self = Self::default();
            cx.notify();
        }
    }

    fn start_new_files(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        self.working = true;
        self.failed = false;
        let files = self.files.clone();
        let count = files.len();
        let unchanged = Outcome {
            kept: Vec::new(),
            remaining: files.clone(),
            failed: true,
        };
        let renamed = runtime::spawn(start_new_files(files));
        cx.spawn(async move |this, cx| {
            let outcome = renamed.await.unwrap_or(unchanged);
            let _ = this.update(cx, |this, cx| {
                this.kept.extend(outcome.kept);
                this.failed = outcome.failed;
                // What was reported in the meantime stays.
                this.files.splice(..count, outcome.remaining);
                this.working = false;
                cx.notify();
            });
            // The Screens page tells about the same files.
            cx.update(|cx| {
                let workspace = cx.global::<WorkspaceHandle>().0.clone();
                workspace.update(cx, Workspace::refresh_calibrations);
            });
        })
        .detach();
        cx.notify();
    }

    fn files(&self, p: &Palette) -> impl IntoElement + use<> {
        let rows = self.files.iter().map(|file| {
            let mut details = div()
                .flex()
                .flex_col()
                .gap_1()
                .text_sm()
                .text_color(p.fg_muted);
            if !is_damaged(file) {
                details = details
                    .child("Couldn't open this file. Check its permissions, then restart Odyssey.");
            }
            let label = div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg_strong)
                .child(file_label(file.file));
            div().flex().flex_col().gap_1().child(label).child(
                details
                    .child(file.path.display().to_string())
                    .child(file.reason.to_string()),
            )
        });
        let list = div()
            .id("unreadable-settings-list")
            .max_h(px(340.0))
            .flex()
            .flex_col()
            .gap_4()
            .children(rows);
        scroll_area("unreadable-settings-scroll", div(), list)
    }

    /// The title, the content and the buttons.
    fn question(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> (&'static str, Vec<AnyElement>, Vec<ui::Button>) {
        let damaged = self.files.iter().any(is_damaged);
        let mut content = vec![
            div()
                .text_sm()
                .child(
                    "Odyssey uses the default settings for these, and can't save changes to them.",
                )
                .into_any_element(),
            self.files(p).into_any_element(),
        ];
        if self.failed {
            let failed = "Couldn't rename the damaged files. Close other programs that use them, then try again.";
            content.push(ui::alert(AlertKind::Danger, p, failed).into_any_element());
        } else if damaged {
            let offer = "Start new files to save changes again. Odyssey keeps the damaged files next to the new ones.";
            content.push(div().text_sm().child(offer).into_any_element());
        }
        let dismiss = |label, kind| {
            button("keep-unreadable-settings", label, kind, p)
                .disabled(self.working)
                .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)))
        };
        let buttons = if damaged {
            let start = button(
                "start-new-settings",
                "Start new files",
                ButtonKind::Primary,
                p,
            )
            .disabled(self.working)
            .on_click(cx.listener(|this, _, _, cx| this.start_new_files(cx)));
            vec![start, dismiss("Not now", ButtonKind::Secondary)]
        } else {
            vec![dismiss("Close", ButtonKind::Primary)]
        };
        ("Couldn't read some of your settings", content, buttons)
    }

    fn done(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> (&'static str, Vec<AnyElement>, Vec<ui::Button>) {
        let text = "Odyssey saves your settings again. The damaged files are in the same folder, with \"damaged\" in their names.";
        let content = vec![div().text_sm().child(text).into_any_element()];
        let close = button("keep-unreadable-settings", "Close", ButtonKind::Primary, p)
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)));
        let show = self.kept.first().cloned().map(|path| {
            button(
                "show-damaged-settings",
                "Show files",
                ButtonKind::Secondary,
                p,
            )
            .on_click(move |_, _, cx| cx.reveal_path(&path))
        });
        let buttons = std::iter::once(close).chain(show).collect();
        ("New settings files started", content, buttons)
    }
}

impl Render for UnreadableSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.files.is_empty() && self.kept.is_empty() {
            return div().into_any_element();
        }
        let p = &theme::PALETTE;
        let (title, content, buttons) = if self.files.is_empty() {
            self.done(p, cx)
        } else {
            self.question(p, cx)
        };
        let card = ui::card(p)
            .id("unreadable-settings")
            .occlude()
            .w_full()
            .max_w(px(560.0))
            .max_h_full()
            .gap_4()
            .child(ui::card_title(p, title))
            .children(content)
            .child(div().flex().flex_wrap().gap_3().children(buttons));
        div()
            .id("unreadable-settings-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.6))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .child(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A damaged file is of no use where it is, and one that can't be opened may be fine.
    #[tokio::test]
    async fn only_damaged_files_make_room_for_new_ones() {
        let directory = tempfile::tempdir().unwrap();
        let damaged = |name: &str| UnreadableConfig {
            file: ConfigFile::Zeros,
            path: directory.path().join(name),
            reason: UnreadableReason::Damaged("invalid".into()),
        };
        // Its new name would be too long for the system.
        let long = format!("{}.json", "x".repeat(250));
        let files = vec![
            damaged("zeros.json"),
            damaged("removed-by-hand.json"),
            damaged(&long),
            UnreadableConfig {
                reason: UnreadableReason::NoAccess("denied".into()),
                ..damaged("locked.json")
            },
        ];
        for name in ["zeros.json", &long, "locked.json"] {
            std::fs::write(directory.path().join(name), "{").unwrap();
        }

        let outcome = start_new_files(files).await;

        let kept = directory.path().join("zeros.damaged-1.json");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{");
        assert_eq!(outcome.kept, [kept]);
        assert!(outcome.failed);
        let remaining: Vec<_> = outcome.remaining.iter().map(|file| &file.path).collect();
        let expected = [&long, "locked.json"].map(|name| directory.path().join(name));
        assert_eq!(remaining, expected.each_ref());
        assert!(expected.iter().all(|path| path.exists()));
    }
}
