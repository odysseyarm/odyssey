use std::path::PathBuf;

use serde_json::json;

use super::*;

#[test]
fn the_newest_tag_is_by_version_and_ignores_other_components() {
    let tags: Vec<(String, String)> = [
        "atslite1-v0.1.9",
        "atslite1-v0.1.22",
        "atslite1-netcore-v2",
        "atslite1-vnext",
        "legacy-atslite1-v0.1.23",
    ]
    .iter()
    .map(|tag| ((*tag).to_owned(), format!("commit-of-{tag}")))
    .collect();
    let app = COMPONENTS
        .iter()
        .find(|component| component.name == "atslite1")
        .unwrap();
    let newest = newest_tag(&tags, app).unwrap().unwrap();
    assert_eq!(newest.version, [0, 1, 22]);
    assert_eq!(newest.commit, "commit-of-atslite1-v0.1.22");
    let netcore = COMPONENTS
        .iter()
        .find(|component| component.name == "atslite1-netcore")
        .unwrap();
    assert_eq!(
        newest_tag(&tags, netcore).unwrap().unwrap().version,
        [0, 0, 2]
    );
    let dongle = COMPONENTS
        .iter()
        .find(|component| component.name == "dongle")
        .unwrap();
    assert!(newest_tag(&tags, dongle).unwrap().is_none());
}

#[test]
fn historical_bootloader_tags_normalize_to_reserved_semver() {
    let component = COMPONENTS
        .iter()
        .find(|component| component.name == "atslite1-bootloader")
        .unwrap();
    let tags = vec![
        ("atslite1-bootloader-v5".to_owned(), "old".to_owned()),
        ("atslite1-bootloader-v0.2.1".to_owned(), "new".to_owned()),
    ];
    assert_eq!(
        newest_tag(&tags, component).unwrap().unwrap().version,
        [0, 2, 1]
    );
    let tags = vec![("atslite1-bootloader-v6".to_owned(), "unknown".to_owned())];
    assert!(newest_tag(&tags, component).is_err());
}

#[test]
fn netcore_tags_are_semver_with_historical_counters_as_zero_zero_n() {
    let component = COMPONENTS
        .iter()
        .find(|component| component.name == "atslite1-netcore")
        .unwrap();
    let tags = vec![
        ("atslite1-netcore-v3".to_owned(), "old".to_owned()),
        ("atslite1-netcore-v0.1.0".to_owned(), "new".to_owned()),
    ];
    assert_eq!(
        newest_tag(&tags, component).unwrap().unwrap().version,
        [0, 1, 0]
    );
    let tags = vec![("atslite1-netcore-v4".to_owned(), "unknown".to_owned())];
    assert!(newest_tag(&tags, component).is_err());
}

#[test]
fn the_closure_follows_path_dependencies_but_not_dev_or_registry_ones() {
    let package = |name: &str, dir: &str, source: Option<&str>| {
        json!({
            "id": name, "name": name, "source": source,
            "manifest_path": format!("/repo/{dir}/Cargo.toml"),
        })
    };
    let dep =
        |name: &str, kind: Option<&str>| json!({ "pkg": name, "dep_kinds": [{ "kind": kind }] });
    let metadata = json!({
        "workspace_root": "/repo/firmware/app",
        "packages": [
            package("app", "firmware/app", None),
            package("shared", "crates/shared", None),
            package("deeper", "crates/deeper", None),
            package("fixture", "crates/fixture", None),
            package("unrelated", "crates/unrelated", None),
            package("serde", "vendor/serde", Some("registry+https://github.com/rust-lang/crates.io-index")),
        ],
        "resolve": { "nodes": [
            { "id": "app", "deps": [dep("shared", None), dep("fixture", Some("dev")), dep("serde", None)] },
            { "id": "shared", "deps": [dep("deeper", Some("build")), dep("app", None)] },
            { "id": "deeper", "deps": [] },
            { "id": "fixture", "deps": [dep("unrelated", None)] },
            { "id": "serde", "deps": [] },
        ] },
    });
    let closure = local_closure(&metadata, Path::new("/repo"), "firmware/app").unwrap();
    assert_eq!(closure.package, "app");
    assert_eq!(
        closure.paths,
        [
            "crates/deeper",
            "crates/shared",
            "firmware/app",
            "firmware/app/Cargo.lock"
        ]
    );
    assert!(
        local_closure(&metadata, Path::new("/repo"), "firmware/missing").is_err(),
        "missing package is rejected"
    );
}

