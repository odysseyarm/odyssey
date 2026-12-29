use std::collections::HashMap;

use super::*;

/// The net core `0.0.n`, the identity a net core that only knows a legacy counter reports.
fn nc(n: u64) -> semver::Version {
    semver::Version::new(0, 0, n)
}

fn plan(running: u64, published: Option<u64>, requires: u64) -> Result<bool, NetCoreTooOld> {
    plan_netcore(&nc(running), published.map(nc).as_ref(), &nc(requires))
}

fn steps(
    running: u64,
    published: Option<u64>,
    requires: u64,
) -> Result<Vec<UpdateStep>, NetCoreTooOld> {
    plan_update_steps(&nc(running), published.map(nc).as_ref(), &nc(requires))
}

#[test]
fn header_format_starts_at_the_device_family_floor() {
    use DfuComponent::{DongleApp, LegacyAtsliteApp, Lite1App, MarkerApp};
    let v = |version| semver::Version::parse(version).expect("valid version");
    assert!(!uses_header(Lite1App, &v("0.0.5")));
    assert!(uses_header(Lite1App, &v("0.0.6")));
    assert!(!uses_header(LegacyAtsliteApp, &v("0.0.5")));
    assert!(uses_header(LegacyAtsliteApp, &v("0.0.6")));
    assert!(!uses_header(MarkerApp, &v("0.9.0")));
    assert!(uses_header(MarkerApp, &v("1.0.0")));
    assert!(uses_header(DongleApp, &v("1.0.0")));
}

#[test]
fn transfer_header_treats_missing_version_as_raw_and_stage2_follows_running_bootloader() {
    use DfuComponent::LegacyAtsliteBootloader;
    let v = |version| semver::Version::parse(version).expect("valid version");
    let raw_app = DfuMetadata {
        component: DfuComponent::LegacyAtsliteApp,
        requires_bootloader: v("0.0.0"),
    };
    assert!(!transfer_uses_header(&raw_app, None).unwrap());
    let stage2 = DfuMetadata {
        component: LegacyAtsliteBootloader,
        requires_bootloader: v("0.0.6"),
    };
    assert!(!transfer_uses_header(&stage2, Some(&v("0.0.5"))).unwrap());
    assert!(transfer_uses_header(&stage2, Some(&v("0.0.6"))).unwrap());
    let headed_app = DfuMetadata {
        component: DfuComponent::LegacyAtsliteApp,
        requires_bootloader: v("0.0.6"),
    };
    assert!(matches!(
        transfer_uses_header(&headed_app, Some(&v("0.0.5"))),
        Err(DfuError::IncompatibleDfuComponent)
    ));
}
#[test]
fn test_version_newer() {
    assert!(version_newer([0, 1, 0], [0, 1, 1]));
    assert!(version_newer([0, 1, 0], [0, 2, 0]));
    assert!(version_newer([0, 1, 0], [1, 0, 0]));
    assert!(!version_newer([0, 1, 1], [0, 1, 0]));
    assert!(!version_newer([0, 1, 0], [0, 1, 0]));
}

#[test]
fn nightly_comparison_uses_semver_precedence() {
    let nightly = FirmwareEntry {
        version: "1.2.4-nightly.20261111.t201500.gabcdef".into(),
        requires_bootloader: semver::Version::new(0, 0, 0),
        requires_netcore: semver::Version::new(0, 0, 0),
        min_desktop: "0.0.0".into(),
        files: HashMap::new(),
        released: None,
    };
    assert!(is_worth_installing(&nightly, [1, 2, 3], None));
    assert!(!is_worth_installing(&nightly, [1, 2, 4], None));
}
#[test]
fn legacy_bootloader_marker_maps_only_reserved_counters() {
    for counter in 1..=5 {
        assert_eq!(
            legacy_bootloader_semver(0xF000 | counter),
            Some(semver::Version::new(0, 0, u64::from(counter)))
        );
    }
    assert_eq!(legacy_bootloader_semver(0xF000), None);
    assert_eq!(legacy_bootloader_semver(0xF006), None);
}

