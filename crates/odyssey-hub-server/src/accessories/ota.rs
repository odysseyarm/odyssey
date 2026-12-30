//! Over-the-air update of a marker control board.
//!
//! This is the marker's half of the radio OTA flow: it picks the firmware
//! entry, downloads and hashes the images, and hands them to
//! [`crate::firmware::ota::send`] through [`MarkerOtaTransport`]. `send` is the
//! same session ATS Lite uses; only the transport differs (see that module for
//! the comparison).
//!
//! [`Link`] is already connected to the marker over whichever radio the user
//! picked, the host's own adapter or an Odyssey dongle; `accessories/transport.rs`
//! selects the transport. The marker has one bootloader, never updated over the radio, so
//! [`MARKER_BOOTLOADER`] is a constant rather than a version the unit reports, as ATS Lite does.

use std::time::Duration;

use odyssey_hub_common::accessory::{AccessoryInfo, AccessoryProblem, MarkerUpdateStep};
use odyssey_hub_common::firmware_version::{FirmwareChannel, FirmwareVersion};
use odyssey_protocol::ota::{self, Code, Request, Status};
use tokio::sync::watch;

use super::Link;
use super::transport::LinkPurpose;
use crate::firmware::ota::{Expected, OtaError, OtaTransport, check_receipt, check_status};
use crate::firmware::{self, MARKER_BOOTLOADER};

/// How long the marker gets to reboot after the commit and reconnect
/// reporting the new versions.
const APP_VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_RETRY_DELAY: Duration = Duration::from_millis(500);

/// How many bytes of the firmware the board has, and how many there are.
pub(super) type Progress = watch::Sender<(u32, u32)>;

