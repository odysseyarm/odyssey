# Heavy CI jobs may run on the workstation, for anyone who can push a branch

**Areas:** [Engineering](../engineering.md#ci), [roadmap](../roadmap.md#workstation-runners)

Partly built: the runners are registered, but no workflow routes jobs to them yet.

## Facts

- A job on the workstation builds through the workstation's Nix daemon, so it shares the store. What the maintainer builds is already there for CI, and what CI builds is already there for the maintainer, with no upload.
- In one measurement, a hosted runner took about 51 minutes to build the host graph with nothing cached.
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

- **Everyone with write access can run code on the workstation** as the runner's user and read the Nix store from it, including private sources and outputs. Those accounts are trusted to run code there, so a compromised account can do the same.
- **A job that starts while the workstation is online hangs until its timeout if the workstation then goes offline.**
- **CI builds compete with the maintainer's own work** for the machine.

## Rejected

- *Only `master` and the merge queue on the workstation:* pull request runs, where most of the waiting happens, would stay on hosted runners.
- *An always-on dedicated builder, Hydra or a hosted Nix CI:* each costs another machine or a fee, for work the workstation already does while it is on.
- *A remote builder behind a hosted runner:* the hosted job still evaluates and copies, and the workstation must accept SSH from GitHub's runners.