#[test]
fn bootloader_plan_uses_semver_precedence_without_downgrade() {
    let v = |v| semver::Version::parse(v).unwrap();
    let published = v("1.2.0");
    assert_eq!(
        plan_bootloader(None, Some(&published), &v("0.0.0")),
        Ok(true)
    );
    assert_eq!(
        plan_bootloader(Some(&v("1.1.9")), Some(&published), &v("0.0.0")),
        Ok(true)
    );
    assert_eq!(
        plan_bootloader(Some(&v("1.2.0")), Some(&published), &v("0.0.0")),
        Ok(false)
    );
    assert_eq!(
        plan_bootloader(Some(&v("2.0.0")), Some(&published), &v("0.0.0")),
        Ok(false)
    );
    assert_eq!(plan_bootloader(None, None, &v("0.0.0")), Ok(false));
    assert_eq!(
        plan_bootloader(Some(&v("1.2.0-alpha.1")), None, &v("1.2.0")),
        Err(BootloaderTooOld {
            required: v("1.2.0")
        })
    );
    assert_eq!(
        plan_bootloader(
            Some(&v("1.2.0+build.1")),
            Some(&v("1.2.0+build.2")),
            &v("1.2.0+floor")
        ),
        Ok(false)
    );
}

#[test]
fn bootloader_readback_requires_exact_semver() {
    let expected = semver::Version::parse("1.2.0").unwrap();
    assert!(bootloader_took_update(Some(&expected), &expected));
    assert!(!bootloader_took_update(None, &expected));
    assert!(!bootloader_took_update(
        Some(&semver::Version::parse("1.2.1").unwrap()),
        &expected,
    ));
}

#[test]
fn netcore_plan_follows_published_release() {
    // Unknown always updates once something is published.
    assert_eq!(plan(0, Some(1), 0), Ok(true));
    assert_eq!(plan(1, Some(2), 0), Ok(true));
    // Current, newer, or nothing published: leave it alone.
    assert_eq!(plan(2, Some(2), 0), Ok(false));
    assert_eq!(plan(3, Some(2), 0), Ok(false));
    assert_eq!(plan(0, None, 0), Ok(false));
    assert_eq!(plan(5, None, 0), Ok(false));
}

#[test]
fn netcore_requirement_is_judged_against_the_running_release() {
    // Running at the floor (boundary) or above it.
    assert_eq!(plan(2, None, 2), Ok(false));
    assert_eq!(plan(2, Some(3), 2), Ok(true));
    assert_eq!(plan(4, Some(3), 2), Ok(false));
    // Running below it.
    assert_eq!(plan(1, None, 2), Err(NetCoreTooOld { required: nc(2) }));
    assert_eq!(plan(0, None, 1), Err(NetCoreTooOld { required: nc(1) }));
    // The published release never satisfies the entry's own floor.
    assert_eq!(plan(0, Some(2), 2), Err(NetCoreTooOld { required: nc(2) }));
    assert_eq!(plan(1, Some(3), 2), Err(NetCoreTooOld { required: nc(2) }));
    assert_eq!(plan(1, Some(1), 2), Err(NetCoreTooOld { required: nc(2) }));
    // Unknown (0) never satisfies a floor above 0, and always satisfies 0.
    assert_eq!(plan(0, Some(5), 1), Err(NetCoreTooOld { required: nc(1) }));
    assert_eq!(plan(0, Some(5), 0), Ok(true));
}

#[test]
fn only_the_published_netcore_counts_as_written() {
    assert!(netcore_took_update(&nc(2), &nc(2)));
    assert!(!netcore_took_update(&nc(1), &nc(2)));
    assert!(!netcore_took_update(&nc(3), &nc(2)));
    assert!(!netcore_took_update(&nc(0), &nc(2)));
}

#[test]
fn net_core_is_written_before_the_application_and_read_back_after_it() {
    use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
    let flash = Ok(vec![FlashNetCore, WriteApplication, VerifyNetCore]);
    // Superseded, and unknown (0), both replace the net core.
    assert_eq!(steps(1, Some(2), 0), flash);
    assert_eq!(steps(0, Some(2), 0), flash);
}

#[test]
fn current_or_unpublished_net_core_leaves_only_the_application() {
    use UpdateStep::WriteApplication;
    assert_eq!(steps(2, Some(2), 0), Ok(vec![WriteApplication]));
    assert_eq!(steps(3, Some(2), 0), Ok(vec![WriteApplication]));
    assert_eq!(steps(0, None, 0), Ok(vec![WriteApplication]));
}

