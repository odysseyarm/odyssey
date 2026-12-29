use sha2::{Digest as _, Sha256};

use super::*;

fn put(dir: &Path, relative: &str, data: &[u8]) {
    let path = dir.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// A manifest with one release of one device, carrying everything a real one
/// does: both slots, a net core and a bootloader.
fn manifest_json(version: &str) -> String {
    let file = |data: &[u8], version: Option<&str>| {
        let version = version.map_or(String::new(), |v| format!(r#", "version": "{v}""#));
        format!(
            r#"{{ "sha256": "{}", "size": {}{version} }}"#,
            sha(data),
            data.len()
        )
    };
    let boot = format!(
        r#"{{ "sha256": "{}", "size": {}, "version": "0.0.4" }}"#,
        sha(b"boot"),
        b"boot".len()
    );
    format!(
        r#"{{ "version": 2, "devices": {{ "atslite1": {{ "oldest_updatable_bootloader": "0.0.0", "firmwares": [ {{
                "version": "{version}", "requires_bootloader": "0.0.0", "requires_netcore": "0.0.0",
                "min_desktop": "0.6.0",
                "files": {{ "app-a": {}, "app-b": {}, "net-core": {}, "stage2-bootloader": {} }}
            }} ] }} }} }}"#,
        file(b"slot a", None),
        file(b"slot b", None),
        file(b"net core", Some("0.0.1")),
        boot,
    )
}

/// A pack that holds that release completely.
fn complete_pack() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    put(dir, "releases.json", manifest_json("0.2.0").as_bytes());
    put(dir, "atslite1-v0.2.0/app-a.bin", b"slot a");
    put(dir, "atslite1-v0.2.0/app-b.bin", b"slot b");
    put(dir, "atslite1-netcore-v1/net-core.bin", b"net core");
    put(dir, "atslite1-bootloader-v4/stage2-bootloader.bin", b"boot");
    folder
}

fn versions(loaded: &Loaded) -> Vec<String> {
    loaded.manifest.devices["atslite1"]
        .firmwares
        .iter()
        .map(|e| e.version.clone())
        .collect()
}

#[test]
fn a_complete_pack_offers_its_release() {
    let folder = complete_pack();
    let dir = folder.path();
    let loaded = load_manifest(dir).unwrap();
    assert_eq!(versions(&loaded), ["0.2.0"]);
    assert_eq!(loaded.dropped, []);
}

#[test]
fn dongle_pack_reads_stage_and_bridge_zips_from_the_stage_release() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let file = serde_json::json!({ "sha256": sha(b"data"), "size": 4 });
    let manifest = serde_json::json!({
        "version": 2,
        "devices": { "dongle": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": "0.1.16", "requires_bootloader": "1.0.0", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.5",
            "files": {
                "app": file,
                "bridge-laird": file,
                "bridge-fanstel": file,
                "bootloader-laird": file,
                "bootloader-fanstel": file
            }
        }] } }
    });
    put(dir, "releases.json", manifest.to_string().as_bytes());
    for path in [
        "dongle-v0.1.16/app.bin",
        "dongle-bootloader-v1.0.0/bridge-laird.zip",
        "dongle-bootloader-v1.0.0/bridge-fanstel.zip",
        "dongle-bootloader-v1.0.0/bootloader-laird.zip",
        "dongle-bootloader-v1.0.0/bootloader-fanstel.zip",
    ] {
        put(dir, path, b"data");
    }
    let loaded = load_manifest(dir).unwrap();
    assert!(loaded.manifest.devices.contains_key("dongle"));
    assert_eq!(loaded.dropped.len(), 0);
}

