# Rust API conventions

Odyssey's Rust documentation records API availability separately from wire compatibility.

## Availability metadata

Record availability on published APIs only. Use the first Desktop release for `odyssey-protocol` and `odyssey-hub-client` and the first corresponding SDK release for FFI and UniFFI. Write one line, such as `Since: Odyssey Desktop 0.7.4.` or `Since: Unreleased.` Omit these labels from internal APIs and firmware.

Check tagged symbol history across file moves. If the earliest available tag already contains an item, state that evidence limit rather than inventing an earlier introduction date.

Keep availability metadata on the declaration. Rustdoc combines re-export comments with the item's own documentation, so duplicating `Since` on `pub use` can repeat it in the rendered page. If a re-export path was introduced later, label that path explicitly. Fields and variants inherit their containing type's availability unless their introduction dates differ.

Use `#[deprecated(since = "…", note = "…")]` only when deprecating an API. The version names the release that deprecated the item, not the release that introduced it. The note tells callers what to use instead.

A documented wire baseline records historical evidence, not a minimum peer version. Capabilities, compatibility families, and release dependencies govern communication. API comments do not change encoding or bypass those gates. See [session start](protocol.md#session-start).

## Render the documentation

Use the [documentation build command](documentation.md#rust-api-documentation) to review the public API pages. The [Rustdoc workflow](../../.github/workflows/rustdoc.yml) checks rendered blocks for repeated availability metadata.