#[test]
fn net_core_floor_refuses_before_any_step_runs() {
    use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
    // Already at the floor, with and without a newer net core to write.
    assert_eq!(steps(3, None, 3), Ok(vec![WriteApplication]));
    assert_eq!(
        steps(2, Some(3), 2),
        Ok(vec![FlashNetCore, WriteApplication, VerifyNetCore])
    );
    // Flashing the published release does not reach the floor.
    assert_eq!(steps(1, Some(3), 3), Err(NetCoreTooOld { required: nc(3) }));
    assert_eq!(steps(1, Some(2), 3), Err(NetCoreTooOld { required: nc(3) }));
    // An unknown net core never meets a floor on its own.
    assert_eq!(steps(0, None, 1), Err(NetCoreTooOld { required: nc(1) }));
    assert_eq!(steps(0, Some(1), 1), Err(NetCoreTooOld { required: nc(1) }));
}

#[test]
fn bootloader_requirement_is_a_semver_floor() {
    let v = |v| semver::Version::parse(v).unwrap();
    assert_eq!(
        plan_bootloader(None, Some(&v("1.2.0")), &v("1.2.0")),
        Ok(true)
    );
    assert_eq!(
        plan_bootloader(Some(&v("1.2.0")), None, &v("1.2.0")),
        Ok(false)
    );
    assert_eq!(
        plan_bootloader(Some(&v("1.1.9")), Some(&v("1.1.9")), &v("1.2.0")),
        Err(BootloaderTooOld {
            required: v("1.2.0")
        })
    );
    assert_eq!(plan_bootloader(None, None, &v("0.0.0")), Ok(false));
}

fn manifest_with(entries: &[(&str, &str)]) -> FirmwareManifest {
    let firmwares: Vec<_> = entries
        .iter()
        .map(|(version, min_desktop)| {
            serde_json::json!({
                "version": version,
                "requires_bootloader": "0.0.0",
                "requires_netcore": "0.0.0",
                "min_desktop": min_desktop,
                "files": {},
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": firmwares } },
    }))
    .unwrap()
}

fn selected(offer: FirmwareOffer<'_>) -> (Option<&str>, Option<&str>) {
    (
        offer.offered.map(|e| e.version.as_str()),
        offer.held_back.map(|e| e.version.as_str()),
    )
}

#[test]
fn firmware_needing_a_newer_desktop_is_held_back() {
    let manifest = manifest_with(&[("0.3.0", "0.8.0"), ("0.2.0", "0.6.0"), ("0.1.0", "0.6.0")]);
    // Below the newest entry's floor: offer the next one, mention the newest.
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(0, 7, 1),
            &nc(0)
        )),
        (Some("0.2.0"), Some("0.3.0"))
    );
    // Exactly at the floor counts as meeting it.
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(0, 8, 0),
            &nc(0)
        )),
        (Some("0.3.0"), None)
    );
    // Older than every floor: nothing installable, but say what exists.
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(0, 5, 0),
            &nc(0)
        )),
        (None, Some("0.3.0"))
    );
    // Unknown device.
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "nope",
            &semver::Version::new(9, 9, 9),
            &nc(0)
        )),
        (None, None)
    );
}

#[test]
fn unit_below_oldest_updatable_bootloader_is_offered_nothing() {
    let mut manifest = manifest_with(&[("2.0.0", "0.1.0"), ("1.9.0", "0.1.0")]);
    let device = manifest.devices.get_mut("atslite1").unwrap();
    device.oldest_updatable_bootloader = semver::Version::new(0, 0, 6);
    device.firmwares[0].requires_bootloader = semver::Version::new(0, 0, 6);
    let actual = semver::Version::new(0, 0, 5);
    let offer = select_firmware_with_bootloader(
        &manifest,
        "atslite1",
        &semver::Version::new(9, 0, 0),
        &nc(0),
        Some(&actual),
    );
    assert_eq!(offer.offered.map(|entry| entry.version.as_str()), None);
    assert_eq!(
        offer.format_blocked.map(|entry| entry.version.as_str()),
        Some("2.0.0")
    );
}

#[test]
fn marker_boards_meet_the_floor_of_their_only_bootloader() {
    let mut manifest = manifest_with(&[("2.0.0", "0.1.0")]);
    let mut device = manifest.devices.remove("atslite1").unwrap();
    device.oldest_updatable_bootloader = MARKER_BOOTLOADER;
    device.firmwares[0].requires_bootloader = MARKER_BOOTLOADER;
    manifest
        .devices
        .insert("marker-control-board".into(), device);
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "marker-control-board",
            &semver::Version::new(9, 0, 0),
            &nc(0)
        )),
        (Some("2.0.0"), None)
    );
}

