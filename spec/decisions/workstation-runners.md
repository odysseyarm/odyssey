# Heavy CI jobs may run on the workstation, for anyone who can push a branch

**Areas:** [Engineering](../engineering.md#ci), [roadmap](../roadmap.md#workstation-runners)

The runners are registered. The workflows that route jobs to them are not built.

## Facts

- A job on the workstation builds through the workstation's Nix daemon, so it shares the store: what the maintainer built is already there for CI, and the reverse, with no upload.
- A hosted runner built the cold host graph in about 51 minutes, measured once.
- The repository is public. A job runs the code of the branch it checks out.
- The Nix store is readable by every local user, and the daemon serves any of them. A job on the workstation can read the private source and what was built from it, and can ask the daemon to fetch from the private cache.
- GitHub offers no fallback from a self-hosted runner to a hosted one. A workflow can ask the API whether a runner is online before it picks a label.
- A runner takes one job at a time.

## Decision

- **The workstation registers two runners,** one each for the host and tracking jobs, as unprivileged users with no access to the maintainer's home directory.
- **Jobs go there for pushes to `master`, the merge queue, and pull requests from branches in the repository.** Pull requests from forks always run on hosted runners.
- **A job falls back to a hosted runner when no workstation runner is online.**
- **The workstation does not suspend while a job runs.**

## Accepted

- **Everyone with write access can run code on the workstation** as the runner's user and read the Nix store from it, including private sources and outputs. This trusts those accounts with code execution; an account compromise crosses the same boundary.
- **A job that starts while the workstation is online hangs if the workstation then goes away,** until its timeout.
- **CI builds compete with the maintainer's own work** for the machine.

## Rejected

- *Only `master` and the merge queue on the workstation:* pull request runs, where the waiting is, would stay on hosted runners.
- *An always-on dedicated builder, Hydra or a hosted Nix CI:* another machine or a fee, for what the workstation does while it is on.
- *A remote builder behind a hosted runner:* the hosted job still evaluates and copies, and the workstation must accept SSH from GitHub's runners.
