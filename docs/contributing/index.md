# Contributing

Documentation for people working on the Odyssey repositories: how the system
fits together, how to build and test it, and how releases are made.

- How tracking works inside the hub is documented in the private odyssey-cv
  repository, alongside the tracking code.
- [Report streaming](report-streaming.md) describes compact reports, USB and BLE
  packing, measurement time, protocol versions and update compatibility.

## Developer tools

The repository's `flake.lock` pins Nixpkgs, drowse and the Rust overlay. Enter the
default environment with `nix develop`; `direnv` users can run `direnv allow`
instead. No sibling Nix checkout is needed. `nix-shell` remains available through
the locked flake-compat entry point.

```sh
nix develop
cargo build --locked --offline --package odyssey-desktop
nix build .#host
nix build .#xtask
nix build .#checks.x86_64-linux.tracking-tests
```

Host and repository-tool builds use drowse to generate a crate2nix build graph
inside a dynamic derivation. Each crate is cached separately; generated Nix files
stay in the store. Enable `ca-derivations`, `dynamic-derivations` and `recursive-nix`
in Nix, and include `recursive-nix` in the builder's system features.
Nix fetches pinned sources before sandboxed builds run offline. Host builds need
access to the private `odyssey-cv` revision in `flake.lock`; its revision must
match `Cargo.lock`. Public SDK and firmware workspaces do not need that source.
SDK builds use the standard Nix Rust hooks with Zig, xwin and maturin for their
published platform ABIs. Firmware builds use separately cached `core`,
`compiler_builtins` and `alloc` derivations instead of rebuilding the sysroot with
each application.

Specialized environments are `nix develop .#sdk`, `.#firmware` and `.#tracking`.
Firmware artifacts and SDK platform outputs are listed by `nix flake show`.
Release workflows consume those outputs; Windows WiX assembly and macOS builds
still need their respective operating systems.

