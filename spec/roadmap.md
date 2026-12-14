# Roadmap

This file lists what is not built yet: the open areas of work and the gaps between the spec and `master`. Everything else in the spec describes what is on `master`.

**New work is an open area here, never a numbered milestone.** Each area says when it is done. When an area is built, its behaviour moves into the other docs and its entry is removed from this file.

## Open areas of work

### Workstation runners

The workstation registers two GitHub Actions runners that share its Nix store ([workstation-runners](decisions/workstation-runners.md)). No workflow routes a job to them yet.

- **To build:** a first job that checks whether a runner is online and picks the runner label; host and tracking jobs that use that label; and Nix setup and cache upload steps that are skipped or adapted where the runner has no `sudo`.
- **Done when:** a pull request from a branch in the repository runs host and tracking on the workstation, and the same jobs run on a hosted runner while the workstation is asleep.

### Cached tests under nextest

The test, lint, and doc-test checks each run one Cargo build over the workspace, so an edit recompiles every dependency for each of them. The planned design builds each crate's test binaries in its own derivation and runs them with nextest from a list of prebuilt binaries, as [Dassie does](https://github.com/justmoon/dassie/blob/main/spec/decisions/crate-by-crate-builds.md).

- **To preserve:** Cargo's workspace-wide feature unification, integration tests' `required-features` gates, and nextest's configuration. Clippy still needs a separate compile. Doctests must still run.
- **Done when:** editing one crate rebuilds and reruns only the tests of that crate and of the crates that depend on it, with `.config/nextest.toml` still applied.

### Upload selection time

In one CI log, the tracking cache step spent about 20 minutes before signing began and about 11 seconds copying paths. The step has not been profiled to show where that time goes; the suspected cost is one `nix path-info` call per derivation in `paths.sh`.

- **Done when:** a run with nothing to upload spends under two minutes in the upload step.
