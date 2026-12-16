# Pull requests reach master through the merge queue

**Areas:** [Engineering](../engineering.md#ci)

## Facts

- A pull request's checks run on its branch. Two pull requests that each pass can break `master` together.
- Requiring every branch to be up to date with `master` before merging makes each merge rerun the checks of every other open pull request.
- The merge queue builds the commit that would land, with the pull requests ahead of it, and merges only if the required checks pass on it.
- The queue removes an entry whose checks do not finish within its time limit.

## Decision

- **`master` takes squash merges through the merge queue only,** with the required checks run on the queued commit. The settings are in the repository's ruleset.
- **Every workflow that reports a required check also runs on the queue's event,** and a job that the change does not need still reports success.

## Accepted

- **A merge waits for a full run of the required checks,** even when the pull request just passed them.
- **A required check slower than the queue's limit blocks every merge** until it is made faster or the limit is raised.

## Rejected

- *Up-to-date branches without a queue:* after each merge, every other pull request has to be updated and sent back through CI by hand.
- *Neither a queue nor up-to-date branches:* `master` breaks on changes that each passed alone.
