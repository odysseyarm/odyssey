use better_ota::{Action, Receiver, Slots, Staged};
use firmware_image::Component;
use odyssey_firmware_manifest::{FileEntry, FirmwareEntry};
use odyssey_protocol::ota::{self, Code, Image, Request};
use sha2::Digest as _;

use super::{
    Expected, FirmwareVersion, Images, OtaError, OtaTransport, VerifiedImage, confirm_application,
    exchange, send, transfer,
};

const APP: &[u8] = b"test-appOTA5";

#[test]
fn marker_receipts_cannot_skip_chunks_or_stage_early() {
    let app = Image::Application;
    let mut receipt = ota::Status {
        error: Code::Ok,
        app_slot: 0,
        supported: app.bit(),
        staged: 0,
        receiving: Some(app),
        offset: 440,
    };
    assert!(super::check_receipt(receipt, app, 220, 444).is_err());
    super::check_receipt(receipt, app, 440, 444).unwrap();
    receipt.receiving = None;
    receipt.offset = 0;
    receipt.staged = app.bit();
    assert!(super::check_receipt(receipt, app, 440, 444).is_err());
    super::check_receipt(receipt, app, 444, 444).unwrap();
}

struct Flash {
    app: Vec<u8>,
    netcore: Vec<u8>,
    bootloader: Vec<u8>,
    committed: Vec<Staged>,
    headers: Vec<(Image, [u8; firmware_image::DFU_HEADER_LEN])>,
    headers_at_commit: usize,
}

impl Flash {
    fn new() -> Self {
        Self {
            app: vec![0xff; 256],
            netcore: vec![0xff; 256],
            bootloader: vec![0xff; 256],
            committed: Vec::new(),
            headers: Vec::new(),
            headers_at_commit: 0,
        }
    }
}

impl Slots for Flash {
    fn capacity(&self, _image: Image) -> u32 {
        256
    }

    fn write(
        &mut self,
        image: Image,
        offset: u32,
        data: &[u8],
    ) -> impl Future<Output = Result<(), Code>> {
        let memory = match image {
            Image::Application => &mut self.app,
            Image::NetCore => &mut self.netcore,
            Image::Bootloader => &mut self.bootloader,
        };
        std::future::ready(range(memory.len(), offset, data.len()).map(|range| {
            memory[range].copy_from_slice(data);
        }))
    }

    fn read(
        &mut self,
        image: Image,
        offset: u32,
        data: &mut [u8],
    ) -> impl Future<Output = Result<(), Code>> {
        let memory = match image {
            Image::Application => &self.app,
            Image::NetCore => &self.netcore,
            Image::Bootloader => &self.bootloader,
        };
        std::future::ready(range(memory.len(), offset, data.len()).map(|range| {
            data.copy_from_slice(&memory[range]);
        }))
    }

    fn component(&self, image: Image) -> Component {
        match image {
            Image::Application => Component::Lite1App,
            Image::NetCore => Component::Lite1NetCore,
            Image::Bootloader => Component::Lite1Bootloader,
        }
    }

    fn write_header(
        &mut self,
        image: Image,
        header: &[u8; firmware_image::DFU_HEADER_LEN],
    ) -> impl Future<Output = Result<(), Code>> {
        self.headers.push((image, *header));
        std::future::ready(Ok(()))
    }

    fn valid(&mut self, _image: Image, _size: u32) -> impl Future<Output = Result<(), Code>> {
        std::future::ready(Ok(()))
    }

    fn commit(&mut self, staged: Staged) -> impl Future<Output = Result<(), Code>> {
        self.headers_at_commit = self.headers.len();
        self.committed.push(staged);
        std::future::ready(Ok(()))
    }
}

fn range(memory_len: usize, offset: u32, len: usize) -> Result<std::ops::Range<usize>, Code> {
    let start = usize::try_from(offset).map_err(|_conversion_error| Code::Size)?;
    let end = start.checked_add(len).ok_or(Code::Size)?;
    if end > memory_len {
        return Err(Code::Size);
    }
    Ok(start..end)
}