#[test]
fn nightly_desktop_is_below_matching_stable_firmware_floor() {
    let manifest = manifest_with(&[("0.3.0", "0.7.6")]);
    let nightly = semver::Version::parse("0.7.6-nightly.20260619.t020000.gabcdef").unwrap();
    assert_eq!(
        selected(select_firmware(&manifest, "atslite1", &nightly, &nc(0))),
        (None, Some("0.3.0"))
    );
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(0, 7, 6),
            &nc(0)
        )),
        (Some("0.3.0"), None)
    );
}

/// Entries are `(version, requires_netcore, net core carried)`, newest first,
/// all installable by any desktop. Net cores are `0.0.n`, see [`nc`].
fn netcore_manifest(entries: &[(&str, u64, Option<u64>)]) -> FirmwareManifest {
    let firmwares: Vec<_> = entries
        .iter()
        .map(|(version, requires, carries)| {
            let files = match carries {
                Some(carried) => serde_json::json!({
                    "net-core": { "sha256": "00", "size": 1, "version": nc(*carried) },
                }),
                None => serde_json::json!({}),
            };
            serde_json::json!({
                "version": version,
                "requires_bootloader": "0.0.0",
                "requires_netcore": nc(*requires),
                "min_desktop": "0.6.0",
                "files": files,
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": firmwares } },
    }))
    .unwrap()
}

fn netcore_selected(manifest: &FirmwareManifest, running: u64) -> (Option<&str>, Option<&str>) {
    let offer = select_firmware(
        manifest,
        "atslite1",
        &semver::Version::new(1, 0, 0),
        &nc(running),
    );
    (
        offer.offered.map(|e| e.version.as_str()),
        offer.net_core_blocked.map(|e| e.version.as_str()),
    )
}

#[test]
fn net_core_bump_ships_through_a_bridge_entry() {
    let manifest = netcore_manifest(&[
        ("0.3.0", 2, Some(2)),
        ("0.2.1", 0, Some(2)),
        ("0.2.0", 0, Some(1)),
    ]);
    // Units below the new net core reach the bridge, and are told why not 0.3.0.
    for running in [0, 1] {
        assert_eq!(
            netcore_selected(&manifest, running),
            (Some("0.2.1"), Some("0.3.0")),
            "running {running}"
        );
    }
    // Once the bridge has run, the later entry opens up.
    assert_eq!(netcore_selected(&manifest, 2), (Some("0.3.0"), None));
    assert_eq!(netcore_selected(&manifest, 3), (Some("0.3.0"), None));
}

#[test]
fn an_entry_never_satisfies_its_own_net_core_floor() {
    // The only entry carries the release it requires, so a unit below it has no path.
    let manifest = netcore_manifest(&[("0.3.0", 2, Some(2))]);
    assert_eq!(netcore_selected(&manifest, 1), (None, Some("0.3.0")));
    assert_eq!(netcore_selected(&manifest, 2), (Some("0.3.0"), None));
}

#[test]
fn unknown_net_core_never_meets_a_floor_above_zero() {
    let manifest = netcore_manifest(&[("0.2.0", 1, Some(1)), ("0.1.0", 0, None)]);
    assert_eq!(
        netcore_selected(&manifest, 0),
        (Some("0.1.0"), Some("0.2.0"))
    );
    // Boundary: exactly the floor is enough.
    assert_eq!(netcore_selected(&manifest, 1), (Some("0.2.0"), None));
}

#[test]
fn desktop_hold_takes_precedence_over_the_net_core_floor() {
    let mut manifest = netcore_manifest(&[("0.2.0", 1, Some(1)), ("0.1.0", 0, None)]);
    manifest.devices.get_mut("atslite1").unwrap().firmwares[0].min_desktop = "9.0.0".into();
    let offer = select_firmware(
        &manifest,
        "atslite1",
        &semver::Version::new(1, 0, 0),
        &nc(0),
    );
    assert_eq!(offer.offered.map(|e| e.version.as_str()), Some("0.1.0"));
    assert_eq!(offer.held_back.map(|e| e.version.as_str()), Some("0.2.0"));
    assert!(offer.net_core_blocked.is_none());
}

/// Walks a unit up through a manifest the way the desktop does and returns the version
/// the unit ends on.
///
/// Each step takes the newest entry the unit's running net core allows, skips it unless
/// installing it is worth a click, and lets the write raise the net core to the release
/// that entry carries. The `min_desktop` axis is separate, so the desktop here is always
/// new enough.
fn walk(
    manifest: &FirmwareManifest,
    device: &str,
    mut app: [u32; 3],
    mut running: u64,
) -> [u32; 3] {
    for _ in 0..=2 * manifest.devices[device].firmwares.len() {
        let Some(entry) = select_firmware(
            manifest,
            device,
            &semver::Version::new(u64::MAX, u64::MAX, u64::MAX),
            &nc(running),
        )
        .offered
        else {
            break;
        };
        if !is_worth_installing(entry, app, Some(&nc(running))) {
            break;
        }
        app = entry.version_parts().unwrap();
        if let Some(carried) = entry.files.get("net-core").and_then(|f| f.version.as_ref()) {
            running = running.max(carried.patch);
        }
    }
    app
}

/// A floor is only real if units can reach it. Selection is greedy, so an
/// entry that carries a net core is useless as a bridge when a newer entry
/// is installable without it: units take the newer one and never pick it up.
/// Checking that older entries carry a release is not enough. Walk every
/// starting point a unit can have and require it to arrive at the newest.
fn unreachable_starts(manifest: &FirmwareManifest) -> Vec<String> {
    let mut stuck = Vec::new();
    for (device, entries) in &manifest.devices {
        let newest = entries.firmwares[0].version_parts().unwrap();
        let mut starts = vec![([0, 0, 0], 0u64)];
        for entry in &entries.firmwares {
            if let (Some(version), Some(release)) = (
                entry.version_parts(),
                entry
                    .files
                    .get("net-core")
                    .and_then(|f| f.version.as_ref())
                    .map(|version| version.patch),
            ) {
                // A unit that took the application but whose net-core copy
                // failed sits at this version with any lower release.
                for running in 0..=release {
                    starts.push((version, running));
                }
            }
        }
        for (app, running) in starts {
            let ends = walk(manifest, device, app, running);
            if ends != newest {
                stuck.push(format!(
                    "{device}: a unit at {app:?} with net core {running} ends on {ends:?}, not {newest:?}"
                ));
            }
        }
    }
    stuck
}

#[test]
fn a_proper_bridge_reaches_the_newest_entry_from_every_start() {
    let manifest = netcore_manifest(&[
        ("0.3.0", 2, Some(2)),
        ("0.2.1", 0, Some(2)),
        ("0.2.0", 0, Some(1)),
    ]);
    assert_eq!(unreachable_starts(&manifest), Vec::<String>::new());
}

/// The bridge below is older than an entry that needs no net core, so units
/// pick the newer one, never receive the release, and cannot take 0.3.0.
#[test]
fn a_bridge_that_a_newer_entry_overtakes_leaves_units_stranded() {
    let manifest = netcore_manifest(&[
        ("0.3.0", 1, None),
        ("0.2.0", 0, None),
        ("0.1.0", 0, Some(1)),
    ]);
    assert_eq!(walk(&manifest, "atslite1", [0, 0, 0], 0), [0, 2, 0]);
    assert_ne!(unreachable_starts(&manifest), Vec::<String>::new());
}

/// The application write went through but the net-core copy did not, so the
/// unit sits on the bridge with a stale net core, below the next floor. The
/// only way forward is to install the bridge again.
#[test]
fn a_failed_net_core_copy_is_repaired_by_reinstalling_the_same_version() {
    let manifest = netcore_manifest(&[
        ("0.3.0", 2, Some(2)),
        ("0.2.1", 0, Some(2)),
        ("0.2.0", 0, Some(1)),
    ]);
    assert_eq!(walk(&manifest, "atslite1", [0, 2, 1], 1), [0, 3, 0]);
    assert_eq!(walk(&manifest, "atslite1", [0, 2, 1], 0), [0, 3, 0]);
}

#[test]
fn a_net_core_reading_only_counts_once_it_has_settled() {
    // A 0 is a real answer once settled, and "not answered yet" before.
    let unknown = FirmwareVersion::default();
    let two: FirmwareVersion = "0.0.2".parse().unwrap();
    assert_eq!(known_netcore_version(true, unknown), Some(nc(0)));
    assert_eq!(known_netcore_version(true, two), Some(nc(2)));
    assert_eq!(known_netcore_version(false, unknown), None);
    assert_eq!(known_netcore_version(false, two), None);
}

fn nc_text(version: &str) -> semver::Version {
    version.parse().expect("valid version")
}

#[test]
fn net_core_zero_zero_three_is_offered_the_manifest_zero_one_zero_and_confirmed_only_by_it() {
    let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": "0.4.0",
            "requires_bootloader": "0.0.0",
            "requires_netcore": "0.0.0",
            "min_desktop": "0.6.0",
            "files": { "net-core": { "sha256": "00", "size": 1, "version": "0.1.0" } },
        }] } },
    }))
    .unwrap();
    let entry = &manifest.devices["atslite1"].firmwares[0];
    let running = known_netcore_version(true, "0.0.3".parse().unwrap()).unwrap();
    let carried = entry.files["net-core"].version.as_ref().unwrap();

    let offer = select_firmware(
        &manifest,
        "atslite1",
        &semver::Version::new(1, 0, 0),
        &running,
    );
    assert_eq!(offer.offered.map(|e| e.version.as_str()), Some("0.4.0"));
    // Same application, behind net core: still worth installing as a repair.
    assert!(is_worth_installing(entry, [0, 4, 0], Some(&running)));
    assert_eq!(
        plan_update_steps(&running, Some(carried), &entry.requires_netcore),
        Ok(vec![
            UpdateStep::FlashNetCore,
            UpdateStep::WriteApplication,
            UpdateStep::VerifyNetCore,
        ])
    );
    for (reported, confirmed) in [
        ("0.1.0", true),
        ("0.0.3", false),
        ("0.1.1", false),
        ("0.1.0-dev", false),
        ("0.1.0-nightly.20261111.t201500.gabcdef012345", false),
    ] {
        let now = firmware_semver(reported.parse().unwrap()).unwrap();
        assert_eq!(netcore_took_update(&now, carried), confirmed, "{reported}");
    }
    // A net core already at the manifest identity has nothing to write.
    assert!(!is_worth_installing(entry, [0, 4, 0], Some(carried)));
}

