# Rust API conventions

Odyssey's Rust documentation records API availability separately from wire compatibility.

## Availability metadata

Published SDK APIs identify their first SDK release with `Since` metadata. Internal Rust APIs identify the first Desktop release containing them, not an unpublished crate version such as `0.0.0`. APIs that have not shipped say `Unreleased`.

Check tagged symbol history across file moves. If the earliest available tag already contains an item, state that evidence limit rather than inventing an earlier introduction date.

Keep availability metadata on the declaration. Rustdoc combines re-export comments with the item's own documentation, so duplicating `Since` on `pub use` can repeat it in the rendered page. If a re-export path was introduced later, label that path explicitly. Fields and variants inherit their containing type's availability unless their introduction dates differ.

A documented wire baseline records historical evidence, not a minimum peer version. Capabilities, protocol ranges, and release dependencies govern communication; API comments do not change encoding or bypass those gates. See [report streaming](report-streaming.md#handshake-and-compatibility).

## Render the documentation

Use the [documentation build command](documentation.md#rust-api-documentation) to review the public API pages. The [Rustdoc workflow](../../.github/workflows/rustdoc.yml) checks rendered blocks for repeated availability metadata.