#[test]
fn a_pending_section_does_not_date_a_version() {
    let pending = "# Changelog\n\n## Unreleased - ReleaseDate\n\n- 0.7.6 is next\n";
    assert!(!dates(pending, "0.7.6"));
    let dated = "## Unreleased - ReleaseDate\n\n## 0.7.6 - 2027-01-02\n\n- change\n";
    assert!(dates(dated, "0.7.6"));
    assert!(!dates(dated, "0.7"));
}

#[test]
fn the_component_table_is_one_the_proofs_cover() {
    layout().expect("every part is listed before a non-manual application");
}

/// The crate in `dir` and every path dependency it builds with, read from the manifests.
fn crates_built_into(dir: &str) -> BTreeSet<PathBuf> {
    let read = |dir: &Path| fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    let path_in = |line: &str| {
        Some(
            line.split_once("path = \"")?
                .1
                .split('"')
                .next()?
                .to_owned(),
        )
    };
    let shared = read(&cmd::root());
    let mut built = BTreeSet::new();
    let mut todo = vec![cmd::root().join(dir)];
    while let Some(dir) = todo.pop() {
        let dir = dir.canonicalize().unwrap();
        if !built.insert(dir.clone()) {
            continue;
        }
        let manifest = read(&dir);
        let tables = manifest
            .split("\n[")
            .filter(|table| !table.contains("dev-dependencies"));
        for line in tables.flat_map(str::lines) {
            let dependency = if line.contains("workspace = true") {
                let name = line.split([' ', '.']).next().unwrap();
                let entry = format!("{name} = ");
                let line = shared.lines().find(|line| line.starts_with(&entry));
                line.and_then(path_in).map(|path| cmd::root().join(path))
            } else {
                path_in(line).map(|path| dir.join(path))
            };
            todo.extend(dependency.filter(|path| path.join("Cargo.toml").exists()));
        }
    }
    built
}

#[test]
fn a_component_lists_every_memory_map_its_build_scripts_read() {
    for component in &COMPONENTS {
        let mut read = BTreeSet::new();
        for dir in crates_built_into(component.dir) {
            for script in ["build.rs", "build_support.rs"] {
                let text = fs::read_to_string(dir.join(script)).unwrap_or_default();
                // The dongle's build script takes the board from the environment.
                let text = text.replace("memory-{board}.kdl", "memory-dongle.kdl");
                for (at, _) in text.match_indices("memory-") {
                    let name = text[at..].split(['"', ' ', ')']).next().unwrap_or_default();
                    if name.strip_suffix(".kdl").is_some() {
                        read.insert(format!("firmware/memory/{name}"));
                    }
                }
            }
        }
        let listed: BTreeSet<String> = component.extra.iter().map(|&path| path.into()).collect();
        assert_eq!(listed, read, "{}", component.name);
    }
}

#[test]
fn raised_firmware_needs_a_desktop_release_to_reach_users() {
    let desktop = Plan::index(DESKTOP).unwrap();
    for firmware in [
        "atslite1",
        "legacy-atslite1-netcore",
        "dongle",
        "dongle-bootloader",
        "marker-control-board",
    ] {
        let mut facts = [Fact::Released {
            source: std::cmp::Ordering::Equal,
            changed: false,
        }; COMPONENT_COUNT];
        facts[Plan::index(firmware).unwrap()] = Fact::Released {
            source: std::cmp::Ordering::Greater,
            changed: true,
        };
        let plan = layout().unwrap().plan(&facts).unwrap();
        assert_eq!(plan.states()[desktop], State::NeedsBump, "{firmware}");
    }
}
