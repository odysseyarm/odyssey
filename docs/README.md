# Odyssey documentation

This directory contains Odyssey's developer documentation: contributor guides, development references, SDK guides, and hardware tool manuals.

## Contribute and develop

| Task | Guide |
|---|---|
| Report a problem or submit a change | [Contributing](../CONTRIBUTING.md) |
| Build the host, SDK, or firmware; use the binary caches | [Builds and caches](development/builds.md) |
| Understand or change wire messages, session start, or compatibility gates | [Device protocol](development/protocol.md) |
| Add or change a call between the hub and its apps | [Hub API](development/hub-api.md) |
| Change report packing, relay sizing, or encoded sizes | [Report streaming](development/report-streaming.md) |
| Test Desktop workflows and simulator behavior | [Desktop development](development/desktop.md) |
| Write code with timers, retries, or messages in any order | [State machines without I/O](development/state-machines.md) |
| Document Rust API availability | [Rust API conventions](development/rust-api.md) |
| Edit or publish documentation | [Documentation maintenance](development/documentation.md) |
| Publish Desktop or SDK releases | [Releases](development/releases.md) |
| Change cross-component contracts or design decisions | [Specification](../spec/README.md) |
| Change visual styling | [Style guide](design/README.md) and [tokens](design/tokens.css) |
| Design a game, or build its models | [Games](design/games.md) and [game assets](design/game-assets.md) |
| Write or change app text, help pages, or docs | [Writing](design/writing.md) |

## Install, integrate, and test

| Task | Guide |
|---|---|
| Control USB power on a hardware bench | [USB device console](tools/usb-device-console.md) |
| Replay tracking inputs and inspect scene or bench evidence | [Tracking regression](tools/tracking-regression.md) |
| Install the Desktop AppImage on Linux and give it USB access | [Linux installation](install/linux.md) |
| Install the Desktop binary on NixOS | [NixOS installation](install/nixos.md) |
| Build an integration with the client SDK | [SDK guide](sdk/index.md) |

Desktop user instructions are on the [website](https://odysseyarm.com/). The website also publishes the SDK pages from `docs/sdk/` and the [Rust API reference](https://odysseyarm.com/api/latest/).

## Component references

- [Firmware](../firmware/README.md) covers hardware targets, builds, flashing, and recovery. [Firmware releases](../firmware/releases.md) covers release preparation and compatibility metadata.
- [Offline Desktop](../crates/odyssey-desktop/OFFLINE.md) describes network policy and firmware packs.
- [Autocalibration markers](../crates/odyssey-autocalib/MARKERS.md) and the [calibration board](../crates/odyssey-autocalib/tools/BOARD.md) describe calibration geometry and measurements.
- [Odyssey Stage](../crates/odyssey-stage-app/README.md) describes scene authoring for tracking experiments.

Tracking implementation details are documented beside the code in the private `odyssey-cv` repository. Private lab provisioning and operator access belong in the infrastructure repository.
