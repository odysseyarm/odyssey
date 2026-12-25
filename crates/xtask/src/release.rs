//! `cargo xtask release`: which components changed since their last release
//! tag, the bumps that follow, and publishing what was bumped.
//!
//! A component changed when a file in its crate, in a path dependency of it, in
//! its lock file or in its memory map differs between its newest tag and HEAD.
//! That errs toward bumping: a comment-only edit in a shared crate counts.
//!
//! Odyssey Desktop installs the firmware built from its own commit, so firmware
//! gets a version, a changelog and a tag but no GitHub release of its own. The
//! Desktop release carries its images and lists its changes.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;

use camino::Utf8Path;
use eros::Context as _;
use pure_release::{Fact, Layout, Refusal, Regressed, State};
use serde_json::Value;

use crate::cmd;

const DESKTOP: &str = "odyssey-desktop";

#[derive(clap::Subcommand)]
pub(crate) enum Cmd {
    /// List every released component: its newest tag, the version in the source,
    /// what changed since, and the Desktop floor its manifest entry would get.
    Plan,
    /// Patch-bump Cargo versions for components that changed since their tag, plus
    /// applications delivering a raised part.
    ///
    /// Without names, every changed component except bootloaders. A bootloader is
    /// raised only by name: releasing one reflashes every unit's bootloader.
    /// Cargo versions are raised by cargo-release. Review minor or major changes separately.
    Bump { components: Vec<String> },
    /// Tag each component whose source is ahead of its tag: firmware first, then
    /// Desktop and the SDKs, whose workflows build and publish them.
    ///
    /// Needs a clean tree on a commit merged into master.
    Publish {
        components: Vec<String>,
        /// Print what would be published and stop.
        #[arg(long)]
        dry_run: bool,
    },
}

pub(crate) fn run(command: Cmd) -> eros::Result<()> {
    match command {
        Cmd::Plan => {
            print(&plan()?);
            Ok(())
        }
        Cmd::Bump { components } => bump(&components),
        Cmd::Publish {
            components,
            dry_run,
        } => publish(&components, dry_run),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// Pushing the tag is the release: a workflow builds and publishes.
    Workflow,
    /// Firmware that Desktop carries. The tag only marks its commit.
    Firmware,
    /// A bootloader or net core delivered as `file` of its carrier application.
    Part {
        app: &'static str,
        file: &'static str,
    },
}

struct Component {
    /// Releases are tagged `<name>-v<version>`. Firmware uses it as its manifest device key.
    name: &'static str,
    dir: &'static str,
    /// Files outside the crate and its path dependencies that shape the image.
    extra: &'static [&'static str],
    role: Role,
    /// Bumped only by name.
    manual: bool,
}

const fn component(name: &'static str, dir: &'static str, role: Role) -> Component {
    Component {
        name,
        dir,
        extra: &[],
        role,
        manual: false,
    }
}

const fn part(
    name: &'static str,
    dir: &'static str,
    app: &'static str,
    file: &'static str,
    memory: &'static [&'static str],
) -> Component {
    Component {
        extra: memory,
        ..component(name, dir, Role::Part { app, file })
    }
}

const LITE1_MEMORY: &[&str] = &["firmware/memory/memory-lite1.kdl"];
const LEGACY_MEMORY: &[&str] = &["firmware/memory/memory-atslite.kdl"];
const DONGLE_MEMORY: &[&str] = &["firmware/memory/memory-dongle.kdl"];

const COMPONENT_COUNT: usize = 12;

