# Supplementary license notices

This directory supplies license text for crates whose resolved source has no
license file. For every other crate, `collect-cv-notices.py` reads the license
files from the exact sources that Cargo resolved.

`eskf-MIT.txt` supplies the MIT permission text and credits Jørgen Nordmoen and
contributors. The fork's manifest and the
[upstream manifest](https://github.com/nordmoen/eskf-rs/blob/master/Cargo.toml)
declare `MIT OR Apache-2.0` and name Jørgen Nordmoen as the author. The original
source has no copyright year, so this notice does not give one. Odyssey
uses the MIT option for redistribution. The fork also carries this notice in
`third_party/eskf/LICENSE-MIT` in the private repository.

`convert_case-MIT.txt` supplies the standard MIT permission text and credits
David Purdum, the author named in the
[locked 0.4.0 manifest](https://github.com/rutrum/convert-case/blob/300d9eef9e8c970e15f324afbc3df8b6a4ebbf71/Cargo.toml).
That source declares MIT but supplies neither a license file nor a copyright
year. The notice therefore uses the declared author's name without a year.
It does not copy the dated notice from a different upstream revision.

## Update the bundled notices

Before you start, make sure Cargo's source cache contains the resolved
dependencies.

1. Save the output of `cargo metadata --locked --format-version 1` from each of
   these workspaces: the public workspace, `firmware/lite1`,
   `firmware/legacy-atslite`, and the private `odyssey-cv` workspace.
2. Run `tools/collect-cv-notices.py` with those four JSON paths, and redirect its
   output to `THIRD_PARTY_NOTICES.txt`.
3. Make sure the public and private copies of the generated notice are identical.

The collector follows normal dependency edges, including target-specific edges
and procedural macros. It excludes development and build-script-only edges.
It preserves supplementary copyright and NOTICE files, libm's per-file
copyright notices, and the additional Unicode license. It stops when a license
expression or a missing notice needs review.

`lambda-twist` uses MPL-2.0. Its notice identifies the public source download for
the exact version, and the resolved source must match that download. If you
change any MPL-covered file locally, publish the changed files under the MPL and
update the source location before you distribute the binary. Unrelated private
Odyssey code does not have to be published.

This notice collection covers the `odyssey-cv` dependency tree. Other Odyssey
dependencies and separately packaged native libraries have their own notice
requirements.
