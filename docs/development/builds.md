# Builds and development

Odyssey uses a locked Nix flake to provide Rust toolchains, native dependencies, and reproducible build environments. Run commands from repository root unless noted.

## Enter a development shell

```sh
nix develop
```

`direnv` users can run `direnv allow`. `nix-shell` also works through the locked `flake-compat` input. The flake pins Nixpkgs, Rust overlay, drowse, and other build inputs in [`flake.lock`](../../flake.lock). Specialized shells are available with `nix develop .#sdk`, `nix develop .#firmware`, and `nix develop .#tracking`.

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

CI uploads cache data by category:

| Category | Contents | Destination |
|---|---|---|
| Public build closures | Approved firmware, SDK, and `xtask` builds, including build-time dependencies | Public cache |
| Private build closures | Host and tracking graphs and host Clippy dependencies | Private cache only |
| Finished outputs | Approved runtime outputs such as `desktop-nixos`, plus proof results | Public cache when approved |

The public-cache selection rejects closures containing the locked private source or a dependency on a private build. Both caches exclude Microsoft Windows SDK, CRT, and `fxc` inputs and paths that reference them. The finished-output list is an explicit allowlist; an output is not safe to publish solely because its store path is public. File contents are not scanned for private source copied without a store reference, so review new output families for embedded source or compiled private code. See [`nix/default.nix`](../../nix/default.nix) and the [cache selection safeguards](../../.github/actions/push-cache/paths.sh).

Public build uploads run on trusted pushes or manual runs on `main` or `master`. Same-repository pull requests, except Dependabot, may upload host and tracking build graphs only to the private cache. Fork pull requests receive no upload credentials. Do not place private sources or compiled artifacts in GitHub Actions cache: fork pull requests can restore base-branch caches. A Nix signing key can attest any store output, so protect it as a trusted-builder credential.

The CI and workstation configurations use Nix 2.35.3. Matching versions matter because Nix 2.35 changed the content-addressed cache format. Content-addressed builds also need signed realisation records; uploading only resolved store paths does not publish those records. See [`setup-nix/action.yml`](../../.github/actions/setup-nix/action.yml) and [`upload.sh`](../../.github/actions/push-cache/upload.sh) for current cache mechanics.

Local `jj push` runs the build and lint gates, then registers approved outputs
in a durable queue. A separate cache worker resolves and uploads those outputs.
An active upload does not hold up build checks or block a push.

Trusted cache workers can set `PRIVATE_CACHE_AWS_PROFILE` to a credentials
profile with read and write access scoped to the private R2 bucket, and
`PRIVATE_SIGNING_KEY_FILE` to a signing key file trusted by CI. Keep the
credentials and key outside the repository and the Nix store.