/// In publish order. Each part comes before the application that delivers it.
const COMPONENTS: [Component; COMPONENT_COUNT] = [
    part(
        "atslite1-netcore",
        "firmware/lite1-net-core",
        "atslite1",
        "net-core",
        LITE1_MEMORY,
    ),
    Component {
        manual: true,
        ..part(
            "atslite1-bootloader",
            "firmware/lite1-bootloader",
            "atslite1",
            "stage2-bootloader",
            LITE1_MEMORY,
        )
    },
    Component {
        extra: LITE1_MEMORY,
        ..component("atslite1", "firmware/lite1", Role::Firmware)
    },
    part(
        "legacy-atslite1-netcore",
        "firmware/legacy-atslite-net-core",
        "legacy-atslite1",
        "net-core",
        LEGACY_MEMORY,
    ),
    Component {
        manual: true,
        ..part(
            "legacy-atslite1-bootloader",
            "firmware/legacy-atslite-bootloader",
            "legacy-atslite1",
            "stage2-bootloader",
            LEGACY_MEMORY,
        )
    },
    Component {
        extra: LEGACY_MEMORY,
        ..component("legacy-atslite1", "firmware/legacy-atslite", Role::Firmware)
    },
    Component {
        manual: true,
        ..part(
            "dongle-bootloader",
            "firmware/dongle-bootloader",
            "dongle",
            "bootloader",
            DONGLE_MEMORY,
        )
    },
    Component {
        extra: DONGLE_MEMORY,
        ..component("dongle", "firmware/dongle-fw", Role::Firmware)
    },
    Component {
        extra: &["firmware/memory/memory-marker-control-board.kdl"],
        ..component(
            "marker-control-board",
            "firmware/marker-control-board",
            Role::Firmware,
        )
    },
    Component {
        // The hub checks dongle images against these maps.
        extra: &[
            "firmware/memory/memory-dongle.kdl",
            "firmware/memory/memory-dongle-fanstel.kdl",
            "firmware/memory/memory-dongle-laird.kdl",
        ],
        ..component(DESKTOP, "crates/odyssey-desktop", Role::Workflow)
    },
    component(
        "odyssey-hub-client-ffi",
        "sdk/odyssey-hub-client-ffi",
        Role::Workflow,
    ),
    component(
        "odyssey-hub-client-uniffi",
        "sdk/odyssey-hub-client-uniffi",
        Role::Workflow,
    ),
];

/// Dot-separated numbers: a semver triple, or a release counter as one number.
fn parse_version(text: &str) -> Option<Vec<u64>> {
    text.split('.').map(|part| part.parse().ok()).collect()
}

fn dotted(version: &[u64]) -> String {
    let parts: Vec<String> = version.iter().map(u64::to_string).collect();
    parts.join(".")
}

struct Tag {
    version: Vec<u64>,
    commit: String,
}

