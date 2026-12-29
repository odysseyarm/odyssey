# Decisions

Each file records one choice between real alternatives: the facts that forced it, what was decided, what was accepted, and what was rejected and why. The rules themselves are in [Engineering](../engineering.md) and the code; a decision explains why a rule is what it is. Read the decision before you change the rule it explains.

| Decision | Title | Areas |
|---|---|---|
| [best-effort-cache-uploads](best-effort-cache-uploads.md) | A failed cache upload never fails a push | engineering |
| [cache-privacy-by-closure](cache-privacy-by-closure.md) | The build graph, not file contents, decides what enters the public cache | engineering |
| [crate-by-crate-builds](crate-by-crate-builds.md) | The host workspace builds crate by crate | engineering |
| [kani-proofs](kani-proofs.md) | Wire layouts and release rules are proved with Kani | engineering |
| [merge-queue](merge-queue.md) | Pull requests reach master through the merge queue | engineering |
| [one-nix-release](one-nix-release.md) | The workstation and CI run one Nix release | engineering |
| [verus-proofs](verus-proofs.md) | Rules that must survive any number of steps are proved with Verus | engineering |
| [workstation-runners](workstation-runners.md) | Heavy CI jobs may run on the workstation, for anyone who can push a branch (partly built) | engineering |

## Adding or changing a decision

- Give a new decision a short file name that says what was decided, in lowercase words joined by hyphens, such as `one-nix-release.md`. The file's heading is its title and states the decision in full. A name is never reused for another decision, so `spec/decisions/one-nix-release.md` stays valid as a citation in code.
- Add a row to the table above, where its name falls in alphabetical order.
- Use the same sections as the existing files: Areas, Facts, Decision, Accepted, and Rejected. Leave out dates and history, which version control already records. Include past experience only as an argument ("CI measured …"). Keep the Facts value-neutral: they describe the situation, and the other sections argue.
- Keep it to the reasons. A number belongs in a decision only when the argument is about it.
- When a decision replaces another, move whatever still argues for the current design (usually the rejected option and why) into the new file, then delete the old file. This differs from [Nygard's decision records](https://cognitect.com/blog/2011/11/15/documenting-architecture-decisions), which keep a reversed decision and mark it as superseded. Version control keeps the old file.
