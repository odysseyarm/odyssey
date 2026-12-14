# Rust API conventions

Odyssey's Rust documentation records API availability separately from wire compatibility.

## Availability metadata

Record availability on published APIs only. For `odyssey-protocol` and `odyssey-hub-client`, give the first Desktop release that contains the item. For FFI and UniFFI, give the first SDK release that contains it. Write one line, such as `Since: Odyssey Desktop 0.7.4.` or `Since: Unreleased.` Omit these labels from internal APIs and firmware.

To find that release, check the item's history across tags, following file moves. If the earliest available tag already contains the item, say so instead of guessing an earlier release.

Put availability metadata on the declaration. Rustdoc merges a re-export's comment with the item's own documentation, so a `Since` line on a `pub use` can appear twice in the rendered page. If a re-export path was added in a later release, label that path with its own release. Fields and variants inherit the availability of their type unless they were added in a different release.

Use `#[deprecated(since = "…", note = "…")]` only when deprecating an API. The version names the release that deprecated the item, not the release that introduced it. The note tells callers what to use instead.

A documented wire baseline records historical evidence, not a minimum peer version. Capabilities, compatibility families, and release dependencies decide whether peers can communicate. API comments do not change the encoding or bypass those gates. See [session start](protocol.md#session-start).

## Render the documentation

Use the [documentation build command](documentation.md#rust-api-documentation) to review the public API pages. The [Rustdoc workflow](../../.github/workflows/rustdoc.yml) checks rendered blocks for repeated availability metadata.