#[test]
fn net_core_floors_use_full_identities_and_zero_is_no_floor() {
    let release = nc_text("0.1.0");
    let dev = nc_text("0.1.0-dev+gabcdef012345");
    assert_eq!(plan_netcore(&release, None, &release), Ok(false));
    assert_eq!(
        plan_netcore(&dev, None, &release),
        Err(NetCoreTooOld {
            required: release.clone()
        })
    );
    // A dev net core is replaced by the release of the same numbers.
    assert_eq!(
        plan_netcore(&dev, Some(&release), &nc_text("0.0.0")),
        Ok(true)
    );
    // Even an unknown reading (`0.0.0`) and a prerelease of it meet "no floor".
    assert_eq!(
        plan_netcore(&nc_text("0.0.0-dev"), None, &nc_text("0.0.0")),
        Ok(false)
    );
}

#[test]
fn the_same_version_is_only_offered_as_a_repair() {
    let manifest = netcore_manifest(&[("0.2.1", 0, Some(2)), ("0.2.0", 0, None)]);
    let bridge = &manifest.devices["atslite1"].firmwares[0];
    let plain = &manifest.devices["atslite1"].firmwares[1];
    // Net core behind what the entry carries: repair.
    assert!(is_worth_installing(bridge, [0, 2, 1], Some(&nc(1))));
    assert!(is_worth_installing(bridge, [0, 2, 1], Some(&nc(0))));
    // Net core already there or ahead: nothing to do.
    assert!(!is_worth_installing(bridge, [0, 2, 1], Some(&nc(2))));
    assert!(!is_worth_installing(bridge, [0, 2, 1], Some(&nc(3))));
    // A net core that cannot be read (Bluetooth only) is not evidence of a failed copy.
    assert!(!is_worth_installing(bridge, [0, 2, 1], None));
    // An entry that carries no net core never repairs anything.
    assert!(!is_worth_installing(plain, [0, 2, 0], Some(&nc(0))));
    // Newer always counts, readable net core or not. Older never does.
    assert!(is_worth_installing(bridge, [0, 2, 0], Some(&nc(2))));
    assert!(is_worth_installing(bridge, [0, 2, 0], None));
    assert!(!is_worth_installing(plain, [0, 2, 1], Some(&nc(0))));
}

