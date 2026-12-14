# Builds and development

Odyssey uses a locked Nix flake to provide Rust toolchains, native dependencies, and reproducible build environments. Run commands from the repository root unless a section says otherwise.

## Enter a development shell

Enter the default development shell:

```sh
nix develop
```

If you use `direnv`, run `direnv allow` instead. `nix-shell` also works, through the locked `flake-compat` input. The flake pins Nixpkgs, the Rust overlay, drowse, and other build inputs in [`flake.lock`](../../flake.lock). For SDK, firmware, or tracking work, enter the matching shell: `nix develop .#sdk`, `nix develop .#firmware`, or `nix develop .#tracking`. The firmware and tracking shells include the default shell's tools.

To have `direnv` load a specialized shell, create `.envrc.local` in the repository root. Git ignores it. For firmware work, it holds one line:

```sh
ODYSSEY_SHELL=firmware
```

Host and repository-tool builds use Nix dynamic derivations and drowse. Enable the `ca-derivations`, `dynamic-derivations`, and `recursive-nix` features, and add `recursive-nix` to the builder's system features. The default shell and the CI setup configure these features. See [`nix/default.nix`](../../nix/default.nix), [`nix/drowse.nix`](../../nix/drowse.nix), and the [Nix setup action](../../.github/actions/setup-nix/action.yml).

## Build and test

The following commands build the Desktop crate with Cargo, and the host, xtask, and tracking tests with Nix:

```sh
cargo build --locked --offline --package odyssey-desktop
nix build .#host
nix build .#xtask
nix build .#checks.x86_64-linux.tracking-tests
```

To list the available packages and checks, run `nix flake show`. The flake exports packages and checks for supported systems. Windows installer assembly needs Windows, and macOS builds need macOS.

Nix fetches pinned sources first, and the sandboxed builds then run offline. The host graph includes the private `odyssey-cv` repository. Its revision in `flake.lock` must match the revision in `Cargo.lock`, and you need access to that repository to fetch it. Public SDK and firmware workspaces do not require that private source. See [`nix/common.nix`](../../nix/common.nix).

Nix builds the host and tracking test binaries ahead of time, and nextest runs them without rebuilding. CI uses this path through [`nix/nextest.nix`](../../nix/nextest.nix). The same tests and `.config/nextest.toml` also work with a local `cargo nextest run`. Nextest does not run doctests. To run them, use `cargo test --doc`. For routine checks, see the [contributor workflow](../../CONTRIBUTING.md).

## Reusable build outputs

Host and repository-tool build graphs use drowse to cache each crate derivation separately. A crate output is reused when its source, resolved features, dependencies, toolchain, and target are unchanged. A workspace change can regenerate the graph and still reuse the outputs of crates it did not affect. Cargo-native SDK builds and checks use filtered source trees and cache whole results instead of sharing compiled Cargo artifacts. Dependency lockfiles, manifests, toolchains, features, and build flags affect those results. Firmware images embed the Git revision, so an image matches CI only when built from a clean committed tree.

Host Clippy uses [`host-lint-deps`](../../nix/host.nix) to cache compiled dependency artifacts separately from the lint result. Edits outside the patched `odyssey-common` crate can reuse those artifacts when the Cargo manifests, lockfile, and build settings stay the same.

Host CI runs the host, protocol compatibility, repository tool, proof, and cache boundary suites in parallel. The required `host` check reports their combined result. Release proofs use the locked `pure-release` dependency, so unrelated workspace changes do not invalidate their result.

The CI and workstation configurations use Nix 2.35.3. The versions must match, because Nix 2.35 changed the content-addressed cache format. Content-addressed builds also need signed realisation records. Uploading only the resolved store paths does not publish them. For how the caches work, see [`setup-nix/action.yml`](../../.github/actions/setup-nix/action.yml) and [`upload.sh`](../../.github/actions/push-cache/upload.sh).
