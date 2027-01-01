# Contributing to Odyssey

Odyssey accepts contributions to its applications, firmware, SDKs, tests, and documentation. This guide covers how to prepare and submit a change. For technical references, see [the documentation index](docs/README.md).

## Report a problem

Open an [issue](https://github.com/odysseyarm/odyssey/issues) with the expected behavior, the observed behavior, and steps to reproduce it. Include the operating system, Desktop version, and relevant hardware and firmware versions. Remove credentials and private data from logs and recordings before sharing them.

Discuss substantial interface or architecture changes before you implement them. A focused bug fix does not need a separate design proposal.

## Set up a checkout

Enter the pinned environment from the repository root:

```sh
nix develop
```

Host applications and tracker firmware depend on the private `odyssey-cv` repository. To build them, you need access to the revision pinned by the lockfiles. The standalone SDK and the other firmware do not require that source. See [build environments and caches](docs/development/builds.md) for prerequisites and specialized shells.

## Check a change

Run the tests for the packages and features your change affects. Use `cargo nextest run` for unit and integration tests, and `cargo test --doc` for doctests. When you select a test, include the features it requires. A command that runs zero tests verifies nothing.

Before submitting Rust changes, run the repository formatter and host lint command:

```sh
nix fmt
cargo --offline lint
```

The SDK and firmware have separate workspaces and checks. Use the [build guide](docs/development/builds.md) and the [firmware guide](firmware/README.md) for those targets. Protocol changes must follow the [device protocol change rules](docs/development/protocol.md#change-the-protocol); do not update a pinned key to hide a breaking change. Public API documentation follows the [Rust API conventions](docs/development/rust-api.md). For code with several timers, retries, or messages in any order, see [state machines without I/O](docs/development/state-machines.md).

For a bug fix, add a regression test when the existing tests do not cover the failure. Simulator results are not evidence for physical USB, Bluetooth, update recovery, or tracking accuracy. State which hardware and scenarios you checked and which remain unverified.

## Submit a pull request

Target `master` with a focused change. In the description, explain what behavior changes, why it is needed, and which checks passed. Link the related issue or include a reproducer, and point out compatibility changes and any hardware you could not verify. Keep unrelated cleanup out of the patch.

Update the documentation that describes a changed contract or workflow. Use the [documentation guide](docs/development/documentation.md) for page placement and SDK authoring conventions.

For each released component that the pull request changes, add an entry describing the user-visible change under `## Unreleased - ReleaseDate` in that component's `CHANGELOG.md`. The *Changelog* workflow warns when a component directory changes without that file. Apply the `no-changelog` label to internal-only changes. The workflow cannot tell which components a shared crate or memory map belongs to, so check those by hand.

Pull requests merge through the merge queue. CI selects the affected suites and reruns the required checks on the queued commit. When Desktop's dependencies or build files change, the queue also builds Desktop for Windows and for the AppImage. Fix any failures before the pull request merges; a passing local check does not replace CI. Releases are not part of an ordinary pull request; [the release guide](docs/development/releases.md) covers them.