struct Device {
    receiver: Receiver,
    flash: Flash,
    slot: u8,
    /// Image bits the device reports as receivable.
    supported: u8,
    current_netcore: FirmwareVersion,
    /// Identity the unit reports after an application commit.
    app_version: FirmwareVersion,
    running_app: FirmwareVersion,
    target_netcore: FirmwareVersion,
    bootloader: FirmwareVersion,
    /// Bootloader the unit reports after a bootloader commit.
    target_bootloader: FirmwareVersion,
    corrupt_next_data: bool,
    reset: bool,
    protocol_version: u8,
    refuse_commit: Option<Code>,
    /// `Begin` requests for the net core or the bootloader still to answer with `Starting`.
    busy_begins: usize,
    /// After a commit the unit answers every frame `SensorFailed`.
    sensor_failed: bool,
    trial: bool,
}

impl Device {
    fn new(corrupt_next_data: bool) -> Self {
        Self {
            receiver: Receiver::new(),
            flash: Flash::new(),
            slot: 2,
            supported: Image::Application.bit() | Image::NetCore.bit() | Image::Bootloader.bit(),
            current_netcore: netcore_of("0.0.3"),
            app_version: version(),
            running_app: old_version(),
            target_netcore: netcore_of("0.1.0"),
            bootloader: netcore_of("0.0.5"),
            target_bootloader: netcore_of("0.0.6"),
            corrupt_next_data,
            reset: false,
            protocol_version: odyssey_protocol::OTA_PROTOCOL_REVISION,
            refuse_commit: None,
            busy_begins: 0,
            sensor_failed: false,
            trial: false,
        }
    }
}

#[tokio::test]
async fn wrong_bank_does_not_receive_approval() {
    let mut device = Device::new(false);
    device.trial = true;
    let previous = device.slot;
    assert!(matches!(
        confirm_application(&mut device, previous).await,
        Err(OtaError::VersionMismatch)
    ));
    assert!(device.trial);
}

/// A marker board has one slot, so the new firmware runs where the old one did.
#[tokio::test]
async fn a_board_with_one_slot_is_confirmed_by_a_later_session() {
    let mut device = Device::new(false);
    device.slot = 0;
    device.trial = true;
    confirm_application(&mut device, 0)
        .await
        .expect("confirmed");
    assert!(!device.trial);
}

/// A release with `app` for slot B, going to a unit that runs a bootloader new enough for it.
fn images<'a>((bytes, manifest): (&'a [u8], &'a FileEntry)) -> Images<'a> {
    static BOOTLOADER: semver::Version = semver::Version::new(1, 0, 0);
    Images {
        application: None,
        app_a: None,
        app_b: Some(VerifiedImage { bytes, manifest }),
        netcore: None,
        app_version: version(),
        running_netcore: netcore_of("0.0.3"),
        known_bootloader_floor: &BOOTLOADER,
        bootloader: None,
        running_app: FirmwareVersion::default(),
    }
}

impl OtaTransport for Device {
    async fn exchange(&mut self, frame: &[u8]) -> Result<[u8; ota::STATUS_LEN], String> {
        if self.reset && self.sensor_failed {
            let mut status = self.receiver.status(self.slot, self.supported);
            status.error = Code::SensorFailed;
            return Ok(status.encode());
        }
        if self.trial {
            let mut status = self.receiver.status(self.slot, self.supported);
            status.error = if Request::decode(frame) == Ok(Request::Confirm) {
                self.trial = false;
                Code::Starting
            } else {
                Code::AwaitingConfirmation
            };
            return Ok(status.encode());
        }
        let mut frame = frame.to_vec();
        if self.corrupt_next_data && frame.first() == Some(&2) && frame.len() > 5 {
            frame[5] ^= 1;
            self.corrupt_next_data = false;
        }
        if self.busy_begins > 0
            && matches!(
                Request::decode(&frame),
                Ok(Request::Begin { image, .. }) if image != Image::Application
            )
        {
            self.busy_begins -= 1;
            let mut status = self.receiver.status(self.slot, self.supported);
            status.error = Code::Starting;
            return Ok(status.encode());
        }
        if let (Some(code), Ok(Request::Commit)) = (self.refuse_commit, Request::decode(&frame)) {
            let mut status = self.receiver.status(self.slot, self.supported);
            status.error = code;
            return Ok(status.encode());
        }
        match self.receiver.handle(&mut self.flash, &frame).await {
            Ok(Action::Reset) => {
                self.reset = true;
                let committed = self.flash.committed.last().copied().unwrap_or_default();
                if committed.app.is_some() {
                    self.running_app = self.app_version;
                    self.trial = true;
                    if self.slot != 0 {
                        self.slot = 3 - self.slot;
                    }
                }
                if committed.bootloader.is_some() {
                    self.bootloader = self.target_bootloader;
                }
            }
            Ok(Action::Continue) | Err(_) => {}
        }
        let status = self.receiver.status(self.slot, self.supported);
        let mut bytes = status.encode();
        bytes[0] = self.protocol_version;
        Ok(bytes)
    }