#[test]
fn unreadable_min_desktop_is_never_offered() {
    let manifest = manifest_with(&[("0.2.0", "soon"), ("0.1.0", "0.6.0")]);
    assert_eq!(
        selected(select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(1, 0, 0),
            &nc(0)
        )),
        (Some("0.1.0"), Some("0.2.0"))
    );
}

#[test]
fn single_bank_label_never_selects_a_dual_bank_image() {
    for (descriptor, slot, matches) in [
        ("APP", "APP", true),
        ("APP_A", "APP", false),
        ("APP_B", "APP", false),
        ("@APP/0x11000", "APP", true),
        ("APP_A", "APP_A", true),
        ("APP_B", "APP_A", false),
        ("BOOTLOADER 1", "BOOTLOADER", true),
    ] {
        assert_eq!(
            slot_label_matches(descriptor, slot),
            matches,
            "{descriptor:?} {slot:?}"
        );
    }
}

#[test]
fn application_layout_rejects_missing_mixed_and_single_core_auxiliary_images() {
    for (names, required_netcore, expected) in [
        (vec![], 0, None),
        (vec!["app"], 0, Some(vec!["app"])),
        (vec!["app-a"], 0, None),
        (vec!["app-b"], 0, None),
        (vec!["app-a", "app-b"], 0, Some(vec!["app-a", "app-b"])),
        (vec!["app", "app-a"], 0, None),
        (vec!["app", "app-b"], 0, None),
        (vec!["app", "app-a", "app-b"], 0, None),
        (vec!["app", "net-core"], 0, None),
        (vec!["app", "stage2-bootloader"], 0, None),
        (vec!["app"], 1, None),
    ] {
        let mut entry = FirmwareEntry {
            version: "0.1.0".into(),
            requires_bootloader: semver::Version::new(0, 0, 1),
            requires_netcore: nc(required_netcore),
            min_desktop: "0.7.3".into(),
            files: HashMap::new(),
            released: None,
        };
        for name in &names {
            entry.files.insert(
                (*name).into(),
                FileEntry {
                    sha256: "unused".into(),
                    size: 1,
                    version: None,
                },
            );
        }
        assert_eq!(
            entry
                .application_files()
                .map(|files| files.map(|(name, _)| name).collect::<Vec<_>>()),
            expected,
            "{names:?} requires_netcore={required_netcore}",
        );
    }
}

