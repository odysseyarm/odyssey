# The host workspace builds crate by crate

**Areas:** [Engineering](../engineering.md#builds)

## Facts

- With Crane, the host dependencies were one derivation keyed by every manifest and lockfile it could read. A change to a firmware manifest invalidated it, and CI rebuilt the whole layer in 24 minutes, measured on a hosted runner.
- crate2nix describes a workspace as one `buildRustCrate` derivation per crate, from Cargo's own resolution of `Cargo.lock`, features, and targets.
- drowse runs crate2nix inside a build and builds the result through dynamic derivations, so the generated expression is neither checked in nor imported during evaluation.
- Zig, xwin, and maturin run Cargo themselves. They determine the minimum glibc versions, the wheel tags, and the MSVC binaries of the published SDK and desktop artifacts.
- Firmware needs `core`, `compiler_builtins`, and `alloc` built for its targets with its own flags.

## Decision

- **The host applications, the tracking regression runner, and xtask build one crate per derivation,** through drowse and crate2nix (`nix/drowse.nix`, `nix/host.nix`). An edit rebuilds the edited crate and the crates that depend on it.
- **The SDK and the desktop packages build with Cargo** under the standard Nix Rust hooks, so the tools that shape the published artifacts keep running the build.
- **Firmware builds with Cargo against a sysroot built once** per target and flag set (`nix/sysroot.nix`), in place of `-Z build-std`.

## Accepted

- **Three experimental Nix features are required:** content-addressed derivations, dynamic derivations, and recursive Nix. A Nix release can change their formats ([one-nix-release](one-nix-release.md)).
- **The SDK and desktop Cargo builds share no dependency layer,** so each compiles its dependencies itself.
- **`odyssey-desktop` and `odyssey-hub-server` take the whole workspace as source** and rebuild on any tracked change.
- **The test, lint, and doc-test checks still run one Cargo build each** over the workspace ([roadmap](../roadmap.md#cached-tests-under-nextest)).
- **A crate that needs something Cargo would provide names it** in `nix/host-overrides.nix`: native libraries, environment variables, files outside its directory.

## Rejected

- *Crane with finer source filters:* a single dependency layer still rebuilds in full when any dependency changes, and a layer per workspace compiles shared dependencies again for each workspace.
- *A checked-in `Cargo.nix`:* reviewers would see a large generated file, and a check would be needed to keep it current.
- *Import from derivation:* evaluation would run builds, which the flake's consumers and `nix flake check` do not allow.
- *Crate-by-crate builds for the SDK and desktop:* `buildRustCrate` does not reproduce what Zig, xwin and maturin do to the published binaries.