    fn confirmation_poll(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }

    fn verify_reconnected(
        &mut self,
        expected: Expected<'_>,
    ) -> impl Future<Output = Result<bool, String>> {
        std::future::ready(Ok(self.reset
            && expected.app.is_none_or(|app| *app == self.running_app)
            && expected
                .netcore
                .is_none_or(|netcore| *netcore == self.target_netcore)
            && expected
                .bootloader
                .is_none_or(|bootloader| *bootloader == self.bootloader)))
    }
}

fn version() -> FirmwareVersion {
    "1.2.3-nightly.20261210.t103752.gf6829a8826cc"
        .parse()
        .expect("valid identity")
}

fn old_version() -> FirmwareVersion {
    "1.2.2".parse().expect("valid identity")
}

fn netcore_of(text: &str) -> FirmwareVersion {
    text.parse().expect("valid net core identity")
}

fn file(bytes: &[u8], version: Option<&str>) -> FileEntry {
    FileEntry {
        sha256: hex::encode(sha2::Sha256::digest(bytes)),
        size: bytes.len() as u64,
        version: version.map(|version| version.parse().expect("valid semver")),
    }
}

fn entry() -> FirmwareEntry {
    FirmwareEntry {
        version: "1.2.3".into(),
        requires_bootloader: semver::Version::new(0, 0, 0),
        requires_netcore: semver::Version::new(0, 0, 1),
        min_desktop: "0.0.0".into(),
        files: std::collections::HashMap::default(),
        released: None,
    }
}

