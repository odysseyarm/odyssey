# A failed cache upload never fails a push

**Areas:** [Engineering](../engineering.md#binary-caches)

## Facts

- A binary cache changes how long a build takes and never what it produces. A missing entry is rebuilt.
- The local push entrypoint builds the host graph and its lint for each outgoing revision, registers what may be published, and uploads it.
- Unresolvable queue entries and unreadable archives each blocked publishing a commit when an upload failure stopped the push. Neither was a failure of the outgoing code.
- CI builds and checks every commit whatever the workstation uploaded.

## Decision

- **The push entrypoint pushes first and uploads afterwards** (`.github/actions/push-cache/push.sh`).
- **An upload failure is reported and leaves the outputs queued** for the next flush. It does not change the push's result.
- **A build or lint failure still blocks the push.**

## Accepted

- **CI can start before the workstation's outputs are in the cache,** and then builds what it would have downloaded.
- **A failing upload is visible only as a message and as slower builds.**

## Rejected

- *Upload before push, failing closed:* it made an optimisation a precondition of publishing code.
- *Dropping the workstation's uploads and publishing from CI alone:* the workstation's builds then warm nothing. This becomes the better choice once CI jobs run on the workstation ([workstation-runners](workstation-runners.md)).
