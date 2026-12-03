# Odyssey specification

This directory holds what the code cannot say about Odyssey: what each part is for, how the parts fit together, the rules that span them, and why the design is what it is. The code is the only source for everything else: values, layouts and lists. Procedures for working in the repository are in [`docs/contributing`](../docs/contributing/index.md).

The layout is inspired by [Dassie's `spec/`](https://github.com/justmoon/dassie/tree/main/spec). The shared rules are adapted from [Dassie at revision `a413f7d`](https://github.com/justmoon/dassie/tree/a413f7d8f19c81f5428c8390b872a7a81b441690/spec), under the [Apache-2.0 license](../LICENSES/dassie-Apache-2.0.txt): [what belongs here](#what-belongs-here), [keeping it current](#keeping-it-current), [CI rebuilds only what changed](engineering.md#ci-rebuilds-only-what-changed), and [adding or changing a decision](decisions/README.md#adding-or-changing-a-decision). The examples, paths and project-specific decisions describe Odyssey.

## Where to start

1. [Engineering](engineering.md): the rules the build, the binary caches and CI follow.
2. A [decision](decisions/README.md), when a rule links to it and you need to know why the rule is what it is.
3. The [roadmap](roadmap.md), for what the spec describes that is not built yet.

## Index

| Path | Read |
|---|---|
| `flake.nix`, `nix/` | [Builds](engineering.md#builds) |
| `.github/actions/push-cache/`, `.github/actions/setup-nix/` | [Binary caches](engineering.md#binary-caches) |
| `.github/workflows/` | [CI](engineering.md#ci) |

Area docs for the firmware, the protocol, tracking, the SDK and the desktop app are not written yet. Each one gets a file in `areas/` and a row in this index when it is written.

## What belongs here

- **What the code cannot state:** purpose, how parts fit across modules, invariants, contracts between components and versions, and the reasons for choices a competent engineer would not guess. A number belongs here only when the argument is about it, and then the spec names the setting that holds it.
- **Never a copy of the code.** Values, limits, timeouts, layouts, flags and environment variables live only in the code, where they cannot drift. Point to the file instead.
- **Nothing a competent engineer already knows,** or that a linked standard defines. State only Odyssey's choices and deviations.
- **No history.** No dates, milestones, pull request numbers or "used to": version control has the timeline. Past experience belongs here only as an argument, such as a measured build time.

## Keeping it current

- **A change to what a part guarantees, or why, updates its doc in the same pull request.** A changed value or list does not touch the spec.
- **A choice between real alternatives gets a decision** ([how](decisions/README.md#adding-or-changing-a-decision)). The decision keeps the reasons.
- **Work that is not built yet** is an open area of the [roadmap](roadmap.md), never a numbered milestone.
- **Cite the spec by path and heading,** as `spec/engineering.md#binary-caches` in code and as relative links inside the spec. Cite a decision by its file, such as `spec/decisions/crate-by-crate-builds.md`, never by a number.