#[tokio::test]
async fn status_with_another_protocol_version_is_refused_before_any_image_write() {
    let app = b"unsigned application";
    let app_file = file(app, None);
    let current = odyssey_protocol::OTA_PROTOCOL_REVISION;
    for version in [0, current - 1, current + 1] {
        let mut device = Device::new(false);
        device.protocol_version = version;
        let result = update(&mut device, (app, &app_file), None).await;
        assert!(
            matches!(result, Err(OtaError::Status(Code::InvalidFrame))),
            "version {version}: {result:?}"
        );
        assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
        assert_eq!(device.flash.committed.len(), 0);
        assert_eq!(device.flash.headers.len(), 0);
    }
}
#[tokio::test]
async fn stages_target_bank_and_netcore_before_one_commit() {
    let app_a = b"wrong bank application image";
    let app_b = APP;
    let netcore = b"new network core image";
    let app_a_file = file(app_a, None);
    let app_b_file = file(app_b, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    let mut device = Device::new(false);

    send(
        &mut device,
        &entry(),
        Images {
            app_a: Some(VerifiedImage {
                bytes: app_a,
                manifest: &app_a_file,
            }),
            netcore: Some(VerifiedImage {
                bytes: netcore,
                manifest: &netcore_file,
            }),
            known_bootloader_floor: &semver::Version::new(0, 0, 0),
            ..images((app_b, &app_b_file))
        },
    )
    .await
    .expect("complete radio update");

    assert_eq!(device.flash.committed.len(), 1);
    assert!(device.reset);
    assert!(!device.trial);
    assert_eq!(&device.flash.app[..app_b.len()], app_b);
    assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
}

#[tokio::test]
async fn checksum_failure_never_commits_and_can_recover_over_usb() {
    let app = APP;
    let app_file = file(app, None);
    let mut device = Device::new(true);

    let result = send(
        &mut device,
        &entry(),
        Images {
            known_bootloader_floor: &semver::Version::new(0, 0, 0),
            ..images((app, &app_file))
        },
    )
    .await;

    let error = result.expect_err("corrupted checksum must stop before commit");
    assert!(
        matches!(&error, OtaError::Device(Code::Checksum)),
        "unexpected OTA failure: {error:?}"
    );
    assert!(error.to_string().contains("USB"));
    assert_eq!(device.flash.committed.len(), 0);
    assert!(!device.reset);
    let status = device.receiver.status(device.slot, device.supported);
    assert_eq!(status.receiving, None);
    assert_eq!(status.staged, 0);
}

#[tokio::test]
async fn interrupted_receiving_session_is_aborted_before_retry() {
    let stale = b"interrupted application image";
    let app = APP;
    let app_file = file(app, None);
    let mut device = Device::new(false);
    device.target_netcore = device.current_netcore;
    let begin = Request::Begin {
        image: Image::Application,
        size: u32::try_from(stale.len()).expect("size"),
        crc32: ota::crc32(stale),
    };
    exchange(&mut device, begin).await.expect("stale begin");
    assert_eq!(
        device.receiver.status(2, 0).receiving,
        Some(Image::Application)
    );

    update(&mut device, (app, &app_file), None)
        .await
        .expect("retry after interrupted transfer");

    assert_eq!(device.flash.committed.len(), 1);
    assert_eq!(&device.flash.app[..app.len()], app);
}

#[tokio::test]
async fn staged_session_is_aborted_before_retry() {
    let stale = b"oldstageOTA5";
    let app = APP;
    let app_file = file(app, None);
    let mut device = Device::new(false);
    device.target_netcore = device.current_netcore;
    transfer(&mut device, Image::Application, stale)
        .await
        .expect("stage stale image");
    assert_ne!(device.receiver.status(2, 0).staged, 0);

    update(&mut device, (app, &app_file), None)
        .await
        .expect("retry after staged session");

    assert_eq!(device.flash.committed.len(), 1);
    assert_eq!(&device.flash.app[..app.len()], app);
}

async fn update(
    device: &mut Device,
    app: (&[u8], &FileEntry),
    netcore: Option<(&[u8], &FileEntry)>,
) -> Result<(), OtaError> {
    update_with(device, &entry(), app, netcore).await
}

async fn update_with(
    device: &mut Device,
    target: &FirmwareEntry,
    app: (&[u8], &FileEntry),
    netcore: Option<(&[u8], &FileEntry)>,
) -> Result<(), OtaError> {
    let running_netcore = device.current_netcore;
    send(
        device,
        target,
        Images {
            netcore: netcore.map(|(bytes, manifest)| VerifiedImage { bytes, manifest }),
            running_netcore,
            ..images(app)
        },
    )
    .await
}

#[tokio::test]
async fn device_builds_headers_from_component_size_and_sha256_before_commit() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    let mut device = Device::new(false);

    update(
        &mut device,
        (app, &app_file),
        Some((netcore, &netcore_file)),
    )
    .await
    .expect("update");

    let header = |component, bytes: &[u8]| {
        firmware_image::dfu_header(
            component,
            u32::try_from(bytes.len()).expect("size"),
            &sha2::Sha256::digest(bytes).into(),
        )
    };
    assert_eq!(
        device.flash.headers,
        [
            (Image::Application, header(Component::Lite1App, app)),
            (Image::NetCore, header(Component::Lite1NetCore, netcore)),
        ]
    );
    assert_eq!(device.flash.headers_at_commit, 2);
    assert_eq!(device.flash.committed.len(), 1);
}

#[tokio::test]
async fn legacy_ats_lite_updates_over_ota_on_the_header_format_stage2() {
    let app = APP;
    let app_file = file(app, None);
    let mut device = Device::new(false);
    device.target_netcore = device.current_netcore;
    let mut target = entry();
    target.requires_bootloader = semver::Version::new(0, 0, 6);
    send(
        &mut device,
        &target,
        Images {
            known_bootloader_floor: &semver::Version::new(0, 0, 6),
            ..images((app, &app_file))
        },
    )
    .await
    .expect("legacy ATS Lite has no factory-update boundary");
    assert_eq!(device.flash.committed.len(), 1);
    assert_eq!(&device.flash.app[..app.len()], app);
}

#[tokio::test]
async fn netcore_update_is_confirmed_only_by_the_exact_manifest_identity() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    for (reported, confirmed) in [
        ("0.1.0", true),
        ("0.0.3", false),
        ("0.1.1", false),
        ("0.1.0-dev", false),
    ] {
        let mut device = Device::new(false);
        assert_eq!(device.current_netcore, netcore_of("0.0.3"));
        device.target_netcore = netcore_of(reported);

        let result = update(
            &mut device,
            (app, &app_file),
            Some((netcore, &netcore_file)),
        )
        .await;

        assert_eq!(
            result.is_ok(),
            confirmed,
            "reconnect reporting {reported}: {result:?}"
        );
        assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
        if !confirmed {
            assert!(matches!(result, Err(OtaError::VersionMismatch)));
            assert!(device.trial);
        }
    }
}