`nix fmt` formats the repository with [treefmt-nix](https://github.com/numtide/treefmt-nix),
configured in `treefmt.nix`: rustfmt on the pinned nightly (options in
`rustfmt.toml`), nixfmt, ruff and shfmt. The `rustfmt` check runs
`nix build .#checks.x86_64-linux.format` and fails on any tracked file a formatter
would change. Add a formatter in `treefmt.nix`, not as a separate CI step.

Every tracked Python script is type-checked with `mypy --strict` (`mypy.ini`), so a
missing annotation fails the `python-types` check. Run it with
`nix build .#checks.x86_64-linux.python-types`.

The default shell includes `cargo-release` for package-version and dependency
updates. Release patches and generated firmware manifests go through pull
requests: review, passing `host`, `rustfmt` and `tracking` checks, then squash
merge. `master` refuses direct pushes, force pushes and deletion, with no
bypass actors. Zero required approvals lets maintainers merge their own PRs
after reviewing the patch. Pull requests merge through the merge queue, which
squashes each one onto the current `master` and reruns the required checks on that
result. A pull request therefore does not need updating after another one merges.
Publish only from the merged `master` commit; a pre-squash PR head is not a
release commit. See [firmware releases](../../firmware/manifests/README.md).

Host, format, tracking, FFI and UniFFI checks run only for suites a change can
affect. `.github/actions/impact` compares a pull request or merge group with its
base and selects suites from each crate's Cargo path-dependency closure plus
listed non-Cargo inputs, such as firmware manifests, Nix files and the
toolchain pin. Pushes to master, scheduled runs, manual runs on master and any
selector failure run every suite. A skipped suite reports success, so required
checks never wait: `host`, `rustfmt`, `tracking`, `FFI CI result` and
`UniFFI CI result`. Each of those workflows triggers on `merge_group`, and a new
required check must too, or queued merges wait until the queue times out.

Vision-tool simulation attaches to `odyssey_sim::UNIT_UUID`; USB presence and
reconnect generation come from that unit's snapshot, not global simulator state.
The PAG exposure simulation uses only in-frame spots, capped at the chip's
16 report slots; off-screen lights cannot drive its exposure controller.
Check Host CI's optional simulator features, including simulator-control test targets:

```sh
cargo check --locked --offline -p odyssey-vision-tool --features sim --all-targets
cargo clippy --locked --offline -p odyssey-desktop --features sim --bin odyssey-sim-control --tests
```

### Rust lint and API policy

Run the pinned toolchain's checks from the repository root:

```sh
cargo --offline lint
nix build .#checks.x86_64-linux.xtask-lint
nix build .#checks.x86_64-linux.sdk-ffi-lint .#checks.x86_64-linux.sdk-uniffi-lint
```

`--offline` precedes `lint`: arguments after that alias reach Clippy's compiler
flags, not Cargo. Host, xtask and native SDK Clippy checks fail on warnings in CI.
Excluded SDK and firmware packages carry their own lint tables; root workspace
inheritance does not cross those boundaries.

The policy follows Microsoft's
[static-verification recommendations](https://microsoft.github.io/rust-guidelines/guidelines/universal/#M-STATIC-VERIFICATION)
and applicable [Google Rust guidance](https://google.github.io/styleguide/rustguide.html).
Pedantic checks and selected restriction/nursery checks are enabled; entire
restriction/nursery groups are not. Numeric casts, mathematical names, protocol
flag structs, line counts, configurable hashers and blanket `must_use` suggestions
have explicit exceptions. Crates.io metadata and duplicate transitive dependency
versions do not gate these bundled applications and SDKs. Chrome/Fuchsia-specific
layout, runtime and tooling rules do not apply.

Cargo's `unused_dependencies` and `unused_workspace_dependencies` are errors,
including during Clippy. They inspect selected packages and target configurations;
`dev-dependencies` are not covered by Cargo's unused-dependency lint. Use the pinned
toolchain rather than adding the obsolete `-Zcargo-lints` flag.

API availability uses `Since` rustdoc metadata:
published SDK APIs name their SDK release; internal Rust APIs name the first
Desktop release containing them, never an unpublished `0.0.0` crate version.
Items present in the earliest available tagged release identify that evidence
limit; current-only items say `Unreleased`. Check symbol history across file
moves rather than dating APIs from their current path.

Keep availability metadata on the item's declaration, not on `pub use`:
rustdoc merges re-export comments into the item and can repeat them during
inlining. A grouped re-export's comment applies to every exported item.
When a re-export path has a later introduction date, label that path explicitly
rather than adding another unqualified `Since`. The Rust API docs workflow checks
rendered documentation blocks for repeated availability metadata.
Fields and variants inherit their containing type's availability; repeat metadata
only when their introduction date differs.

Protocol variants also record a `Wire baseline`: the protocol counter in their
first tagged Desktop snapshot, not a minimum-support guarantee. Explicit minimum
device, mux and dongle-control contracts remain documented where established.
Rust API availability and peer wire compatibility are separate axes; comments
never replace negotiation gates or change encoding. Old independent endpoint
counters were reset during version unification and are not comparable.

Postcard compatibility is checked with `postcard-schema-ng` against
`crates/odyssey-protocol/tests/fixtures/postcard-compatibility.json`. This baseline
records the established wire contract at gate introduction, not schemas recovered
from every historical firmware image. Existing variant slots, field order, payload
types and bounds stay fixed; enums may append variants, including nested enums.
Transmission of appended variants requires a compatibility policy: peer-version or
capability gates, or the release-level minimum Desktop contract described in
[report streaming](report-streaming.md#compatibility-and-updates).
CBOR and packed legacy codecs retain their separate frozen-wire tests and proofs.

```sh
nix build .#checks.x86_64-linux.postcard-compatibility
cargo nextest run --offline -p odyssey-protocol --features schema --test postcard_compatibility
UPDATE_POSTCARD_COMPATIBILITY=1 cargo nextest run --offline -p odyssey-protocol --features schema --test postcard_compatibility
```

Rust tests remain ordinary `#[test]` functions. `cargo nextest run` runs unit and
integration tests; nextest does not run doctests, so use `cargo test --doc` for
doctests. The last command explicitly updates the baseline for a published
contract; it is disabled in CI. Do not refresh it to hide an incompatible change.
Schema derives follow Serde conversion types, transparent wrappers and byte-array
encoding. Nalgebra field overrides describe its actual tuple encoding. Unsupported
Serde layout overrides fail schema compilation rather than silently using Rust
layout. Host CI checks host and firmware feature configurations. Firmware omits
unused device-to-host decoders by rejecting payloads while retaining enum slots;
never use `serde(skip)` or `skip_deserializing` to retire a published wire variant.
The same Nix check runs schema-enabled host Clippy with warnings treated as errors.

The macro documentation links to the executable `Version` example in
`crates/odyssey-protocol/tests/protocol_type.rs`. Nextest runs its layout test
in every feature configuration. Serde and minicbor enable their corresponding
encoding tests, which pin the bytes at integer encoding boundaries. The
postcard compatibility check runs these integration tests with both codecs
enabled for host and device configurations.

Pull requests and merge groups select this check from protocol crate dependencies,
schema fixtures, and shared Cargo, Nix and check configuration. Unrelated host-only
changes skip it. Main-branch pushes, events without a comparison base, and selector
failures still run every suite.

### Binary cache

`https://cache.odysseyarm.com` (Cloudflare R2) is the project's public Nix
binary cache. CI trusts `odysseyarm-1` and the dedicated
`odysseyarm-workstation-1` signer (`.github/actions/setup-nix`). Host CI builds
the host graph (`.#host`) and xtask through `.github/actions/push-cache/build.sh`.
The graph is uploaded before tests and lint, so a later failure does not discard
cache warming. Independent build/test/lint targets share one Nix invocation;
Nix schedules them within the runner's `max-jobs` and `cores` limits.
Host and tracking tests compile per crate through drowse and run under nextest
from its prebuilt-binary metadata. Their selected workspace features are resolved
together before compilation, so a feature enabled by one member also applies
to the dependencies it shares with another. Integration tests keep the
`required-features` restrictions in their Cargo manifests. Local `cargo nextest`
commands use the same test functions and `.config/nextest.toml`.
`nix/nextest.nix` adapts the runner and shared feature-resolution code from
[Dassie](https://github.com/justmoon/dassie/blob/a413f7d8f19c81f5428c8390b872a7a81b441690/nix/rust/default.nix).
Its Apache-2.0 license is in `LICENSES/dassie-Apache-2.0.txt`.
Clippy and the other Cargo-driven checks use standard Nix Rust setup hooks.
Successful proof results are uploaded separately. Public uploads require a
`push` or manual run on `main` or `master` in `odysseyarm/odyssey`.
Firmware release workflows push firmware derivations, checks and packaging
closures; FFI and UniFFI workflows
push SDK derivations and checks on trusted runs. Desktop releases push
`desktop-nixos`.

Public builds upload full Nix build closures, including build-time dependency
outputs. `odyssey-cv` is a real source dependency, not a stub or overlay.
Public build closures containing its locked source are rejected. Microsoft
Windows SDK, CRT and `fxc` inputs and their runtime dependents are withheld
from public uploads. Workflows select `.#host` and `.#tracking` with
`private-builds`; their build closures go only to private bucket
`odyssey-cache-private` (signer `odysseyarm-private-1`). The tracking graph selects
the hub server without compiling desktop Rust dependencies.
SDK public closures still withhold Microsoft inputs under this policy.
`public-builds` remains for public outputs such as `.#xtask`. Finished approved
outputs, such as `desktop-nixos`, use `paths`. Their runtime closures must exclude
private source references; review also checks for source embedded without one.

Same-repository pull requests, except Dependabot runs, publish host and tracking
build graphs privately after compilation, before tests. This trusts people
who can push repository branches as private-cache publishers. Fork pull requests
receive no upload credentials. PR jobs never receive public-cache write keys.
Host and Tracking Regression workflows cancel superseded PR runs.

Public uploads need `NIX_SIGNING_KEY`, `R2_ACCESS_KEY_ID` and
`R2_SECRET_ACCESS_KEY`. Private-only uploads need only `PRIVATE_CACHE_SIGNING_KEY`,
`PRIVATE_CACHE_ACCESS_KEY_ID` and `PRIVATE_CACHE_SECRET_ACCESS_KEY`. Explicit
`private-builds` uploads fail without those credentials. Automatically withheld
Microsoft inputs can remain local when no private upload is requested.
Jobs with private-cache read keys can consume that cache. Do not put private
sources or compiled artifacts in GitHub's built-in Actions cache: fork PRs can
restore base-branch caches.

Check store selection, queue recovery and real local pushes:

```sh
nix shell --inputs-from . nixpkgs#python3 nixpkgs#jq nixpkgs#jujutsu --command bash .github/actions/push-cache/test.sh
```

Builds on a trusted workstation can populate the same caches. `publicCache` in
`nix/default.nix` lists approved publications: `closures` (firmware, SDK and
xtask) include build dependencies; `private-closures` (host and tracking
graphs) go only to the private cache; `outputs` (proof results and
`desktop-nixos`) include only their runtime closure. Private uploads require
`PRIVATE_SIGNING_KEY`, `PRIVATE_ACCESS_KEY_ID` and `PRIVATE_SECRET_ACCESS_KEY`
in the uploader environment. The local queue leaves private paths pending when
no private signing key is configured. From
the repository root:

```sh
bash .github/actions/push-cache/local.sh            # upload what is built
bash .github/actions/push-cache/local.sh --dry-run  # list the store paths
```

Approvals persist in `${XDG_STATE_HOME:-$HOME/.local/state}/odyssey-cache`.
Changing checkout does not replace earlier approvals. Completed builds are
recorded separately by derivation and output path; records do not grant upload
permission. Unknown builds stay local until an exact revision approves them.
Only valid, already-built outputs enter the upload queue. Never-built outputs
are skipped. A recorded completed output that was collected before queuing
instead blocks upload and requires rebuilding; the uploader builds nothing.

```sh
bash .github/actions/push-cache/local.sh --register "git+file://$(jj git root)?rev=COMMIT"
bash .github/actions/push-cache/local.sh --flush
bash .github/actions/push-cache/local.sh --push --bookmark BRANCH
```

The push entrypoint asks `jj git push --dry-run` what would move. For each distinct
target revision, it builds the host graph and xtask through the same
`build.sh` entrypoint as CI, then builds `host-lint`. It
registers every outgoing revision, verifies that the push plan has not
changed, pushes, then flushes pending uploads. A build or lint failure blocks
the push. An upload failure does not: the outputs stay queued for the next
flush.

Use the repository's `jj push` alias to invoke this entrypoint. Direct
`jj git push` bypasses it. The alias is a local convenience, not an enforcement
boundary; CI remains authoritative. The uploader never builds missing outputs.
Commit first so that local builds and approvals refer to the outgoing revision.
Other firmware and SDK outputs must be built explicitly before pushing.

The workstation dispatcher uses the push implementation in the registered
Odyssey checkout while preserving the caller's workspace. Relative revision
selectors such as `@` refer to that workspace. Immutable Nix builds use
`jj git root` to locate the shared Git repository, so linked workspaces do not
need their own `.git` directory. Background uploads remain anchored to the
registered checkout.

The queue uses SQLite transactions and GC roots for pending outputs and
approved build closures, public or private. Failed uploads keep those roots;
successful uploads acknowledge the batch and release them. Without a private
signing key, private builds stay pending and rooted while public uploads proceed.
`--flush` needs no working-tree evaluation, so retry remains possible after
changing checkout.

It needs Nix, jj, Bash, Python 3.11+ and jq,
`NIX_SIGNING_KEY_FILE` naming a dedicated signing key whose public key is in
CI's trusted keys, and bucket-scoped Cloudflare R2 credentials in the
S3-compatible AWS form (`AWS_PROFILE` or
`AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`). Keep both secrets outside the
repository with mode `600`.

Content-addressed outputs also need signed realisation records. Configure the
daemon's `secret-key-files` with the signing-key file before building.
`nix store sign` signs output paths but does not sign these records. Upload build
installables with `nix copy`, rather than only their resolved store paths, to
publish the records under the cache's `build-trace-v2/` prefix. That layout comes
from Nix 2.35, so the workstation and CI must run the same Nix release.

For automatic uploads, configure nix-daemon's `post-build-hook` to write
`DRV_PATH` and `OUT_PATHS` as atomic records under a root-owned persistent
`/var/lib/nix-post-build/events` directory. The hook must never upload, run
checkout code, access credentials or fail the build. A user path unit watches
that directory; a user service settles build bursts, runs the uploader, and
repeats if more builds finished during upload. Start it at login as well, and
retry failures with backoff (30 seconds up to 15 minutes on this workstation).
Root permissions and credentials stay separate.

Before signing, the guard refuses any public selection whose closure contains
the revision-bound private source path, an explicit private build or a path
that depends on one. File contents are not inspected: private source copied
into an output without a store reference, and compiled private code, are
caught only by review, so review every new output family before approving
it. Compiled private code in the approved stripped desktop binary is
intentional.

Crate cache keys include the crate's sources, resolved features, dependencies,
toolchain and target. Graph generation can rerun after a workspace change while
unchanged crate outputs remain reusable. Cargo-native SDK builds and checks take
the filtered source tree and cache complete results rather than sharing compiled
Cargo artifacts. Firmware images also embed the Git revision, so they match CI
only when built from a clean committed tree. Build after committing if CI should
reuse the result.

A trusted Nix signer can attest any store output, not just proofs. Protect its
private key accordingly; mathematical purity does not authenticate a builder.

### Desktop release types

Desktop publishes Stable from `odyssey-desktop-vX.Y.Z` tags. A push to `master`
that changes Desktop inputs (see `paths` in `desktop-release.yml`) publishes
Nightly; `workflow_dispatch` on `master` publishes one on demand. Nightly is a
single rolling prerelease tagged `odyssey-desktop-nightly`: each build replaces
the previous one. Builds run one at a time, and while one runs only the newest
waiting push is kept. Nightly versions use the next patch and include the
commit's UTC timestamp plus its hash, such as
`0.7.6-nightly.20260619.t020000.gabcdef`, so rebuilding a commit reproduces its
version. Desktop has no self-updater; users choose releases and install them
manually.

For lab-only verification, dispatch with `publish_release=false`; build,
installer and GUI checks still run, but no GitHub release or website is published.
A dispatch from any branch other than `master` never publishes.

The app reports full SemVer. Windows Installer accepts only three numeric
version fields, so MSI upgrade checks use the numeric `X.Y.Z` core; firmware
compatibility checks compare full SemVer, keeping a Nightly below matching
Stable floor.

### Windows desktop smoke

`desktop-release.yml` runs hosted Windows MSI install/uninstall checks, then a
hosted waiting job. The public repository has no registered lab runners. The
waiting job accepts only the host broker's commit status for that exact workflow
run and attempt, so a rerun cannot reuse an earlier success.

Private `odysseyarm/odyssey-lab` owns the lab workflows. Its hosted guard
validates the source run, the successful build and installer jobs, and the
immutable artifact metadata. The host broker independently checks permissions
and approval, downloads the exact artifact, verifies its REST SHA256 digest and
extracts it safely. A read-only ISO supplies the package, the exact-source
launcher and a single-run JIT runner configuration; the guest never receives a
reusable registration token or personal access token.

Windows needs an unlocked `odyssey-lab` desktop and healthy AMD hardware
rendering. The separate `desktop-windows-gui` package holds an instrumented app
and the Rust test executable; the launcher verifies both SHA256 hashes. Shipping
online and full binaries do not enable automation. The same `gpui-goo` scenario
drives native widgets locally and in QEMU, with no OCR or coordinate matching.
The private control run uploads PNGs, widget snapshots and logs (including
failure evidence) as `windows-gui-evidence-<run>-<attempt>`. The public waiting
job links that run, and organization members can download the evidence there.
Screenshots are not pixel baselines. Hosted MSI checks and simulator GUI checks
make no USB, BLE or DFU claims.

From repository root, run either smoke locally:

```powershell
./.github/scripts/windows-installer-smoke.ps1 -InstallerPath C:\path\Odyssey.msi
./.github/scripts/windows-desktop-smoke.ps1 -PackagePath C:\path\windows-gui-package -OutputDirectory C:\path\evidence -RequireHardwareGpu
```

Build the Windows GUI package on Linux with
`nix build .#desktop-windows-gui`; copy its complete output to the Windows lab.
CI orchestrates lab runs; QEMU supplies interactive Windows and passed-through
Radeon GPU. Physical HITL needs separately enrolled devices and exclusive
ownership; simulator smoke does not substitute for hardware checks.

#### Lab admission and hardware coverage

Maintainer-authenticated pushes may run on an isolated Windows GUI worker.
Other sources require maintainer approval tied to the exact source run attempt
and immutable build artifact; changed attempts or artifacts need new approval.
Fork CI runs on GitHub-hosted runners, not directly on lab machines.

GUI evidence includes screenshots, semantic widget snapshots and application
logs. This workflow does not establish physical USB, Bluetooth or DFU coverage:
those checks require separately enrolled hardware and exclusive device leases.
Missing hardware must fail a requested hardware check.

Operator provisioning, access, maintenance and recovery procedures belong in
the private infrastructure repository, not this contributor guide.

### NixOS package

Users can select a binary channel without access to private source repositories:

```nix
inputs.odyssey.url = "github:odysseyarm/odyssey-nix";

# In a NixOS module receiving inputs and pkgs:
environment.systemPackages = [
  inputs.odyssey.packages.${pkgs.system}.stable
  # Select .nightly instead for the rolling prerelease.
];
```

The public flake supports `x86_64-linux` and wraps prebuilt AppImages as unfree
packages. `flake.lock` pins the selected channel until `nix flake update` advances
it. Release publication preserves digest-addressed downloads, so old lockfiles
remain usable after the rolling GitHub release changes. Channel pins update only
after the build, installer, and Windows GUI gates succeed.

The `odysseyarm/odyssey-nix` repository owns the flake and its public nixpkgs
lockfile. Release CI updates only `channels.json`, using that repository's
write deploy key stored as the source repository's `NIX_PUBLISH_KEY` secret.

Dependency lockfiles are addressed by their contents, not the enclosing source
tree. Windows and AppImage dependency layers also exclude the embedded build
version, so source-only changes can reuse dependencies. Manifests, toolchains,
features and build flags still affect the cache key.
Approved finished outputs are cached separately from their private build
closures; AppImages are unpacked for the source-leak scan.
A changed commit still recompiles the application. An identical derivation can
be substituted from cache; a cache miss builds normally.

For direct installation of the native NixOS store output, the existing release
asset and cache remain available:

Desktop releases attach the pushed store path as
`odyssey-desktop-nixos-store-path.txt`.

To install it, add the cache to your NixOS configuration:

```nix
nix.settings.substituters = [ "https://cache.odysseyarm.com" ];
nix.settings.trusted-public-keys = [
  "odysseyarm-1:pQObqsDwZYUoo1CsL/NGvRPF+aAfKtDyZALe7CVyuI0="
];
```

then fetch the path named by the release and install it:

```sh
release=odyssey-desktop-v0.7.5  # or odyssey-desktop-nightly; the release must include this asset
store_path=$(curl -fsSL "https://github.com/odysseyarm/odyssey/releases/download/$release/odyssey-desktop-nixos-store-path.txt")
nix copy --from https://cache.odysseyarm.com "$store_path"
nix profile install "$store_path"
```

Releases before this asset existed (0.7.4 and earlier) are not in the cache.

Run the pinned Dioxus CLI with `cargo bin dx` inside the project's development
shell; no global installation is needed. Its Subsecond tooling supports Rust
hot patching independently of Dioxus UI. The registry entry alone does not enable
GPUI's `hot-reload` feature.

## Desktop setup workspace

Setup shares the selected display and tracker with calibration and zeroing.
Calibration runs inside the main window; its measurement pattern opens on the
selected display. Leaving an unfinished calibration asks before discarding it.
Pairing returns to Setup when opened there. Device details own firmware progress,
acknowledged results and advanced sensor controls.

GPUI identifies displays by logical bounds without names. Workspace lookup
normalizes legacy named assignments in memory, keeping their bounds and leaving
files untouched. Current unnamed assignments take precedence; conflicting legacy
assignments stay unknown. Missing wizard metadata does not invalidate saved
calibration files.

Calibration entry defers the main-window update until its click callback returns.
Verify entry through the Calibrate screen button, not only the startup command:
updating the current window from its own callback is rejected by GPUI.

Zeroing keeps the target at the display center. Select a tracker, aim at the
target, press Z, verify the live crosshair, then Save zero. Shot capture and delay
controls live under Advanced. Applied and saved alignment are separate states;
leaving with an unsaved or unknown result requires confirmation. Save zero stores
the alignment in Odyssey for that tracker, not in tracker flash.

Accessories separates **Odyssey** boards from **Third-party** accessories and
always lists supported models: Marker Control Board, DryFireMag and MantisX.
Register a nearby marker board, then assign **Screen 1–6**; multiple boards may
share a screen. Unassigned boards receive no automatic illumination demand.
Third-party accessories retain tracker assignment instead of screen assignment.
Each accessory also has a radio: the system Bluetooth radio (default), a Linux
adapter, or an Odyssey USB dongle. Odyssey shows live and pending links per radio
and reports capacity only where a dongle states it; native capacity is unknown.
A fixed radio that is unplugged keeps its assignments and never falls back to
another radio. Enrolling a marker board needs its physical pairing window.

Nearby shows each Bluetooth address once, with a selector for the radios that
detected it. Radio cards wrap horizontally; **Details** expands each card
independently without hiding capacity or availability warnings.

Discoverable marker boards are not necessarily pairable. Release the power
button after boot, then hold it for **3 seconds** and wait for **Pairing window
open** with its countdown. Enrollment stays disabled for closed, expired or
unknown windows on the selected radio. Unknown status needs updated marker
firmware and, for Odyssey dongles, firmware **0.1.12+**. Only the selected
accessory shows enrollment progress; changing its radio does not change saved
ownership until enrollment succeeds.

A short press of the board's button cycles its mode Auto → On → Off, which can
leave markers lit while the row says Idle. **Reset to Auto** on a saved marker
row connects briefly on the board's saved radio, writes Mode = Auto with an
acknowledged GATT write and disconnects; the hub keeps no standing connection.
Dongles need firmware **0.1.13+** (mux protocol 0.4.0); older dongles report an
update-required error instead of sending the command.

The desktop's background event stream is passive. Zeroing owns a separate active
subscription for the selected display's saved, valid screen calibration. Changing
screens drops that subscription, clears tracking history and requests the new
screen; leaving Zero drops its request. Zero ignores tracking samples from other
screens. Independent client subscriptions keep their requested screens active
until their streams close. See [marker firmware behavior and BLE security limits](https://github.com/odysseyarm/odyssey/blob/master/firmware/README.md#marker-control-board).

## Existing notes

These still live next to the code they describe:

- [Tracking regression tests](https://github.com/odysseyarm/odyssey/blob/master/TRACKING_REGRESSION.md)
- [Odyssey Desktop offline mode](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-desktop/OFFLINE.md)
- [Autocalibration markers](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-autocalib/MARKERS.md)
  and [calibration board](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-autocalib/tools/BOARD.md)

## Screen calibration

Calibration saves belong to the wizard task, not the confirmation UI. Confirming
replacement removes that UI before persistence completes. Keep the accepted
result and screen ID fixed for the duration of the save; Back and Escape must
not reset it. A failed write must leave the review available for retry.

The headless save regression uses isolated simulator storage and covers
replacement, remembered display settings and preservation after invalid input:

```sh
cargo nextest run -p odyssey-desktop --features sim \
  -E 'test(saving_replaces_a_screen_and_a_rejected_calibration_keeps_it)'
```

Use a native display or Xvfb; ensure no other Odyssey hub is running. The test
starts an owned desktop with `--sim --no-discovery --temp-config calibrate --demo --diagonal 55`,
using isolated settings, `HOME` and runtime directories plus a random loopback
secret. It scrolls the calibration page, edits real screen-size text, checks
dialog Escape/Close behavior and visits sidebar Settings, Devices and Home.
Artifacts go under `target/gui-smoke/<PID-nonce>/`: calibration and dialog
screenshots, each destination page with its widget snapshot, and app logs.
`ODYSSEY_GUI_EXECUTABLE` selects a separately packaged instrumented app;
`ODYSSEY_GUI_ARTIFACTS` changes the artifact root. On failure, the test attempts
to capture `failure.png` and `failure.json` while automation remains connected.
Windows release workflow runs this scenario in the lab as a release gate.

Screenshots are manual review artifacts, not pixel baselines. Open them for
first-run review, intentional layout changes, or failures; passing behavior
assertions do not establish visual correctness.

```sh
cargo nextest run --offline --locked -p odyssey-desktop \
  --features ui-automation,sim --test gui_smoke --profile gui --run-ignored only
```

Calibration text beside icons needs `flex_1().min_w_0()` on the text column
and `flex_shrink_0()` on the icon wrapper so paragraphs wrap within the card.
Check “How big is the screen?” at 600px and 760px window widths, including
the missing-display-size advice, setup hint and tape/card measurement prompt.

Size inputs synchronize from the wizard only when its value changes. Rendering
must not overwrite an input edit before its queued change event reaches the model.
CLI calibration initialization runs on the foreground executor, outside platform
callbacks that may hold an X11 display borrow.

## USB device console

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices
```

The console shows the physical ports of one selected hub. Details for the
selected port include colored Unicode illustrations for supported Odyssey
products, bootloaders and Nordic DKs/J-Link probes. Inventory refreshes every
two seconds. USB descriptors that only say `J-Link` cannot identify the attached
board; those stay generic rather than guessing a DK model. Enumeration does
not attach a debugger. Reading Yepkit YKUSH3 power status briefly claims its
dedicated HID controller interface.

After a product enumerates once, its label and USB location are remembered in
`$XDG_STATE_HOME/odyssey-cli/device-positions.json`, defaulting to
`~/.local/state/odyssey-cli/device-positions.json`. No state is saved in the repo.
Missing devices are labeled “Last seen” on their corresponding controllable
ports: off and unplugged are indistinguishable.
A different enumerated device at that location replaces the old label; moving a
device with a reported serial moves its remembered position. Recheck physical
connections after moving hubs or rebooting; remembered positions are not proof
that the same device is still attached. Removing the file clears remembered labels.

Use Up/Down to select a physical port. Use `[` or Left for the previous hub,
and `]`, Right or Tab for the next hub. Hub selection wraps between individual
hubs; there is no aggregate view or shared port numbering. Press `r` to refresh
or `q` to quit. If the selected hub disconnects, selection does not silently
move to another hub. Choose another hub explicitly before controlling it.

The right pane shows every connected YKUSH3, labeled with its serial and USB
location. The selected board's label is bold and underlined. The diagrams
follow the [vendor's top view](https://www.yepkit.com/uploads/images/cce26_YKUSH3_top.png):
the host connector is at the lower left, and the sockets on the right are numbered
3, 2 and 1 from top to bottom. The selected socket has a `>` marker and reversed
styling. Socket labels show `ON`, `OFF` or `?` for an unknown state. Stale
inventories are marked and show unknown states. Compact diagrams accommodate
short terminals; a resize notice appears if all boards cannot fit.

Linux power controls use the
[Yepkit YKUSH3 HID protocol](https://github.com/Yepkit/ykush/tree/b402f5a8a54ecc7c1dc44b8970610d4b3c03b36d/src/ykush3)
directly through the existing USB library, or `uhubctl` on PATH for other hubs.
Each YKUSH3 is identified by its USB serial, including when several are attached.
Only its three downstream ports are exposed; internal controller ports are not
power targets. Missing or duplicate serials and unreadable power states do not
grant control.

Both backends require USB permissions for their controllers. Configure these
through the host's declarative configuration; the console never invokes sudo or
changes permissions. For YKUSH3, grant the existing `usbpower` group access to USB
devices with VID `04d8` and PID `f11b`, not to every HID or USB device.
If hub access was granted through the `usbpower` group after login, run
`newgrp usbpower` before launching the console to use the new group membership.

Only independently switchable ports reported by the hub are offered, including
empty and powered-off ports. Select a port and press `o` for on or `f` for off,
then confirm its controller identity and physical port
with `y`. YKUSH3 commands target that exact serial and physical port. Press `q`
to quit; other keys cancel. Controls require the physical port to be currently
discovered as independently switchable; cached positions alone never grant
control. Historical labels receive an extra confirmation warning.

Press `O` for All On or `F` for All Off on the selected YKUSH3 board. It receives
one native all-port command, followed by status readback for all three physical
ports. These controls do not offer software bulk switching on other hub types.
Empty lists and stale or unknown target states block the request. The
confirmation lists every targeted controller identity and its physical ports.
Use Up/Down to review the targets, `y` to confirm, `q` to quit, or another key
to cancel. The complete target set is revalidated before the change. A failure
may already have changed all three ports; changes are not automatically rolled
back. The result reports verified switch states. This controls downstream
ports, not power to the hub controller itself.

Press `A` to turn all connected YKUSH3 hubs on, or `X` to turn them all off.
These global actions ignore the selected hub but use the same confirmation
and preflight checks. Each board receives one native command. Changes across
boards are sequential, not atomic. A failure stops the remaining boards and
does not roll back earlier changes. An unknown state on any targeted board
blocks the entire request.

A script can switch one YKUSH3 port without the console:

```sh
cargo run --release --offline --locked -p odyssey-cli -- devices power --ykush <serial> --port <1-3> on|off
```

The command scans the USB devices, finds the board by serial, and uses the same
topology recheck and state readback as the console. It does not ask for
confirmation, and it exits with an error if the board or port is not found or
the state read back differs from the request. It switches the YKUSH3 directly
and works without `uhubctl` installed.

`uhubctl` also switches the matching USB2/USB3 companion for that physical port;
switching only one logical hub can leave USB power on
([upstream explanation](https://github.com/mvp/uhubctl#usb-30-duality-note)).
Topology is rechecked before changing power. Never cut power during writes or
flashing: downstream hubs can disconnect several devices, and externally
powered or battery-powered devices may remain on. Reported USB power state is
not a voltage measurement. The `devices` console runs on Linux only; on other
platforms it exits with an error.
