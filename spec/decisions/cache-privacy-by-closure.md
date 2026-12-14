# The build graph, not file contents, decides what enters the public cache

**Areas:** [Engineering](../engineering.md#binary-caches)

## Facts

- The `odyssey-cv` source is private, and so is everything compiled from it except the reviewed desktop binary.
- Nix records every store path an output refers to, and every input of the derivation that built it. A closure query answers whether a path depends on the private source.
- A scanner that opened every file and archive in an upload, looking for the private source's bytes, refused the whole upload on any format it could not read. A symlinked zstd archive and an lzip file inside a nixpkgs source tarball each blocked every push until the scanner was patched.
- That scanner read every source tarball in the closure. In one measurement, a dry run over the workstation's queue took about 12 minutes.

## Decision

- **A public upload is refused when its closure contains the private source path, a build marked private, or a path that depends on one** (`.github/actions/push-cache/paths.sh`).
- **Private builds go to the private cache,** with the closure that built them.
- **File contents are not inspected.**
- **Microsoft inputs and what depends on them are withheld from the public cache by store name,** for licensing reasons, not privacy.

## Accepted

- **Private source copied into an output as plain bytes, with no store reference, is not detected.** Each output family is reviewed before it is approved for publication in `nix/default.nix`.
- **Compiled private code in the approved, stripped desktop binary is public on purpose.**

## Rejected

- *Scanning payload contents for the private source's bytes:* every archive format needs a reader that is kept working, an unreadable file blocks all uploads, and the only case it catches that the closure check misses is one that review already covers.
- *Scanning only Odyssey's own outputs:* the format failures came from third-party paths, so this would have removed most of them, but it still keeps a second mechanism for a case that review already covers.