#[tokio::test]
async fn netcore_at_or_above_the_manifest_is_not_sent_again() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    for running in ["0.1.0", "0.2.0"] {
        let mut device = Device::new(false);
        device.current_netcore = netcore_of(running);
        device.target_netcore = netcore_of(running);

        update(
            &mut device,
            (app, &app_file),
            Some((netcore, &netcore_file)),
        )
        .await
        .expect("application-only update");

        assert!(
            device.flash.netcore.iter().all(|byte| *byte == 0xff),
            "{running}"
        );
        assert_eq!(&device.flash.app[..app.len()], app);
    }
}

#[tokio::test]
async fn netcore_floor_is_judged_on_the_reported_identity() {
    let app = APP;
    let app_file = file(app, None);
    let mut target = entry();
    target.requires_netcore = semver::Version::new(0, 1, 0);
    for (running, allowed) in [("0.0.3", false), ("0.1.0-dev", false), ("0.1.0", true)] {
        let mut device = Device::new(false);
        device.current_netcore = netcore_of(running);
        device.target_netcore = netcore_of(running);
        let result = update_with(&mut device, &target, (app, &app_file), None).await;
        assert_eq!(result.is_ok(), allowed, "{running}: {result:?}");
    }
    // 0.0.0 is no floor, even for a net core that reports nothing.
    let mut device = Device::new(false);
    device.current_netcore = FirmwareVersion::default();
    device.target_netcore = FirmwareVersion::default();
    let mut open = entry();
    open.requires_netcore = semver::Version::new(0, 0, 0);
    update_with(&mut device, &open, (app, &app_file), None)
        .await
        .expect("no floor");
}

#[tokio::test]
async fn commit_refusal_reports_reason_without_waiting_for_reboot() {
    let app = APP;
    let app_file = file(app, None);
    for refusal in [Code::Checksum, Code::Flash] {
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;
        device.refuse_commit = Some(refusal);

        let result = update(&mut device, (app, &app_file), None).await;

        assert!(
            matches!(&result, Err(OtaError::Device(code)) if *code == refusal),
            "unexpected OTA result for {refusal:?}: {result:?}"
        );
        assert_eq!(device.flash.committed.len(), 0);
        assert!(!device.reset);
    }
}

fn bootloader_release() -> FirmwareEntry {
    let mut target = entry();
    target.requires_bootloader = semver::Version::new(0, 0, 6);
    target
}

/// Sends `app` to a unit that runs bootloader 0.0.5 against a release needing 0.0.6.
async fn update_needing_bootloader(
    device: &mut Device,
    app: (&[u8], &FileEntry),
    bootloader: Option<(&[u8], &FileEntry)>,
) -> Result<(), OtaError> {
    let running_netcore = device.current_netcore;
    send(
        device,
        &bootloader_release(),
        Images {
            running_netcore,
            known_bootloader_floor: &semver::Version::new(0, 0, 5),
            bootloader: bootloader.map(|(bytes, manifest)| VerifiedImage { bytes, manifest }),
            running_app: old_version(),
            ..images(app)
        },
    )
    .await
}

#[tokio::test]
async fn newer_bootloader_is_staged_and_confirmed_before_the_application_round() {
    let app = APP;
    let bootloader = b"stage2 bootloader image";
    let app_file = file(app, None);
    let bootloader_file = file(bootloader, Some("0.0.6"));
    let mut device = Device::new(false);
    device.target_netcore = device.current_netcore;

    update_needing_bootloader(
        &mut device,
        (app, &app_file),
        Some((bootloader, &bootloader_file)),
    )
    .await
    .expect("two-round update");

    let size = |bytes: &[u8]| Some(u32::try_from(bytes.len()).expect("size"));
    assert_eq!(
        device.flash.committed,
        [
            Staged {
                bootloader: size(bootloader),
                ..Staged::default()
            },
            Staged {
                app: size(app),
                ..Staged::default()
            },
        ]
    );
    assert_eq!(&device.flash.bootloader[..bootloader.len()], bootloader);
    assert_eq!(&device.flash.app[..app.len()], app);
    assert_eq!(device.bootloader, netcore_of("0.0.6"));
    assert_eq!(device.running_app, version());
}

