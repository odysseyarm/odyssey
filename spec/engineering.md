# Engineering

Odyssey's build, binary caches, and CI follow the rules in this specification. The [build guide](../docs/development/builds.md) documents the commands that carry them out.

## Builds

A Nix flake builds everything CI checks and every release artifact. Evaluation never imports from a derivation, and no generated build expression is checked in.

- **The host applications, the tracking regression runner, and xtask build one crate per derivation** ([crate-by-crate-builds](decisions/crate-by-crate-builds.md)). An edit rebuilds the edited crate and the crates that depend on it. The crate graph is generated at build time from `Cargo.lock`, in `nix/drowse.nix`.
- **The SDK and the desktop packages build with Cargo** under the standard Nix Rust hooks. In these builds, Zig, xwin, and maturin run Cargo and determine the minimum glibc versions, the wheel tags, and the MSVC binaries that are published.
- **Firmware builds with Cargo against a prebuilt sysroot** (`nix/sysroot.nix`), so `core`, `compiler_builtins`, and `alloc` compile once per target and flag set.
- **Each Cargo source is vendored into a directory of its own** (`nix/vendor.nix`), because two sources can ship the same crate name and version.

## Binary caches

Two caches hold build outputs: a public one and a private one that needs credentials to read. Outputs built from the private `odyssey-cv` source go only to the private cache.

- **The build graph decides what is public** ([cache-privacy-by-closure](decisions/cache-privacy-by-closure.md)). A public upload is refused when its closure contains the private source, a build marked private, or a path that depends on one. The selection is in `.github/actions/push-cache/paths.sh`.
- **File contents are not inspected.** Only review catches private source copied into an output without a store reference, so each output family is reviewed before it is approved in `nix/default.nix`.
- **A cache is an optimisation, never a gate** ([best-effort-cache-uploads](decisions/best-effort-cache-uploads.md)). A failed upload leaves the outputs queued and does not fail a push.
- **The workstation and CI run one Nix release** ([one-nix-release](decisions/one-nix-release.md)). The pin is in `.github/actions/setup-nix/action.yml` and in the workstation's system configuration.
- **Private sources and outputs never enter GitHub's Actions cache,** which a fork's pull request can restore.

## CI

- **CI is authoritative.** The local push checks are a convenience and can be bypassed.
- **Pull requests reach `master` through the merge queue** ([merge-queue](decisions/merge-queue.md)), which runs the required checks on the commit that will land.
- **`.github/actions/impact` selects the jobs a change needs,** and a required check that is skipped still reports success.
- **Heavy jobs may run on the workstation's runners** ([workstation-runners](decisions/workstation-runners.md)). The workflows that route jobs there are an open area of the [roadmap](roadmap.md#workstation-runners).

## CI rebuilds only what changed

Each flake check is cached by its inputs. A check reruns only when something it reads has changed, so a pull request waits only for the checks its changes affect.

- **A derivation reads only what it needs.** Its source is the files it builds from, not the whole repository. A file that only one check reads goes into that check's source and no other.
- **Heavy work sits in the derivation with the fewest inputs.** A step that gathers pieces (a check, a bundle, a package) rebuilds often, because it reads everything it gathers. It only assembles what upstream derivations built. Compiling, installing packages, and building the apps happen upstream, in a separate derivation if needed, which rebuilds only when its own inputs change.
- **The host workspace builds crate by crate,** so an edit recompiles the edited crate and the crates that depend on it ([crate-by-crate-builds](decisions/crate-by-crate-builds.md)). Running only their tests is an open area of the [roadmap](roadmap.md#cached-tests-under-nextest).

## Proofs

Wire layouts and release rules are proved with Kani, not sampled with property tests ([kani-proofs](decisions/kani-proofs.md)). Property tests are for floating-point and tracking math, which a bounded model checker does not cover well.
