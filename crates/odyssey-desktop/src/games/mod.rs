//! Games made for Odyssey trackers: the published list, and installing, removing and starting
//! them.
//!
//! A game is a zip file with `odyssey-game.json` at its root (see `docs/development/releases.md`).
//! It comes from a download listed in `games.json`, or from a file the user picks, and both go
//! through [`library`]. It is unpacked beside the installed games and swapped in whole, so a
//! failed or cancelled install leaves the previous version in place.
//!
//! Only builds with the `games-download` feature contain network code, and offline mode forbids
//! it.

mod archive;
mod download;
mod failure;
mod library;
mod list;
mod model;

pub(crate) use failure::Reason;
pub(crate) use library::Installed;
pub(crate) use list::Listed;
pub(crate) use model::{Action, Catalog, FileStep, Games, Job, Pending};
