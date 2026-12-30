//! The accessories that the user paired, and the file they are saved in.

use std::sync::Arc;

use odyssey_hub_common::accessory::{AccessoryInfoMap, WrongAssignment};
use odyssey_hub_common::config::{ConfigError, accessory_map_save_async};
use tokio::sync::{Mutex, watch};

/// The one writer of the saved accessories. Clones share the same ones.
///
/// A change is saved first and applies after that, so a client hears when it isn't kept.
#[derive(Clone, Debug, Default)]
pub(crate) struct AccessoryStore {
    accessories: watch::Sender<AccessoryInfoMap>,
    /// Held from the read to the write of a change, so that no other one gets lost in between.
    editing: Arc<Mutex<()>>,
    /// False keeps the accessories in memory, as tests need.
    persistent: bool,
}

/// Why the accessories stay as they are.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AccessoryEditError {
    #[error("accessory not found")]
    NotFound,
    #[error(transparent)]
    WrongAssignment(#[from] WrongAssignment),
    /// What the client sent makes no sense.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("failed to save the accessories: {0}")]
    NotSaved(#[from] ConfigError),
}

impl AccessoryStore {
    /// Accessories read from their file, saved back to it on every change.
    pub(crate) fn saved(accessories: AccessoryInfoMap) -> Self {
        Self {
            accessories: watch::Sender::new(accessories),
            persistent: true,
            ..Self::default()
        }
    }

    pub(crate) fn current(&self) -> AccessoryInfoMap {
        self.accessories.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<AccessoryInfoMap> {
        self.accessories.subscribe()
    }

    /// Applies `edit` to the accessories. A refused edit changes nothing, and neither does one that
    /// can't be saved.
    pub(crate) async fn edit(
        &self,
        edit: impl FnOnce(&mut AccessoryInfoMap) -> Result<(), AccessoryEditError>,
    ) -> Result<(), AccessoryEditError> {
        let _editing = self.editing.lock().await;
        let saved = self.current();
        let mut accessories = saved.clone();
        edit(&mut accessories)?;
        if accessories == saved {
            return Ok(());
        }
        if self.persistent {
            save(&accessories).await?;
        } else {
            // Other tasks get their turn here, as they do during a save.
            tokio::task::yield_now().await;
        }
        self.accessories.send_replace(accessories);
        Ok(())
    }
}

/// Leaves simulated accessories out of the user's own files.
async fn save(accessories: &AccessoryInfoMap) -> Result<(), ConfigError> {
    #[cfg(feature = "sim")]
    let accessories = &accessories
        .iter()
        .filter(|(address, _)| crate::sim::persists(**address))
        .map(|(address, info)| (*address, info.clone()))
        .collect();
    accessory_map_save_async(accessories).await
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::accessory::{AccessoryInfo, AccessoryType};

    use super::*;

    fn magazine(name: &str) -> AccessoryInfo {
        AccessoryInfo::with_defaults(name, AccessoryType::DryFireMag)
    }

    #[tokio::test]
    async fn a_refused_edit_changes_nothing() {
        let store = AccessoryStore::default();
        let mut changes = store.subscribe();
        let refused = store
            .edit(|accessories| {
                accessories.insert([1; 6], magazine("magazine"));
                Err(AccessoryEditError::NotFound)
            })
            .await;
        assert!(matches!(refused, Err(AccessoryEditError::NotFound)));
        assert!(store.current().is_empty());
        assert!(!changes.has_changed().unwrap());

        let edit = |accessories: &mut AccessoryInfoMap| {
            accessories.insert([1; 6], magazine("magazine"));
            Ok(())
        };
        store.edit(edit).await.unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        store.edit(edit).await.unwrap();
        assert!(!changes.has_changed().unwrap(), "it is the same");
    }

    /// Each edit starts from the result of the one before, however they overlap.
    #[tokio::test]
    async fn edits_at_the_same_time_all_count() {
        let store = AccessoryStore::default();
        let edits = (1..=20).map(|id| {
            let store = store.clone();
            tokio::spawn(async move {
                let edit = |accessories: &mut AccessoryInfoMap| {
                    accessories.insert([id; 6], magazine("magazine"));
                    Ok(())
                };
                store.edit(edit).await.unwrap();
            })
        });
        for edit in edits.collect::<Vec<_>>() {
            edit.await.unwrap();
        }
        assert_eq!(store.current().len(), 20);
    }
}
