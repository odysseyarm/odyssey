# The workstation and CI run one Nix release

**Areas:** [Engineering](../engineering.md#binary-caches)

## Facts

- The crate-by-crate builds use content-addressed derivations ([crate-by-crate-builds](crate-by-crate-builds.md)). A cache serves such an output through a record that maps the derivation to its output path.
- Nix 2.35 stores those records in a different cache directory and format from 2.34, and gives some content-addressed outputs different store paths.
- With 2.34 on the workstation and 2.35 on CI, neither could use what the other uploaded.
- Some queued builds made under Nix 2.34 have valid output paths but no output mapping that Nix 2.35 can resolve. The outputs remain in the store.
- Nix 2.35.3 does not verify the signatures on those records when it downloads them. In one test, a store that trusted only an unrelated key accepted a record.

## Decision

- **CI installs a pinned Nix release** (`.github/actions/setup-nix/action.yml`), and the workstation's system configuration pins the same one.
- **The two pins change together.** Each carries a comment that names the other.

## Accepted

- **An upgrade that changes content-addressed cache formats can make the next builds cold.** Compatibility is checked before the pins change.
- **Upload queue entries that Nix cannot resolve must be recovered or removed by hand.** An upgrade is not a reason to discard valid queued outputs.
- **Who can write to the cache buckets is the security boundary** for content-addressed outputs until Nix verifies record signatures.

## Rejected

- *The setup action's default Nix on CI:* it follows upstream releases, so the two sides drift apart without a change in the repository.
- *The newest release on CI and the distribution's on the workstation:* they matched only by chance.
