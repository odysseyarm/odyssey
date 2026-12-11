# Builds and development

Odyssey uses a locked Nix flake to provide Rust toolchains, native dependencies, and reproducible build environments. Run commands from repository root unless noted.

## Enter a development shell

```sh
nix develop
```

`direnv` users can run `direnv allow`. `nix-shell` also works through the locked `flake-compat` input. The flake pins Nixpkgs, Rust overlay, drowse, and other build inputs in [`flake.lock`](../../flake.lock). Specialized shells are available with `nix develop .#sdk`, `nix develop .#firmware`, and `nix develop .#tracking`. The firmware and tracking shells include the default shell's tools.

To have `direnv` load a specialized shell, create `.envrc.local` in the repository root. Git ignores it. For firmware work, it holds one line:

```sh
ODYSSEY_SHELL=firmware
```

Host and repository-tool builds use Nix dynamic derivations and drowse. Enable `ca-derivations`, `dynamic-derivations`, and `recursive-nix`; add `recursive-nix` to builder system features. The default shell and CI setup configure these features. See [`nix/default.nix`](../../nix/default.nix), [`nix/drowse.nix`](../../nix/drowse.nix), and [Nix setup action](../../.github/actions/setup-nix/action.yml).

## Build and test

```sh
cargo build --locked --offline --package odyssey-desktop
nix build .#host
nix build .#xtask
nix build .#checks.x86_64-linux.tracking-tests
```

Use `nix flake show` to inspect available package and check outputs. The Nix flake exports packages and checks for supported systems; Windows installer assembly and macOS builds need their respective operating systems.

Nix fetches pinned sources before sandboxed builds run offline. The host graph includes private `odyssey-cv`. Its revision in `flake.lock` must match the revision in `Cargo.lock`; use authorized access to fetch it. Public SDK and firmware workspaces do not require that private source. See [`nix/common.nix`](../../nix/common.nix).

Nix builds host tests and tracking tests as prebuilt binaries. They can then run with nextest without rebuilding test binaries. CI uses this path through [`nix/nextest.nix`](../../nix/nextest.nix); the test functions and `.config/nextest.toml` are also usable with local `cargo nextest run`. Nextest does not execute doctests; use `cargo test --doc` for those. See [contributor workflow](../../CONTRIBUTING.md) for routine checks.

## Reusable build outputs

Host and repository-tool build graphs use drowse to cache crate derivations independently. Crate source, resolved features, dependencies, toolchain, and target determine whether a crate output can be reused. A workspace change may regenerate the graph while leaving unaffected crate outputs reusable. Cargo-native SDK builds and checks use filtered source trees and cache complete results rather than sharing compiled Cargo artifacts. Dependency lockfiles, manifests, toolchains, features, and build flags affect those results. Firmware images embed the Git revision, so an image matches CI only when built from a clean committed tree.

Host Clippy uses [`host-lint-deps`](../../nix/host.nix) to cache compiled dependency artifacts separately from the lint result. Edits outside the patched `odyssey-common` crate can reuse those artifacts when the Cargo manifests, lockfile, and build settings stay the same.

Host CI runs the host, protocol compatibility, repository tool, proof, and cache boundary suites in parallel. The required `host` check reports their combined result. Release proofs use the locked `pure-release` dependency, so unrelated workspace changes do not invalidate their result.

The CI and workstation configurations use Nix 2.35.3. Matching versions matter because Nix 2.35 changed the content-addressed cache format. Content-addressed builds also need signed realisation records; uploading only resolved store paths does not publish those records. See [`setup-nix/action.yml`](../../.github/actions/setup-nix/action.yml) and [`upload.sh`](../../.github/actions/push-cache/upload.sh) for current cache mechanics.
