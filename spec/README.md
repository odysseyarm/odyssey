# Odyssey specification

This directory holds Odyssey's cross-component contracts, architectural rules, and design rationale. Values, layouts, and enumerated options are defined in the code, not here. To submit a change, start with [CONTRIBUTING.md](../CONTRIBUTING.md). For development guides, see the [documentation index](../docs/README.md).

The layout is inspired by [Dassie's `spec/`](https://github.com/justmoon/dassie/tree/main/spec). The shared rules are adapted from [Dassie at revision `a413f7d`](https://github.com/justmoon/dassie/tree/a413f7d8f19c81f5428c8390b872a7a81b441690/spec), under the [Apache-2.0 license](../LICENSES/dassie-Apache-2.0.txt): [what belongs here](#what-belongs-here), [keeping it current](#keeping-it-current), [CI rebuilds only what changed](engineering.md#ci-rebuilds-only-what-changed), and [adding or changing a decision](decisions/README.md#adding-or-changing-a-decision). The examples, paths and project-specific decisions describe Odyssey.

## Where to start

1. [Engineering](engineering.md): the rules that the build, the binary caches, CI, and the tests follow.
2. The [decision](decisions/README.md) that a rule links to, when you need to know why the rule is what it is.
3. The [roadmap](roadmap.md), for what the spec describes that is not built yet.

## Index

| Path | Read |
|---|---|
| `flake.nix`, `nix/` | [Builds](engineering.md#builds) |
| `.github/actions/push-cache/`, `.github/actions/setup-nix/` | [Binary caches](engineering.md#binary-caches) |
| `.github/workflows/` | [CI](engineering.md#ci) |
| `tests.rs`, `tests/` | [Tests](engineering.md#tests) |

## What belongs here

- **What the code cannot state:** purpose, how parts fit across modules, invariants, contracts between components and versions, and the reasons for choices a competent engineer would not guess. A number belongs here only when the argument is about it, and then the spec names the setting that holds it.
- **Never a copy of the code.** Values, limits, timeouts, layouts, flags, and environment variables live only in the code, where they cannot drift. Point to the file instead.
- **Nothing a competent engineer already knows,** or that a linked standard defines. State only Odyssey's choices and deviations.
- **No history.** No dates, milestones, pull request numbers or "used to": version control has the timeline. Past experience belongs here only as an argument, such as a measured build time.

## Keeping it current

- **A change to what a part guarantees, or why, updates its doc in the same pull request.** A change to a value or a list does not need a spec change.
- **A choice between real alternatives gets a decision** ([how](decisions/README.md#adding-or-changing-a-decision)). The decision keeps the reasons.
- **Work that is not built yet** is an open area of the [roadmap](roadmap.md), never a numbered milestone.
- **Cite the spec by path and heading,** as `spec/engineering.md#binary-caches` in code and as relative links inside the spec. Cite a decision by its file, such as `spec/decisions/crate-by-crate-builds.md`, never by a number.