/// Returns the stdout of `program`, or `None` when it fails. Stderr is dropped.
fn quiet(program: &str, args: &[&str]) -> Option<String> {
    let output = cmd::at(".", program)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Lists every tag on GitHub as `(name, commit)`. A local tag list can be stale.
fn remote_tags() -> eros::Result<Vec<(String, String)>> {
    let listing = cmd::output(cmd::at(".", "gh").args([
        "api",
        "repos/{owner}/{repo}/tags",
        "--paginate",
        "--jq",
        r#".[] | "\(.name) \(.commit.sha)""#,
    ]))?;
    let mut tags = Vec::new();
    for line in listing.lines() {
        let (name, commit) = line
            .split_once(' ')
            .with_context(|| format!("unreadable tag line from gh: {line}"))?;
        tags.push((name.to_owned(), commit.to_owned()));
    }
    Ok(tags)
}

fn legacy_netcore_version(counter: u16) -> Option<[u32; 3]> {
    let version = [0, 0, u32::from(counter)];
    odyssey_version::legacy_netcore_counter(version).map(|_| version)
}

/// Maps a historical counter to the version it identifies.
type Legacy = fn(u16) -> Option<[u32; 3]>;

fn newest_tag(tags: &[(String, String)], component: &Component) -> eros::Result<Option<Tag>> {
    let prefix = format!("{}-v", component.name);
    let legacy: Option<Legacy> = match component.role {
        Role::Part {
            file: "stage2-bootloader",
            ..
        } => Some(odyssey_version::legacy_bootloader_version),
        Role::Part {
            file: "net-core", ..
        } => Some(legacy_netcore_version),
        _ => None,
    };
    let mut newest: Option<Tag> = None;
    for (tag, commit) in tags {
        let Some(text) = tag.strip_prefix(&prefix) else {
            continue;
        };
        let version = if let Some(legacy) = legacy {
            if let Ok(version) = semver::Version::parse(text) {
                vec![version.major, version.minor, version.patch]
            } else if let Ok(counter) = text.parse::<u16>() {
                let Some(version) = legacy(counter) else {
                    eros::bail!("unknown legacy release counter {counter} in tag {tag}");
                };
                version.into_iter().map(u64::from).collect()
            } else {
                continue;
            }
        } else if let Some(version) = parse_version(text) {
            version
        } else {
            continue;
        };
        if newest.as_ref().is_none_or(|old| version > old.version) {
            newest = Some(Tag {
                version,
                commit: commit.clone(),
            });
        }
    }
    Ok(newest)
}

struct Closure {
    /// The Cargo package selected for version preparation.
    package: String,
    /// Everything whose change alters the build, relative to the repository root.
    paths: Vec<String>,
}

fn closure(component: &Component) -> eros::Result<Closure> {
    // --locked: a release must not be planned from a lock file cargo would rewrite.
    let text = cmd::output(cmd::at(component.dir, "cargo").args([
        "metadata",
        "--locked",
        "--format-version",
        "1",
    ]))?;
    let metadata: Value =
        serde_json::from_str(&text).context("cargo metadata printed invalid JSON")?;
    let mut closure = local_closure(&metadata, &cmd::root(), component.dir)?;
    closure
        .paths
        .extend(component.extra.iter().map(|path| (*path).to_owned()));
    Ok(closure)
}

/// The directories of `dir`'s package and of every path dependency it builds
/// with, plus its lock file. Registry and git dependencies are pinned by the lock.
fn local_closure(metadata: &Value, root: &Path, dir: &str) -> eros::Result<Closure> {
    let root = Utf8Path::from_path(root).context("the repository path is not UTF-8")?;
    let relative = |path: &Utf8Path| -> eros::Result<String> {
        let path = path
            .strip_prefix(root)
            .with_context(|| format!("{path} is outside the repository"))?;
        Ok(path.as_str().to_owned())
    };
    let manifest = root.join(dir).join("Cargo.toml");
    let packages = metadata["packages"]
        .as_array()
        .context("cargo metadata lists no packages")?;
    let start = packages
        .iter()
        .find(|package| package["manifest_path"].as_str().map(Utf8Path::new) == Some(&manifest))
        .with_context(|| format!("cargo metadata does not list {manifest}"))?;
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .context("cargo metadata has no dependency graph")?;

    let mut built = BTreeSet::new();
    let mut todo: Vec<&str> = start["id"].as_str().into_iter().collect();
    while let Some(id) = todo.pop() {
        if !built.insert(id) {
            continue;
        }
        let Some(node) = nodes.iter().find(|node| node["id"] == id) else {
            continue;
        };
        for dependency in node["deps"].as_array().map_or(&[][..], Vec::as_slice) {
            let in_image = dependency["dep_kinds"]
                .as_array()
                .is_none_or(|kinds| kinds.iter().any(|kind| kind["kind"] != "dev"));
            if in_image && let Some(package) = dependency["pkg"].as_str() {
                todo.push(package);
            }
        }
    }

    let mut paths = Vec::new();
    for package in packages {
        let local = package["source"].is_null();
        let Some(id) = package["id"].as_str() else {
            continue;
        };
        if !local || !built.contains(id) {
            continue;
        }
        let manifest = package["manifest_path"]
            .as_str()
            .context("a package has no manifest path")?;
        let dir = Utf8Path::new(manifest)
            .parent()
            .context("a manifest path has no directory")?;
        paths.push(relative(dir)?);
    }
    paths.sort();
    let workspace = metadata["workspace_root"]
        .as_str()
        .context("cargo metadata has no workspace root")?;
    paths.push(relative(&Utf8Path::new(workspace).join("Cargo.lock"))?);
    Ok(Closure {
        package: start["name"].as_str().unwrap_or_default().to_owned(),
        paths,
    })
}

fn changed_since(commit: &str, paths: &[String]) -> eros::Result<Vec<String>> {
    if quiet("git", &["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_none() {
        eros::bail!("release commit {commit} is not in this checkout: fetch first");
    }
    let listing = cmd::output(
        cmd::at(".", "git")
            .args(["diff", "--name-only", commit, "HEAD", "--"])
            .args(paths),
    )?;
    Ok(listing.lines().map(str::to_owned).collect())
}

fn source_version(component: &Component) -> eros::Result<Vec<u64>> {
    Ok(parse_version(&cmd::package_version(component.dir)?)
        .with_context(|| format!("{} has an unreadable source version", component.name))?)
}

struct Row {
    component: &'static Component,
    closure: Closure,
    source: Vec<u64>,
    tag: Option<Tag>,
    state: State,
    why: String,
}

struct Plan {
    rows: Vec<Row>,
    rules: pure_release::Plan<'static, COMPONENT_COUNT>,
}

impl Plan {
    fn index(name: &str) -> eros::Result<usize> {
        let index = COMPONENTS
            .iter()
            .position(|component| component.name == name)
            .with_context(|| {
                let known: Vec<&str> = COMPONENTS.iter().map(|component| component.name).collect();
                format!("no component '{name}'; known: {}", known.join(", "))
            })?;
        Ok(index)
    }

    /// The components `names` selects, or `None` when it names none.
    fn named(names: &[String]) -> eros::Result<Option<Vec<usize>>> {
        if names.is_empty() {
            return Ok(None);
        }
        names
            .iter()
            .map(|name| Self::index(name))
            .collect::<eros::Result<_>>()
            .map(Some)
    }
}

/// For each component, the table positions of what it ships inside.
///
/// A part naming no component maps past the table, which `Layout::new` rejects. Desktop
/// installs every firmware application from its own commit.
static INSIDE: LazyLock<Vec<Vec<usize>>> = LazyLock::new(|| {
    let position = |name: &str| {
        COMPONENTS
            .iter()
            .position(|other| other.name == name)
            .unwrap_or(usize::MAX)
    };
    COMPONENTS
        .iter()
        .map(|component| match component.role {
            Role::Part { app, .. } => vec![position(app)],
            Role::Firmware => vec![position(DESKTOP)],
            Role::Workflow => Vec::new(),
        })
        .collect()
});

/// The component table as the rules see it.
fn layout() -> Result<Layout<'static, COMPONENT_COUNT>, pure_release::Invalid> {
    Layout::new(std::array::from_fn(|index| pure_release::Component {
        inside: &INSIDE[index],
        manual: COMPONENTS[index].manual,
    }))
}

fn plan() -> eros::Result<Plan> {
    let layout = layout().context("the component table is not a release layout")?;
    let tags = remote_tags()?;
    let mut rows = Vec::new();
    let mut facts = [Fact::Unreleased; COMPONENT_COUNT];
    for (index, component) in COMPONENTS.iter().enumerate() {
        let closure = closure(component)?;
        let source = source_version(component)?;
        let tag = newest_tag(&tags, component)?;
        let changed = match &tag {
            Some(tag) => changed_since(&tag.commit, &closure.paths)?,
            None => Vec::new(),
        };
        if let Some(tag) = &tag {
            facts[index] = Fact::Released {
                source: source.cmp(&tag.version),
                changed: !changed.is_empty(),
            };
        }
        let why = match (&tag, changed.as_slice()) {
            (None, _) => "never released".to_owned(),
            (Some(_), []) => String::new(),
            (Some(_), [first, ..]) => {
                format!("{} files changed, e.g. {first}", changed.len())
            }
        };
        rows.push(Row {
            component,
            closure,
            source,
            tag,
            state: State::UpToDate,
            why,
        });
    }
    let rules = match layout.plan(&facts) {
        Ok(rules) => rules,
        Err(Regressed { component }) => eros::bail!(
            "{} is at {} in the source, below its newest release",
            COMPONENTS[component].name,
            dotted(&rows[component].source)
        ),
    };
    for (index, row) in rows.iter_mut().enumerate() {
        row.state = rules.states()[index];
        if let Some(part) = rules.forced_by()[index] {
            row.why = format!("delivers {}", COMPONENTS[part].name);
        }
    }
    Ok(Plan { rows, rules })
}

fn print(plan: &Plan) {
    for row in &plan.rows {
        let released = row
            .tag
            .as_ref()
            .map_or_else(|| "-".to_owned(), |tag| dotted(&tag.version));
        let state = match row.state {
            State::UpToDate => "current",
            State::NeedsBump if row.component.manual => "changed, bump by name",
            State::NeedsBump => "needs bump",
            State::Ready => "ready to publish",
        };
        println!(
            "{:<28} {:>7} -> {:<7} {state:<22} {}",
            row.component.name,
            released,
            dotted(&row.source),
            row.why,
        );
    }
}

fn bump(names: &[String]) -> eros::Result<()> {
    let plan = plan()?;
    let named = Plan::named(names)?;
    let raise_these = match &named {
        Some(named) => plan.rules.bump_only(named),
        None => plan.rules.bump(),
    };
    let targets: Vec<&Row> = raise_these
        .as_slice()
        .iter()
        .map(|&index| &plan.rows[index])
        .collect();
    // Raised earlier, but the changelog still lists its changes as pending.
    let mut undated = Vec::new();
    for (index, row) in plan.rows.iter().enumerate() {
        if row.state == State::Ready
            && named.as_ref().is_none_or(|named| named.contains(&index))
            && !raise_these.as_slice().contains(&index)
            && !has_section(row)?
        {
            undated.push(row);
        }
    }
    if targets.is_empty() && undated.is_empty() {
        println!("Nothing to bump");
        return Ok(());
    }
    for row in targets.iter().chain(&undated) {
        if changelog(row.component.dir, "Unreleased")?.is_empty() {
            eros::bail!(
                "{}/CHANGELOG.md has no Unreleased entries: describe this release before bumping",
                row.component.dir
            );
        }
    }
    cmd::output(cmd::at(".", "cargo").args(["release", "--version"]))
        .context("cargo-release is required; enter the default Nix development shell")?;
    for row in targets {
        cargo_release(row, &["version", "patch"])?;
        cargo_release(row, &["replace"])?;
        let next = source_version(row.component)?;
        println!(
            "{}: {} -> {}",
            row.component.name,
            dotted(&row.source),
            dotted(&next)
        );
    }
    for row in undated {
        cargo_release(row, &["replace"])?;
        println!(
            "{}: dated the changelog section for {}",
            row.component.name,
            dotted(&row.source)
        );
    }
    println!(
        "Review the patch in a pull request and squash merge it, then publish from the merged master commit."
    );
    Ok(())
}

/// Whether the changelog has a dated section for the version in the source.
fn has_section(row: &Row) -> eros::Result<bool> {
    let path = cmd::root().join(row.component.dir).join("CHANGELOG.md");
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    Ok(dates(&text, &dotted(&row.source)))
}

fn dates(changelog: &str, version: &str) -> bool {
    changelog
        .lines()
        .filter_map(|line| line.strip_prefix("## "))
        .any(|heading| heading.split(" - ").next().map(str::trim) == Some(version))
}

/// Runs one cargo-release step. `version` raises Cargo.toml; `replace` dates the pending
/// changelog section with the version now in it.
fn cargo_release(row: &Row, step: &[&str]) -> eros::Result<()> {
    let dir = cmd::root().join(row.component.dir);
    cmd::run(
        cmd::at(".", "cargo")
            .arg("release")
            .args(step)
            .arg("--manifest-path")
            .arg(dir.join("Cargo.toml"))
            .args(["--package", &row.closure.package, "--config"])
            .arg(cmd::root().join("release.toml"))
            .args(["--isolated", "--execute", "--no-confirm"]),
    )
}

fn publish(names: &[String], dry_run: bool) -> eros::Result<()> {
    cmd::require_clean_tree(".")?;
    let head = cmd::output(cmd::at(".", "git").args(["rev-parse", "HEAD"]))?;
    cmd::require_merged_master(&head)?;
    let plan = plan()?;
    let published = match Plan::named(names)? {
        Some(named) => plan.rules.publish_only(&named),
        None => plan.rules.publish(),
    };
    let order = match published {
        Ok(order) => order,
        Err(Refusal::NotReady { component }) => {
            let name = COMPONENTS[component].name;
            eros::bail!(
                "{name} is not ahead of its tag: run `cargo xtask release bump {name}` first"
            );
        }
        Err(Refusal::Stranded { component, inside }) => {
            let (part, app) = (COMPONENTS[component].name, COMPONENTS[inside].name);
            eros::bail!(
                "{part} has no {app} release to deliver it: run `cargo xtask release bump {app}` first"
            );
        }
    };
    let targets: Vec<&Row> = order
        .as_slice()
        .iter()
        .map(|&index| &plan.rows[index])
        .collect();
    for row in &plan.rows {
        if row.state == State::NeedsBump && !row.component.manual {
            eprintln!(
                "warning: {} changed since its tag and is not bumped ({})",
                row.component.name, row.why
            );
        }
    }
    // Checked for every component first, so a missing section can't stop publishing halfway.
    for row in &targets {
        changelog(row.component.dir, &dotted(&row.source))?;
    }
    for row in &targets {
        let tag = tag_of(row);
        if dry_run {
            println!("would tag {tag} at {head}");
            continue;
        }
        push_tag(&tag, &head)?;
        match row.component.role {
            Role::Workflow => println!("Tagged {tag}; its workflow builds and publishes it."),
            Role::Firmware | Role::Part { .. } => println!("Tagged {tag}"),
        }
    }
    Ok(())
}

fn tag_of(row: &Row) -> String {
    format!("{}-v{}", row.component.name, dotted(&row.source))
}

/// One version's changelog section. Fails if a released version has none. Workflows use the same script.
fn changelog(dir: &str, version: &str) -> eros::Result<String> {
    cmd::output(
        cmd::at(".", "python3")
            .arg(cmd::root().join(".github/scripts/release-notes.py"))
            .arg(cmd::root().join(dir).join("CHANGELOG.md"))
            .arg(version),
    )
}

/// Creates the tag on GitHub, which starts the workflow watching for it.
fn push_tag(tag: &str, commit: &str) -> eros::Result<()> {
    cmd::run(cmd::at(".", "gh").args([
        "api",
        "--silent",
        "--method",
        "POST",
        "repos/{owner}/{repo}/git/refs",
        "-f",
        &format!("ref=refs/tags/{tag}"),
        "-f",
        &format!("sha={commit}"),
    ]))
}

#[cfg(test)]
mod tests {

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
        let dep = |name: &str, kind: Option<&str>| json!({ "pkg": name, "dep_kinds": [{ "kind": kind }] });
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
            let listed: BTreeSet<String> =
                component.extra.iter().map(|&path| path.into()).collect();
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
}