/// Updates the connected marker to the firmware the manifest offers it, and tells `progress` how
/// much of it the board has.
pub(super) async fn update(
    link: &mut Link,
    info: &AccessoryInfo,
    desktop_version: &semver::Version,
    progress: &Progress,
) -> Result<MarkerUpdateStep, AccessoryProblem> {
    let status = read_status(link).await?;
    if status.supported == 0 {
        return Err(AccessoryProblem::BoardOutdated);
    }

    let manifest = firmware::load_manifest()
        .map_err(|error| format!("the firmware list can't be read: {error}"))?;
    // The marker is single-core: it reports no net core and its entries carry no net-core image.
    let entry = firmware::select_firmware(
        &manifest,
        "marker-control-board",
        desktop_version,
        &semver::Version::new(0, 0, 0),
    )
    .offered
    .ok_or("this version of Odyssey has no firmware for the board")?
    .clone();
    let installed = link.marker_firmware_version().known().map(Into::into);
    let bundled = entry
        .version
        .parse::<FirmwareVersion>()
        .map_err(|_unreadable| format!("the firmware version {} is invalid", entry.version))?;
    match radio_plan(installed, &bundled) {
        RadioPlan::Install => {}
        RadioPlan::Current => {
            // An earlier update may have lost the board before it could confirm the new firmware.
            // The board goes back to the old one unless someone does.
            if status.error == Code::AwaitingConfirmation {
                let mut transport = MarkerOtaTransport {
                    link,
                    info,
                    progress,
                };
                firmware::ota::confirm_application(&mut transport, status.app_slot)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            return Ok(MarkerUpdateStep::AlreadyCurrent(bundled));
        }
        RadioPlan::Newer => return Err(AccessoryProblem::DesktopOutdated),
    }
    if entry.requires_bootloader > MARKER_BOOTLOADER {
        // Only an update over USB brings the bootloader.
        return Err(AccessoryProblem::BoardOutdated);
    }

    let app_file = entry
        .files
        .get("app")
        .ok_or("the firmware list has no image for the board")?;
    let app = firmware::read_marker_ota(&entry.version, app_file)
        .map_err(|error| format!("the firmware can't be read: {error}"))?;

    let app_image = firmware::ota::VerifiedImage {
        bytes: &app,
        manifest: app_file,
    };
    let mut transport = MarkerOtaTransport {
        link,
        info,
        progress,
    };
    firmware::ota::send(
        &mut transport,
        &entry,
        firmware::ota::Images {
            application: Some(app_image),
            app_a: None,
            app_b: None,
            netcore: None,
            app_version: bundled,
            running_netcore: FirmwareVersion::default(),
            known_bootloader_floor: &MARKER_BOOTLOADER,
            bootloader: None,
            running_app: FirmwareVersion::default(),
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(MarkerUpdateStep::Installed(bundled))
}

struct MarkerOtaTransport<'a> {
    link: &'a mut Link,
    info: &'a AccessoryInfo,
    progress: &'a Progress,
}

impl OtaTransport for MarkerOtaTransport<'_> {
    fn exchange(
        &mut self,
        frame: &[u8],
    ) -> impl Future<Output = Result<[u8; ota::STATUS_LEN], String>> {
        self.link.marker_ota_exchange(frame)
    }

    async fn send_data(
        &mut self,
        image: ota::Image,
        bytes: &[u8],
        chunk_size: usize,
    ) -> Result<(), OtaError> {
        let total = u32::try_from(bytes.len())
            .map_err(|_conversion_error| OtaError::InvalidImage("image"))?;
        let mut window = self
            .link
            .marker_window()
            .await
            .map_err(OtaError::Transport)?;
        let mut sent = 0;
        let mut last_tenth = 0;
        let mut confirmed = 0;
        let mut frame = [0; ota::MAX_FRAME];
        while confirmed < bytes.len() {
            while sent < bytes.len()
                && sent - confirmed < odyssey_protocol::marker_control::OTA_WINDOW * chunk_size
            {
                let end = (sent + chunk_size).min(bytes.len());
                let request = Request::Data {
                    offset: u32::try_from(sent)
                        .map_err(|_conversion_error| OtaError::InvalidImage("image"))?,
                    data: &bytes[sent..end],
                };
                let len = request.encode(&mut frame).map_err(OtaError::Status)?;
                window
                    .send(&frame[..len])
                    .await
                    .map_err(OtaError::Transport)?;
                sent = end;
            }
            let receipt = window.receive().await.map_err(OtaError::Transport)?;
            let status = check_status(Status::decode(&receipt).map_err(OtaError::Status)?)?;
            confirmed = (confirmed + chunk_size).min(bytes.len());
            let received = check_receipt(status, image, confirmed, bytes.len())?;
            self.progress.send_replace((received, total));
            let tenth = confirmed * 10 / bytes.len();
            if tenth > last_tenth {
                last_tenth = tenth;
                tracing::info!(
                    percent = tenth * 10,
                    confirmed,
                    total = bytes.len(),
                    "Marker OTA transfer"
                );
            }
        }
        Ok(())
    }

    fn max_frame(&self) -> usize {
        self.link.marker_ota_frame()
    }

    async fn verify_reconnected(&mut self, expected: Expected<'_>) -> Result<bool, String> {
        let deadline = tokio::time::Instant::now() + APP_VERSION_TIMEOUT;
        loop {
            let _ = self.link.disconnect().await;
            tokio::time::sleep(RECONNECT_RETRY_DELAY).await;
            if self
                .link
                .connect(self.info, LinkPurpose::Update)
                .await
                .is_ok()
                && read_status(self.link).await.is_ok()
                && expected.app.is_none_or(|app| {
                    self.link.marker_firmware_version().known().map(Into::into) == Some(*app)
                })
            {
                return Ok(true);
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }
}

pub(super) async fn read_status(link: &mut Link) -> Result<Status, String> {
    let mut frame = [0; ota::MAX_FRAME];
    let len = Request::Query
        .encode(&mut frame)
        .map_err(|error| error.to_string())?;
    let bytes = link.marker_ota_exchange(&frame[..len]).await?;
    Status::decode(&bytes).map_err(|error| error.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum RadioPlan {
    Install,
    Current,
    Newer,
}

/// What a radio update does with `bundled` on a marker reporting `installed`. A marker
/// with no readable identity, or a local Dev build, takes the bundle.
fn radio_plan(installed: Option<FirmwareVersion>, bundled: &FirmwareVersion) -> RadioPlan {
    match installed {
        Some(installed) if installed.channel != FirmwareChannel::Dev => {
            match installed.cmp(bundled) {
                std::cmp::Ordering::Equal => RadioPlan::Current,
                std::cmp::Ordering::Greater => RadioPlan::Newer,
                std::cmp::Ordering::Less => RadioPlan::Install,
            }
        }
        _ => RadioPlan::Install,
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::MarkerOtaReply;
    use tokio::sync::{broadcast, mpsc};

    use super::super::HashMap;
    use super::super::tests::listed_dongle;
    use super::super::transport::RadioBackend;
    use super::*;
    use crate::device_tasks::DongleTaskMessage;

    /// Passes frames to a board that takes everything it gets.
    async fn dongle(mut incoming: mpsc::Receiver<DongleTaskMessage>, size: usize) {
        let events = broadcast::channel(4).0;
        let mut received = 0;
        let mut receipts = std::collections::VecDeque::new();
        while let Some(message) = incoming.recv().await {
            match message {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::MarkerOta { request, reply } => {
                    let status =
                        if let Ok(Request::Data { data, .. }) = Request::decode(&request.frame.0) {
                            received += data.len();
                            receipts.push_back(received);
                            None
                        } else {
                            let offset = receipts.pop_front().unwrap();
                            let whole = offset == size;
                            Some(Status {
                                error: Code::Ok,
                                app_slot: 0,
                                supported: ota::Image::Application.bit(),
                                staged: if whole {
                                    ota::Image::Application.bit()
                                } else {
                                    0
                                },
                                receiving: (!whole).then_some(ota::Image::Application),
                                offset: if whole { 0 } else { offset as u32 },
                            })
                        };
                    let answer = MarkerOtaReply {
                        status: status.map(Status::encode),
                        max_frame: 20,
                        firmware_version: "0.1.4".parse().unwrap(),
                    };
                    reply.send(Ok(answer)).unwrap();
                }
                _ => panic!("unexpected dongle request"),
            }
        }
    }

    #[tokio::test]
    async fn progress_follows_what_the_board_has_confirmed() {
        let (list, incoming) = listed_dongle();
        let firmware = [7; 100];
        let dongle = tokio::spawn(dongle(incoming, firmware.len()));
        let mut nearby = watch::channel(HashMap::new()).1;
        let radio = RadioBackend::Dongle(list, "test".into());
        let mut link = radio.link([1; 6], &mut nearby).await.unwrap();
        let info = AccessoryInfo::with_defaults(
            "board",
            odyssey_hub_common::accessory::AccessoryType::MarkerControlBoard,
        );
        let (progress, mut seen) = watch::channel((0, 0));
        let watched = tokio::spawn(async move {
            let mut all = Vec::new();
            while seen.changed().await.is_ok() {
                all.push(*seen.borrow_and_update());
            }
            all
        });
        let mut transport = MarkerOtaTransport {
            link: &mut link,
            info: &info,
            progress: &progress,
        };
        transport
            .send_data(ota::Image::Application, &firmware, 12)
            .await
            .unwrap();
        drop((progress, link));
        dongle.abort();
        let expected: Vec<_> = (1..=9).map(|n| ((n * 12).min(100), 100)).collect();
        assert_eq!(watched.await.unwrap(), expected);
    }

    #[test]
    fn radio_compares_full_identities() {
        let v = |text: &str| text.parse::<FirmwareVersion>().unwrap();
        let bundled = v("0.1.4-nightly.20261210.t103752.gf6829a8826cc");
        let older_nightly = v("0.1.4-nightly.20261209.t010000.g000000000001");
        let newer_nightly = v("0.1.4-nightly.20261211.t010000.g000000000002");
        assert_eq!(
            radio_plan(Some(older_nightly), &bundled),
            RadioPlan::Install
        );
        assert_eq!(radio_plan(Some(bundled), &bundled), RadioPlan::Current);
        assert_eq!(radio_plan(Some(newer_nightly), &bundled), RadioPlan::Newer);
        assert_eq!(radio_plan(Some(v("0.1.5")), &bundled), RadioPlan::Newer);
        assert_eq!(
            radio_plan(Some(v("9.9.9-dev")), &bundled),
            RadioPlan::Install
        );
        assert_eq!(radio_plan(None, &bundled), RadioPlan::Install);
    }
}
