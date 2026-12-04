# Decisions

Each file records one choice between real alternatives: the facts that forced it, what was decided, what was accepted, and what was rejected and why. The rules themselves live in [Engineering](../engineering.md) and the code. A decision says why they are what they are. Read one before changing the rule it explains.

| Decision | Title | Areas |
|---|---|---|
| [best-effort-cache-uploads](best-effort-cache-uploads.md) | A failed cache upload never fails a push | engineering |
| [cache-privacy-by-closure](cache-privacy-by-closure.md) | The build graph, not file contents, decides what enters the public cache | engineering |
| [crate-by-crate-builds](crate-by-crate-builds.md) | The host workspace builds crate by crate | engineering |
| [kani-proofs](kani-proofs.md) | Wire layouts and release rules are proved with Kani | engineering |
| [merge-queue](merge-queue.md) | Pull requests reach master through the merge queue | engineering |
| [one-nix-release](one-nix-release.md) | The workstation and CI run one Nix release | engineering |
| [workstation-runners](workstation-runners.md) | Heavy CI jobs may run on the workstation, for anyone who can push a branch (partly built) | engineering |

## Adding or changing a decision

- A new decision gets a short name of its own, in lowercase words joined by hyphens, as `one-nix-release.md`: what was decided, in a few words. Its title, the file's heading, says it in full. A name is never given to another decision, so `spec/decisions/one-nix-release.md` is a valid citation in code.
- Add a row to the table above, where its name falls in alphabetical order.
- Use the shape of the files here: areas, facts, decision, accepted, rejected. No dates or history: version control has those. Past experience belongs in only as an argument ("CI measured …").
- Keep it to the reasons. A number belongs in a decision only when the argument is about it.
- When a decision replaces another, fold what still argues for the current design (usually the rejected option and why) into the new one, and delete the old file.
