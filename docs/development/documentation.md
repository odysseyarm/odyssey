# Documentation maintenance

This page says where each kind of documentation goes, how to word it, how the Rust API reference and SDK pages are published, and how to write SDK pages.

## Page placement

The [documentation index](../README.md) links the supported entry points.
Contribution workflow belongs in the root [CONTRIBUTING.md](../../CONTRIBUTING.md).
Development guides describe how to change and verify the system. Tool guides
describe commands and hardware operations. Architecture contracts and their
rationale belong in [the specification](../../spec/README.md).
The root [AGENTS.md](../../AGENTS.md) only points coding agents to these pages.

User instructions for the Desktop application belong in the
[website repository](https://github.com/odysseyarm/odysseyarm.github.io).
Do not copy user walkthroughs or private infrastructure provisioning procedures
into the contributor guide. Keep component-specific references beside their code.
Delete instructions that no longer apply. Don't keep them as migration history.

## Writing style

[Writing](../design/writing.md) has the wording rules for every surface,
including developer docs and doc comments, with the projects each rule comes
from. Where a well-known project already has a sentence for the same job, use
it and swap only the nouns. These are the ones the developer pages here use most:

| Moment | Sentence | Based on |
|---|---|---|
| A README or directory opener | "The `firmware/` directory contains the firmware for the hardware that Odyssey supports." | [Tock](https://github.com/tock/tock/blob/master/boards/README.md) |
| A placeholder in a command | "Replace `<board>` with the board name, for example `lite1`." | [Zephyr](https://github.com/zephyrproject-rtos/zephyr/blob/main/boards/nordic/nrf5340dk/doc/index.rst) |
| A step with a goal | "To build a board, run `cargo xtask firmware <board> build`." | [Google](https://developers.google.com/style/procedures) |
| Entering a bootloader by hand | "Hold down the power button while you plug the board into USB." | [MicroPython](https://micropython.org/download/RPI_PICO/), [Adafruit](https://github.com/adafruit/Adafruit_nRF52_Bootloader/blob/master/README.md) |
| A timed button hold | "Press and hold the power button for 10 seconds, until the LED flashes white four times." | [Apple](https://support.apple.com/118576) |
| Troubleshooting opener | "When you work with the dongle, you might encounter the following issues." | [GitLab](https://gitlab.com/gitlab-org/gitlab/-/blob/master/doc/development/documentation/topic_types/troubleshooting.md) |
| A release that must stay | "Do not delete the firmware releases published before Desktop 0.7.6. Desktop 0.7.5 and older download their firmware from them." | Odyssey's own |

## Rust API documentation

The website serves public `odyssey-protocol` and `odyssey-hub-client` rustdoc at
`/api/master/` and `/api/<Desktop version>/`. `/api/latest/` links to the highest
documented stable Desktop version. `/api/master/` documents unreleased code.

The [Rustdoc workflow](../../.github/workflows/rustdoc.yml) builds from the
standalone FFI workspace without resolving the private tracking dependency.
The website imports the workflow's master Actions artifact and the versioned
Desktop release archives. To publish documentation for an existing stable
release, run the workflow manually with the release's version and its matching
`odyssey-desktop-vX.Y.Z` tag. This publishes only the documentation; application
and firmware binaries are not republished.

To build the documentation locally, enter the development shell and run:

```sh
cargo doc --locked --offline --manifest-path sdk/odyssey-hub-client-ffi/Cargo.toml \
  --no-deps -p odyssey-protocol -p odyssey-hub-client --open
```

The workflow checks the FFI and UniFFI docs for repeated `Since` labels on
weekly builds, and on pull requests and pushes to `master` that touch either SDK
or its dependencies. On pull requests the check is read-only. On `master`, the
workflow copies the public Rust docs before building the SDK pages to keep them
out of the website archive. Release builds check only the two published Rust
crates.

To check both SDKs locally, run these commands from the repository root:

```sh
cargo doc --locked --offline --manifest-path sdk/odyssey-hub-client-ffi/Cargo.toml \
  --target-dir target --no-deps --lib -p odyssey-hub-client-ffi
cargo doc --locked --offline --manifest-path sdk/odyssey-hub-client-uniffi/Cargo.toml \
  --target-dir target --no-deps --lib -p odyssey-hub-client-uniffi
python3 .github/scripts/check-rustdoc.py target/doc ohc ohc_uniffi
```

## SDK publication

The website copies [`docs/sdk/`](../sdk/index.md) during its build.

## Writing SDK pages

Pages are GitHub-flavored Markdown and must read well here on GitHub. The site
turns a few conventions into richer components, and on GitHub those same
conventions fall back to plain Markdown.

| Write | GitHub shows | The site shows |
|---|---|---|
| A single `# Title` at the top | The heading | The page title |
| `<!-- order: 2 -->` above the title | Nothing | Position in the sidebar |
| `<!-- sidebar-label: Overview -->` | Nothing | Sidebar text, when it should differ from the title |
| `<!-- description: One sentence. -->` | Nothing | Search and link previews |
| `> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!CAUTION]` | An alert | A callout |
| `![Alt text](./images/name.svg "Caption")` on its own line | The image | The diagram inline, themed for light and dark mode, with the caption |
| `<!-- tabs: lang -->`, then `**Label**` lines each followed by content, then `<!-- /tabs -->` | Each label and its content in turn | Tabs. Pages using the same key (`lang`) remember the reader's choice |
| `<!-- cards -->`, a list of `- [Title](./page.md): description`, then `<!-- /cards -->` | The list | Link cards |
| `<!-- steps -->`, a numbered list, then `<!-- /steps -->` | The list | Numbered steps |

Also follow these rules:

Link to other pages with relative paths and the `.md` extension, as in
`[Zeroing](./zeroing.md)`. The site rewrites them. Anything outside `sdk/` gets
a full GitHub URL.

Keep raw HTML, curly braces, and `<` out of prose, because the site compiles
pages as MDX. Put them in backticks.

Put API details in doc comments, next to the items they describe. These pages
explain concepts and show how the pieces fit together.

## Diagrams

The SVGs in `sdk/images/` come out of
[`sdk/images/generate.py`](../sdk/images/generate.py). To change a diagram,
edit the script and rerun it. Do not edit the SVGs directly. The script's header lists
what it needs. The colors come from CSS variables
(`--oa-dg-fg`, `--oa-dg-accent`, …) so the site can theme them. When GitHub
shows a diagram as a plain image, it falls back to light or dark colors by
`prefers-color-scheme`. New diagrams follow the same pattern: no external fonts,
no `id` attributes, and one root `class="odg"`.
