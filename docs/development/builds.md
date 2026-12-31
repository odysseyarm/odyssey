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

Nix fetches pinned sources first, and the sandboxed builds then run offline. The host graph and the tracker firmware include the private `odyssey-cv` repository. Its revision in `flake.lock` must match the revision in each `Cargo.lock`, and you need access to that repository to fetch it. The public SDK and the other firmware do not require that private source. See [`nix/common.nix`](../../nix/common.nix).

Nix builds the host and tracking test binaries ahead of time, and nextest runs them without rebuilding. CI uses this path through [`nix/nextest.nix`](../../nix/nextest.nix). The same tests and `.config/nextest.toml` also work with a local `cargo nextest run`. Nextest does not run doctests. To run them, use `cargo test --doc`. For routine checks, see the [contributor workflow](../../CONTRIBUTING.md).

## Reusable build outputs

Host and repository-tool build graphs use drowse to cache each crate derivation separately. A crate output is reused when its source, resolved features, dependencies, toolchain, and target are unchanged. A workspace change can regenerate the graph and still reuse the outputs of crates it did not affect. Cargo-native SDK builds and checks use filtered source trees and cache whole results instead of sharing compiled Cargo artifacts. Dependency lockfiles, manifests, toolchains, features, and build flags affect those results. Firmware images embed the Git revision, so an image matches CI only when built from a clean committed tree.

`cargo xtask desktop run` builds the Nix output `firmware-local-pack` and passes it to Desktop, unless `ODYSSEY_FIRMWARE_PACK_DIR` names an existing pack directory. `cargo xtask desktop build` does not build a pack.

Every firmware image carries a version string with the commit hash and the commit date. If that string went into the compile, every commit would relink every versioned firmware component, even when only Desktop or documentation changed. Nix instead links each component with a placeholder version of the same length. A separate stamp step then replaces the placeholder in the linked ELF with the real version, and xtask converts, hashes, and signs the stamped ELF. The stamp step fails if a placeholder is missing or if the real version has a different length.

Nix reuses a link when the firmware sources, lockfiles, toolchain, and build flags match a link already in the local Nix store. A commit that touches only Desktop or documentation reruns the stamp and packaging steps and compiles nothing. Each time in the following table was measured once on a development workstation, with every firmware link already in the store.

| Change since the last pack | What Nix runs | Measured time |
|---|---|---|
| Desktop source only | 12 stamp steps, the xtask crate graph, image packaging, and the pack | 7 s |
| New commit, same firmware sources | Stamp steps, xtask, image packaging, and the pack | 52 s |
| Firmware source, lockfile, or toolchain | Compile and link of the affected components, then stamping and packaging | Not measured |

A Desktop-only change can still link firmware the first time a given firmware source is built, because the store has no link for it yet. Clean and dirty checkouts use placeholders of different lengths, so each kind of checkout also links once on its own. A Cargo patch that points outside the repository, such as a local `odyssey-cv` path in `firmware/lite1/.cargo/config.toml`, makes the sandboxed firmware build fail outright. In that case, set `ODYSSEY_FIRMWARE_PACK_DIR` to a pack built elsewhere.

Host Clippy uses [`host-lint-deps`](../../nix/host.nix) to cache compiled dependency artifacts separately from the lint result. Edits outside the patched `odyssey-common` crate can reuse those artifacts when the Cargo manifests, lockfile, and build settings stay the same. Only the manifests that Cargo reads for the host workspace count: `workspaceSource` in [`nix/common.nix`](../../nix/common.nix) follows the path dependencies of its crates, so a new SDK version or a firmware crate that the host doesn't use keeps the artifacts. An edit to `odyssey-common` rebuilds them, because `odyssey-cv` compiles against it.

The Linux Desktop release builds use separate dependency layers because the AppImage links through zigbuild against glibc 2.39. The `desktop-nixos-deps` and `desktop-appimage-deps` layers let each release reuse third-party crates under the same conditions as Host Clippy. The Windows build has its own `desktop-windows-deps` layer, and the Windows GUI smoke test and `xtask` have `desktop-windows-gui-deps` and `xtask-windows-deps`. The layers see `.cargo/config.toml` without its `[alias]` table, so editing a Cargo alias does not rebuild them. The build closures of the Desktop layers include the private `odyssey-cv` source. The release workflow builds the layers of each package in [`desktop-deps.yml`](../../.github/workflows/desktop-deps.yml), next to the firmware pack instead of after it, and the package jobs wait for both. It sends each layer it had to build to the private cache with the `private-builds` input of `push-cache`. It skips a layer that came from a cache.

A pull request builds the layers and the firmware before the merge, so the release finds them in the cache. [`desktop-prebuild.yml`](../../.github/workflows/desktop-prebuild.yml) asks the caches for each layer and for `firmware-linked`, the firmware programs before they get their version, and builds what is missing. A pull request that you merge before that ends leaves the rest to the release.

Every Desktop package bundles the firmware pack. The release workflow builds `firmware-local-pack` in one job and sends its build closure to the private cache before the package jobs start. That closure holds the ARM compiler and the unstamped firmware builds, which stay the same between commits that do not change firmware. The package jobs then substitute the pack instead of building it. The Windows job also caches `cargo-packager-windows`, which only changes when its pinned version does.

Host CI builds the programs, the tests, the lint, and the protocol checks on separate machines, and the repository tools, proofs, and cache boundary checks together on one more. [`host_jobs.toml`](../../.github/actions/impact/host_jobs.toml) lists what each job builds. A job starts only when the change can affect it. The required `host` check reports their combined result. Release proofs use the locked `pure-release` dependency, so unrelated workspace changes do not invalidate their result.

The CI and workstation configurations use Nix 2.35.3. The versions must match, because Nix 2.35 changed the content-addressed cache format. Content-addressed builds also need signed realisation records. Uploading only the resolved store paths does not publish them. A job that built nothing skips its private upload, because everything it used came from a cache. For how the caches work, see [`setup-nix/action.yml`](../../.github/actions/setup-nix/action.yml) and [`upload.sh`](../../.github/actions/push-cache/upload.sh).