#[test]
fn single_core_pack_installs_without_dual_bank_or_netcore_images() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let image = b"single application";
    let manifest = serde_json::json!({
        "version": 2,
        "devices": { "marker-control-board": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": "0.1.0", "requires_bootloader": "0.0.0", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.3",
            "files": { "app": { "sha256": sha(image), "size": image.len() } }
        }] } }
    });
    put(dir, "releases.json", manifest.to_string().as_bytes());
    put(dir, "marker-control-board-v0.1.0/app.bin", image);
    let loaded = load_manifest(dir).unwrap();
    let entry = &loaded.manifest.devices["marker-control-board"].firmwares[0];
    let file = &entry.files["app"];
    assert_eq!(
        read_file(
            dir,
            "marker-control-board",
            ReleaseSource::Application {
                version: &entry.version
            },
            "app",
            &file.sha256,
            file.size
        )
        .unwrap(),
        image
    );
}

#[test]
fn dongle_pack_requires_its_application_image() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let bytes = b"dongle application";
    let file = serde_json::json!({"size": bytes.len(), "sha256": sha(bytes)});
    let manifest = serde_json::json!({
        "version": 2, "devices": {"dongle": {"oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": "0.1.16", "requires_bootloader": "1.0.0", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.5", "files": {"app": file}
        }]}}
    });
    put(dir, "releases.json", manifest.to_string().as_bytes());
    put(dir, "dongle-v0.1.16/app.bin", bytes);
    let loaded = load_manifest(dir).unwrap();
    let entry = &loaded.manifest.devices["dongle"].firmwares[0];
    let file = &entry.files["app"];
    assert_eq!(
        read_file(
            dir,
            "dongle",
            ReleaseSource::Application {
                version: &entry.version
            },
            "app",
            &file.sha256,
            file.size
        )
        .unwrap(),
        bytes
    );
    std::fs::remove_file(dir.join("dongle-v0.1.16/app.bin")).unwrap();
    assert!(matches!(
        load_manifest(dir),
        Err(super::super::FirmwareSourceError::IncompletePack { .. })
    ));
}

#[test]
fn a_release_missing_either_application_slot_is_not_offered() {
    // An update picks the slot the unit is not running, so both must be there.
    for missing in ["atslite1-v0.2.0/app-a.bin", "atslite1-v0.2.0/app-b.bin"] {
        let folder = complete_pack();
        let dir = folder.path();
        std::fs::remove_file(dir.join(missing)).unwrap();
        assert!(matches!(
            load_manifest(dir),
            Err(super::super::FirmwareSourceError::IncompletePack { .. })
        ));
    }
}

#[test]
fn a_missing_net_core_or_bootloader_also_drops_the_release() {
    for missing in [
        "atslite1-netcore-v1/net-core.bin",
        "atslite1-bootloader-v4/stage2-bootloader.bin",
    ] {
        let folder = complete_pack();
        let dir = folder.path();
        std::fs::remove_file(dir.join(missing)).unwrap();
        assert!(load_manifest(dir).is_err(), "{missing}");
    }
}

#[test]
fn entries_without_component_images_need_only_application_slots() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let without_releases = manifest_json("0.1.9")
        .replace(r#", "version": "0.0.1""#, "")
        .replace(r#", "version": "0.0.4""#, "");
    put(dir, "releases.json", without_releases.as_bytes());
    put(dir, "atslite1-v0.1.9/app-a.bin", b"slot a");
    put(dir, "atslite1-v0.1.9/app-b.bin", b"slot b");

    let loaded = load_manifest(dir).unwrap();

    assert_eq!(versions(&loaded), ["0.1.9"]);
}

#[test]
fn a_half_copied_file_is_not_a_complete_one() {
    let folder = complete_pack();
    let dir = folder.path();
    put(dir, "atslite1-v0.2.0/app-b.bin", b"slot"); // cut short
    assert!(matches!(
        load_manifest(dir),
        Err(super::super::FirmwareSourceError::IncompletePack { .. })
    ));
}

#[test]
fn only_the_incomplete_releases_are_left_out_and_they_are_reported() {
    let folder = complete_pack();
    let dir = folder.path();
    // Add a second, newer release whose files never arrived.
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest_json("0.2.0")).unwrap();
    let newer: serde_json::Value = serde_json::from_str(&manifest_json("0.3.0")).unwrap();
    let entry = newer["devices"]["atslite1"]["firmwares"][0].clone();
    manifest["devices"]["atslite1"]["firmwares"]
        .as_array_mut()
        .unwrap()
        .insert(0, entry);
    put(dir, "releases.json", manifest.to_string().as_bytes());

    let loaded = load_manifest(dir).unwrap();

    assert_eq!(
        versions(&loaded),
        ["0.2.0"],
        "the update that cannot finish is not offered"
    );
    assert_eq!(loaded.dropped.len(), 1);
    assert_eq!(loaded.dropped[0].version, "0.3.0");
    assert!(
        loaded.dropped[0]
            .problems
            .iter()
            .any(|p| p.contains("app-a.bin"))
    );
}

