//! `cargo xtask release`: which components changed since their last release
//! tag, the bumps that follow, and publishing what was bumped.
//!
//! A component changed when a file in its crate, in a path dependency of it, in
//! its lock file or in its memory map differs between its newest tag and HEAD.
//! That errs toward bumping: a comment-only edit in a shared crate counts.
//!
//! Odyssey Desktop installs the firmware built from its own commit, so a
//! firmware release reaches users only through a Desktop release.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use camino::Utf8Path;
use eros::Context as _;
use pure_release::{Fact, Layout, Refusal, Regressed, State};
use serde_json::Value;

use crate::cmd;
use crate::firmware::{self, Task};

const DESKTOP: &str = "odyssey-desktop";
const RELEASE_POLL: Duration = Duration::from_secs(20);
/// The slowest workflow a later step waits on is a firmware Nix build from a cold cache.
const RELEASE_TIMEOUT: Duration = Duration::from_mins(45);

#[derive(clap::Subcommand)]
pub(crate) enum Cmd {
    /// List every released component: its newest tag, the version in the source,
    /// what changed since, and the Desktop floor its manifest entry would get.
    Plan,
    /// Patch-bump Cargo versions and raise net-core source counters for components
    /// that changed since their tag, plus applications delivering a raised net core.
    ///
    /// Without names, every changed component except bootloaders. A bootloader is
    /// raised only by name: releasing one reflashes every unit's bootloader.
    /// Cargo versions are raised by cargo-release. Review minor or major changes separately.
    Bump { components: Vec<String> },
    /// Publish each component whose source is ahead of its tag: net cores and
    /// bootloaders first, then the firmware that carries them, then Desktop
    /// and the SDKs.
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
enum AtsLite {
    Lite1,
    Legacy,
}

impl AtsLite {
    fn cmd(self, task: Task) -> firmware::Cmd {
        match self {
            Self::Lite1 => firmware::Cmd::Lite1(task),
            Self::Legacy => firmware::Cmd::LegacyAtslite(task),
        }
    }

