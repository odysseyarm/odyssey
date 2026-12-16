//! The firmware manifest the Home page shares with every device row.

use gpui::Context;
use odyssey_hub_server::firmware::{self, FirmwareManifest};

use crate::runtime;

/// The firmware this Desktop was installed with, shared across all device
/// firmware update rows, and why there is none, for the Devices page. `None`
/// in both while the pack is still being read.
pub(super) struct FirmwareManifestModel {
    pub(super) manifest: Option<FirmwareManifest>,
    pub(super) error: Option<String>,
}

impl FirmwareManifestModel {
    pub(super) fn new(cx: &mut Context<'_, Self>) -> Self {
        // A pack named by policy can sit on a slow mount, so it is read off the UI thread.
        let load =
            runtime::spawn(async { tokio::task::spawn_blocking(firmware::load_manifest).await });
        cx.spawn(async move |this, cx| {
            let loaded = match load.await {
                Ok(Ok(loaded)) => loaded.map_err(|error| error.to_string()),
                Ok(Err(error)) | Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                match loaded {
                    Ok(manifest) => this.manifest = Some(manifest),
                    Err(error) => {
                        tracing::warn!("Could not load the firmware pack: {error}");
                        this.error = Some(format!(
                            "Odyssey couldn't read the firmware files that came with it. Reinstall Odyssey. ({error})"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            manifest: None,
            error: None,
        }
    }
}
