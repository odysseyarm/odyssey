# Contributing to Odyssey

Odyssey accepts contributions to its applications, firmware, SDKs, tests, and documentation. This guide covers preparing and submitting a change; technical references are indexed in [the documentation](docs/README.md).

## Report a problem

Open an [issue](https://github.com/odysseyarm/odyssey/issues) with the expected behavior, the observed behavior, and steps to reproduce it. Include the operating system, Desktop version, and relevant hardware and firmware versions. Remove credentials and private data from logs and recordings before sharing them.

Discuss substantial interface or architecture changes before implementing them. A focused bug fix does not need a separate design proposal.

## Set up a checkout

Enter the pinned environment from the repository root:

```sh
nix develop
```

Host applications depend on the private `odyssey-cv` repository. They require access to the revision pinned by the lockfiles. The standalone SDK and firmware workspaces do not require that source. See [build environments and caches](docs/development/builds.md) for prerequisites and specialized shells.

## Check a change

Run the tests for the packages and features your change affects. Use `cargo nextest run` for unit and integration tests, and `cargo test --doc` for doctests. Include the required features when selecting a test; a command that runs zero tests does not verify it.

Before submitting Rust changes, run the repository formatter and host lint command:

```sh
nix fmt
cargo --offline lint
```

The SDK and firmware have separate workspaces and checks. Use the [build guide](docs/development/builds.md) and the [firmware guide](firmware/README.md) for those targets. Protocol changes must follow the [device protocol change rules](docs/development/protocol.md#change-the-protocol); do not update a pinned key to conceal a breaking change. Public API documentation follows the [Rust API conventions](docs/development/rust-api.md).

For a bug fix, add a regression test when the existing tests do not cover the failure. Simulator results do not establish physical USB, Bluetooth, update recovery, or tracking accuracy. State which hardware and scenarios you checked and which remain unverified.

## Submit a pull request

Target `master` with a focused change. Explain the behavior being changed, why it is needed, and which checks passed. Include a reproducer or relevant issue, and call out compatibility changes and hardware verification limits. Keep unrelated cleanup out of the patch.

Update the documentation that describes a changed contract or workflow. Use the [documentation guide](docs/development/documentation.md) for page placement and SDK authoring conventions.

Add a user-visible entry under `## Unreleased - ReleaseDate` in each released component's `CHANGELOG.md` that the pull request changes. The *Changelog* workflow warns when a component directory changes without that file. Apply the `no-changelog` label to internal-only changes. The workflow cannot attribute shared crates or memory maps to components, so check those manually.

Pull requests merge through the merge queue. CI selects affected suites and reruns the required checks on the queued result. Fix failures before merging; a passing local check does not replace CI. Release procedures are in [the release guide](docs/development/releases.md), not part of ordinary patch submission.