#[test]
fn only_a_dfu_status_error_reads_as_a_refused_staging_write() {
    use dfu_core::{Error as Core, Status};
    let dfu = |error| DfuError::Dfu(dfu_nusb::Error::Dfu(error));
    assert!(dfu(Core::StatusError(Status::ErrWrite)).is_status_refusal());
    assert!(dfu(Core::StateError(dfu_core::State::DfuError)).is_status_refusal());
    let refused_mid_download = Core::InvalidState {
        got: dfu_core::State::DfuError,
        expected: dfu_core::State::DfuDnbusy,
    };
    assert!(dfu(refused_mid_download).is_status_refusal());
    let out_of_step = Core::InvalidState {
        got: dfu_core::State::DfuIdle,
        expected: dfu_core::State::DfuDnbusy,
    };
    assert!(!dfu(out_of_step).is_status_refusal());
    assert!(!dfu(Core::OutOfCapabilities).is_status_refusal());
    assert!(!DfuError::DeviceNotFound.is_status_refusal());
    assert!(!DfuError::Dfu(dfu_nusb::Error::DeviceNotFound).is_status_refusal());
}

#[test]
fn recovery_writes_the_net_core_unless_stage2_reports_the_published_one() {
    use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
    let with_net_core = vec![FlashNetCore, WriteApplication, VerifyNetCore];
    let published = nc(2);
    for (reported, expected) in [
        (None, &with_net_core),
        (Some(nc(1)), &with_net_core),
        (Some(nc(3)), &with_net_core),
        (Some(nc(2)), &vec![WriteApplication]),
    ] {
        assert_eq!(
            plan_recovery_steps(reported.as_ref(), Some(&published), &nc(0)),
            Ok(expected.clone()),
            "{reported:?}"
        );
    }
    assert_eq!(
        plan_recovery_steps(Some(&nc(1)), None, &nc(0)),
        Ok(vec![WriteApplication])
    );
    assert_eq!(
        plan_recovery_steps(None, Some(&published), &nc(1)),
        Err(NetCoreTooOld { required: nc(1) })
    );
}