#[tokio::test]
async fn application_is_not_staged_when_the_unit_does_not_report_the_new_bootloader() {
    let app = APP;
    let bootloader = b"stage2 bootloader image";
    let app_file = file(app, None);
    let bootloader_file = file(bootloader, Some("0.0.6"));
    let mut device = Device::new(false);
    device.target_netcore = device.current_netcore;
    // The unit reverts the trial swap: it reconnects on the old bootloader.
    device.target_bootloader = netcore_of("0.0.5");

    let result = update_needing_bootloader(
        &mut device,
        (app, &app_file),
        Some((bootloader, &bootloader_file)),
    )
    .await;

    assert!(
        matches!(result, Err(OtaError::VersionMismatch)),
        "{result:?}"
    );
    assert_eq!(device.flash.committed.len(), 1);
    assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
}

#[tokio::test]
async fn release_needing_a_bootloader_the_unit_cannot_take_is_refused_untouched() {
    type Bootloader<'a> = Option<(&'a [u8], &'a FileEntry)>;
    let app = APP;
    let bootloader = b"stage2 bootloader image";
    let old_bootloader = b"older stage2 bootloader";
    let app_file = file(app, None);
    let bootloader_file = file(bootloader, Some("0.0.6"));
    let old_bootloader_file = file(old_bootloader, Some("0.0.5"));

    let mut cannot_take = Device::new(false);
    cannot_take.supported = Image::Application.bit() | Image::NetCore.bit();
    let cases: [(Device, Bootloader<'_>); 3] = [
        (cannot_take, Some((bootloader, &bootloader_file))),
        (Device::new(false), None),
        (
            Device::new(false),
            Some((old_bootloader, &old_bootloader_file)),
        ),
    ];
    for (index, (mut device, bootloader)) in cases.into_iter().enumerate() {
        let result = update_needing_bootloader(&mut device, (app, &app_file), bootloader).await;

        assert!(
            matches!(result, Err(OtaError::BootloaderFloor { .. })),
            "case {index}: {result:?}"
        );
        assert_eq!(device.flash.committed.len(), 0, "case {index}");
        assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
        assert!(device.flash.bootloader.iter().all(|byte| *byte == 0xff));
    }
}

/// The round that follows a USB recovery whose stage2 refused the net core: the target
/// application already runs and only the net core is missing.
async fn update_netcore_only(
    device: &mut Device,
    app: (&[u8], &FileEntry),
    netcore: (&[u8], &FileEntry),
) -> Result<(), OtaError> {
    let running_netcore = device.current_netcore;
    send(
        device,
        &entry(),
        Images {
            netcore: Some(VerifiedImage {
                bytes: netcore.0,
                manifest: netcore.1,
            }),
            running_netcore,
            running_app: version(),
            ..images(app)
        },
    )
    .await
}

#[tokio::test]
async fn net_core_round_after_recovery_stages_only_the_net_core_and_waits_for_stage1() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    let mut device = Device::new(false);
    device.running_app = version();
    // Stage1 has not confirmed the running stage2 for the first three `Begin` requests.
    device.busy_begins = 3;

    update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file))
        .await
        .expect("net-core round");

    assert_eq!(
        device.flash.committed,
        [Staged {
            netcore: Some(u32::try_from(netcore.len()).expect("size")),
            ..Staged::default()
        }]
    );
    assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
    assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
}

#[tokio::test]
async fn net_core_round_gives_up_when_stage1_never_confirms() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    let mut device = Device::new(false);
    device.running_app = version();
    device.busy_begins = usize::MAX;

    let result = update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file)).await;

    assert!(
        matches!(result, Err(OtaError::Device(Code::Starting))),
        "{result:?}"
    );
    assert_eq!(device.flash.committed.len(), 0);
}

#[tokio::test]
async fn sensor_failure_wins_even_when_hello_reports_the_target_versions() {
    let app = APP;
    let netcore = b"network core image";
    let app_file = file(app, None);
    let netcore_file = file(netcore, Some("0.1.0"));
    for reported in ["0.0.3", "0.1.0"] {
        let mut device = Device::new(false);
        device.running_app = version();
        device.target_netcore = netcore_of(reported);
        device.sensor_failed = true;

        let result =
            update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file)).await;

        assert!(
            matches!(result, Err(OtaError::SensorFailed)),
            "reconnect reporting {reported}: {result:?}"
        );
    }
}