    /// The product name in release notes.
    fn product(self) -> &'static str {
        match self {
            Self::Lite1 => "Lite 1",
            Self::Legacy => "Legacy ATS Lite",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// Pushing the tag is the release: a workflow builds and publishes.
    Workflow,
    /// A workflow publishes the packages.
    Dongle,
    Marker,
    /// Built and published here, with its factory image.
    App(AtsLite),
    /// A bootloader `SemVer` release or net-core counter release delivered as
    /// `file` of its carrier application.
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

const COMPONENT_COUNT: usize = 11;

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
    component("atslite1", "firmware/lite1", Role::App(AtsLite::Lite1)),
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
    component(
        "legacy-atslite1",
        "firmware/legacy-atslite",
        Role::App(AtsLite::Legacy),
    ),
    component("dongle", "firmware/dongle-fw", Role::Dongle),
    Component {
        extra: &["firmware/memory/memory-marker-control-board.kdl"],
        ..component(
            "marker-control-board",
            "firmware/marker-control-board",
            Role::Marker,
        )
    },
    component(DESKTOP, "crates/odyssey-desktop", Role::Workflow),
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

/// Stdout of `program`, or `None` when it fails. Stderr is dropped.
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

/// Every tag on GitHub as `(name, commit)`. A local tag list can be stale.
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

fn newest_tag(tags: &[(String, String)], component: &Component) -> eros::Result<Option<Tag>> {
    let prefix = format!("{}-v", component.name);
    let bootloader = matches!(
        component.role,
        Role::Part {
            file: "stage2-bootloader",
            ..
        }
    );
    let mut newest: Option<Tag> = None;
    for (tag, commit) in tags {
        let Some(text) = tag.strip_prefix(&prefix) else {
            continue;
        };
        let version = if bootloader {
            if let Ok(version) = semver::Version::parse(text) {
                vec![version.major, version.minor, version.patch]
            } else if let Ok(counter) = text.parse::<u16>() {
                let Some(version) = odyssey_version::legacy_bootloader_version(counter) else {
                    eros::bail!("unknown legacy bootloader release counter {counter} in tag {tag}");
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
    if let Role::Part {
        file: "net-core", ..
    } = component.role
    {
        let main_rs = cmd::root().join(component.dir).join("src/main.rs");
        let source = fs::read_to_string(&main_rs)
            .with_context(|| format!("could not read {}", main_rs.display()))?;
        let text = firmware::counter(&source)
            .with_context(|| format!("no release counter in {}", main_rs.display()))?;
        return Ok(parse_version(&text)
            .with_context(|| format!("{} has unreadable counter '{text}'", component.name))?);
    }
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

/// For each component, the table positions of what it ships inside. A part
/// naming no component maps past the table, which `Layout::new` rejects.
/// Desktop installs every firmware application from its own commit.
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
            Role::App(_) | Role::Dongle | Role::Marker => vec![position(DESKTOP)],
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

fn is_netcore(row: &Row) -> bool {
    matches!(
        row.component.role,
        Role::Part {
            file: "net-core",
            ..
        }
    )
}

fn bump(names: &[String]) -> eros::Result<()> {
    let plan = plan()?;
    let raise_these = match Plan::named(names)? {
        Some(named) => plan.rules.bump_only(&named),
        None => plan.rules.bump(),
    };
    let targets: Vec<&Row> = raise_these
        .as_slice()
        .iter()
        .map(|&index| &plan.rows[index])
        .collect();
    if targets.is_empty() {
        println!("Nothing to bump");
        return Ok(());
    }
    if targets.iter().any(|row| !is_netcore(row)) {
        cmd::output(cmd::at(".", "cargo").args(["release", "--version"]))
            .context("cargo-release is required; enter the default Nix development shell")?;
    }
    for row in targets {
        let next = raise(row)?;
        println!(
            "{}: {} -> {}",
            row.component.name,
            dotted(&row.source),
            dotted(&next)
        );
    }
    println!(
        "Review the patch in a pull request and squash merge it, then publish from the merged master commit."
    );
    Ok(())
}

fn raise(row: &Row) -> eros::Result<Vec<u64>> {
    let dir = cmd::root().join(row.component.dir);
    if !is_netcore(row) {
        cmd::run(
            cmd::at(".", "cargo")
                .args(["release", "version", "patch", "--manifest-path"])
                .arg(dir.join("Cargo.toml"))
                .args(["--package", &row.closure.package, "--config"])
                .arg(cmd::root().join("release.toml"))
                .args(["--isolated", "--execute", "--no-confirm"]),
        )?;
        return Ok(parse_version(&cmd::package_version(row.component.dir)?)
            .context("cargo-release produced an unsupported package version")?);
    }
    let mut next = row.source.clone();
    let maximum = u64::from(u16::MAX);
    let last = next
        .last_mut()
        .with_context(|| format!("{} has no version components", row.component.name))?;
    *last = last
        .checked_add(1)
        .filter(|next| *next <= maximum)
        .with_context(|| {
            format!(
                "{} release counter exhausted at {}",
                row.component.name,
                dotted(&row.source)
            )
        })?;
    let new = dotted(&next);
    edit(&dir.join("src/main.rs"), |text| raise_counter(text, &new))?;
    Ok(next)
}

fn edit(path: &Path, change: impl FnOnce(&str) -> Option<String>) -> eros::Result<()> {
    let text =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    let changed = change(&text)
        .with_context(|| format!("{} does not hold the version to raise", path.display()))?;
    fs::write(path, changed).with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

/// `source` with its release counter set to `release`. Only the layout rustfmt
/// gives the macro is rewritten. Any other layout is refused, no guessing.
fn raise_counter(source: &str, release: &str) -> Option<String> {
    let old = firmware::counter(source)?;
    let declared = source.rfind("macro_rules! release")?;
    let digits = declared + source[declared..].find(|c: char| c.is_ascii_digit())?;
    if !source[digits..].starts_with(&old) {
        return None;
    }
    let raised = format!(
        "{}{release}{}",
        &source[..digits],
        &source[digits + old.len()..]
    );
    (firmware::counter(&raised).as_deref() == Some(release)).then_some(raised)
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
    // Every part is tagged before any is waited on, so their workflows overlap.
    for row in &targets {
        if matches!(row.component.role, Role::Part { .. }) && !dry_run {
            push_tag(&tag_of(row), &head)?;
        }
    }
    for row in targets {
        release(row, &head, dry_run)?;
    }
    Ok(())
}

fn tag_of(row: &Row) -> String {
    format!("{}-v{}", row.component.name, dotted(&row.source))
}

fn release(row: &Row, head: &str, dry_run: bool) -> eros::Result<()> {
    let version = dotted(&row.source);
    let tag = tag_of(row);
    if dry_run {
        println!("would publish {tag} from {head}");
        return Ok(());
    }
    match row.component.role {
        Role::Workflow => {
            push_tag(&tag, head)?;
            println!("Pushed {tag}; its workflow builds and publishes it.");
        }
        Role::Part { .. } => wait_for_release(&tag)?,
        Role::Dongle | Role::Marker => {
            push_tag(&tag, head)?;
            wait_for_release(&tag)?;
        }
        Role::App(board) => publish_app(row, board, &tag, &version, head)?,
    }
    Ok(())
}

fn publish_app(
    row: &Row,
    board: AtsLite,
    tag: &str,
    version: &str,
    head: &str,
) -> eros::Result<()> {
    let device = row.component.name;
    firmware::run(board.cmd(Task::Build))?;
    // Stage1 and the network bootloader are not published separately, so the
    // factory image takes them from the local build. It is assembled from the
    // published stage2 and net core, so a hex left by the local build must not ship.
    let build = cmd::root().join(row.component.dir).join("build");
    for stale in ["merged.hex", "merged.trace"] {
        let path = build.join(stale);
        if path.is_file() {
            fs::remove_file(&path)
                .with_context(|| format!("could not remove {}", path.display()))?;
        }
    }
    firmware::run(board.cmd(Task::AssembleRelease))?;
    if !build.join("merged.hex").is_file() {
        eros::bail!("assemble-release did not write build/merged.hex from the published parts");
    }
    let title = format!("{device} v{version}");
    let notes = format!("{} application firmware {version}", board.product());
    let mut assets = vec!["build/app-a.bin", "build/app-b.bin", "build/merged.hex"];
    if matches!(board, AtsLite::Lite1) {
        assets.push("build/merged.trace");
    }
    cmd::run(
        cmd::at(row.component.dir, "gh")
            .args([
                "release", "create", tag, "--draft", "--target", head, "--title", &title,
                "--notes", &notes,
            ])
            .args(&assets)
            .arg(cmd::root().join("THIRD_PARTY_NOTICES.txt")),
    )?;
    cmd::run(cmd::at(".", "gh").args(["release", "edit", tag, "--draft=false"]))?;
    println!("Published {tag}");
    Ok(())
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

/// Blocks until the tag's workflow has published its release, or has failed.
fn wait_for_release(tag: &str) -> eros::Result<()> {
    const FAILED_RUNS: &str = r#".[] | select(.status == "completed" and .conclusion != "success" and .conclusion != "skipped") | .url"#;
    eprintln!("Waiting for the {tag} workflow to publish");
    let started = Instant::now();
    while started.elapsed() < RELEASE_TIMEOUT {
        std::thread::sleep(RELEASE_POLL);
        let draft = quiet(
            "gh",
            &[
                "release", "view", tag, "--json", "isDraft", "--jq", ".isDraft",
            ],
        );
        if draft.as_deref() == Some("false") {
            println!("Published {tag}");
            return Ok(());
        }
        let failed = quiet(
            "gh",
            &[
                "run",
                "list",
                "--branch",
                tag,
                "--json",
                "status,conclusion,url",
                "--jq",
                FAILED_RUNS,
            ],
        );
        if let Some(run) = failed.filter(|run| !run.is_empty()) {
            eros::bail!("the workflow for {tag} failed: {run}");
        }
    }
    eros::bail!(
        "no {tag} release after {} minutes",
        RELEASE_TIMEOUT.as_secs() / 60
    )
}

#[cfg(test)]
mod tests {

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
        assert_eq!(newest_tag(&tags, netcore).unwrap().unwrap().version, [2]);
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
    fn raising_a_counter_rewrites_only_the_last_declaration() {
        let source = "const PORT: u16 = 9;\nmacro_rules! release {\n    () => {\n        9\n    };\n}\nconst X: u8 = 9;\n";
        let raised = raise_counter(source, "10").unwrap();
        assert_eq!(
            raised,
            "const PORT: u16 = 9;\nmacro_rules! release {\n    () => {\n        10\n    };\n}\nconst X: u8 = 9;\n"
        );
        assert_eq!(raise_counter("fn main() {}", "2"), None);
        assert_eq!(
            raise_counter("macro_rules!release{()=>{4};}", "5"),
            None,
            "a layout rustfmt does not produce is refused"
        );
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
    fn the_component_table_is_one_the_proofs_cover() {
        layout().expect("every part is listed before a non-manual application");
    }

    #[test]
    fn a_firmware_release_needs_a_desktop_release_to_reach_users() {
        let desktop = Plan::index(DESKTOP).unwrap();
        for firmware in [
            "atslite1",
            "legacy-atslite1-netcore",
            "dongle",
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