#[test]
fn a_manifest_that_lists_only_one_slot_is_not_trusted() {
    let folder = complete_pack();
    let dir = folder.path();
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest_json("0.2.0")).unwrap();
    manifest["devices"]["atslite1"]["firmwares"][0]["files"]
        .as_object_mut()
        .unwrap()
        .remove("app-b");
    put(dir, "releases.json", manifest.to_string().as_bytes());
    assert!(matches!(
        load_manifest(dir),
        Err(super::super::FirmwareSourceError::IncompletePack { .. })
    ));
}

#[test]
fn a_newer_manifest_than_this_build_understands_is_refused() {
    let folder = complete_pack();
    let dir = folder.path();
    put(
        dir,
        "releases.json",
        manifest_json("0.2.0")
            .replace(r#""version": 2,"#, r#""version": 99,"#)
            .as_bytes(),
    );
    assert!(matches!(
        load_manifest(dir),
        Err(super::super::FirmwareSourceError::ManifestVersion(99))
    ));
}
#[test]
fn older_manifest_schema_is_refused() {
    let folder = complete_pack();
    let dir = folder.path();
    put(
        dir,
        "releases.json",
        manifest_json("0.2.0")
            .replace(r#""version": 2,"#, r#""version": 1,"#)
            .as_bytes(),
    );
    assert!(matches!(
        load_manifest(dir),
        Err(super::super::FirmwareSourceError::ManifestVersion(1))
    ));
}

#[test]
fn declared_size_rejects_truncated_and_oversized_images_before_hashing() {
    let folder = complete_pack();
    let dir = folder.path();
    let source = ReleaseSource::Application { version: "0.2.0" };
    for expected in [5, 7] {
        assert!(matches!(
            read_file(dir, "atslite1", source, "app-a", &sha(b"slot a"), expected),
            Err(super::super::FirmwareSourceError::ImageSize { expected: wanted, actual: 6 })
                if wanted == expected
        ));
    }
}

#[test]
fn a_file_is_read_from_where_a_download_would_have_come_from_and_its_hash_checked() {
    let folder = complete_pack();
    let dir = folder.path();
    let source = ReleaseSource::Application { version: "0.2.0" };
    let data = read_file(dir, "atslite1", source, "app-a", &sha(b"slot a"), 6).unwrap();
    assert_eq!(data, b"slot a");

    let net = ReleaseSource::NetCore {
        version: &semver::Version::new(0, 0, 1),
    };
    read_file(dir, "atslite1", net, "net-core", &sha(b"net core"), 8)
        .expect("a net core image with the right digest reads");

    // The wrong content under the right name is caught.
    put(dir, "atslite1-v0.2.0/app-a.bin", b"slot X");
    assert!(matches!(
        read_file(dir, "atslite1", source, "app-a", &sha(b"slot a"), 6),
        Err(super::super::FirmwareSourceError::HashMismatch { .. })
    ));

    // A file that is not there is named.
    assert!(matches!(
        read_file(dir, "atslite1", source, "app-c", &sha(b"x"), 1),
        Err(super::super::FirmwareSourceError::Read { path, source })
            if path == dir.join("atslite1-v0.2.0/app-c.bin")
                && source.kind() == std::io::ErrorKind::NotFound
    ));
}
