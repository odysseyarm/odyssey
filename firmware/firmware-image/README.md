# Firmware image format

`firmware-image` defines the integrity header that bootloaders and host tools
share, and the streaming check that verifies a payload against it. The header
detects damaged, truncated, and wrong-role images. It does not authenticate the
publisher: these images carry no signature.

## Header

The header is 56 bytes, little endian.

| Bytes | Content |
|---|---|
| 0..18 | Domain tag `ODYSSEY-FW-IMG-V1` with a trailing zero byte |
| 18 | Image role (`Component`) |
| 19..23 | Payload size as `u32` |
| 23..55 | SHA-256 of the payload |
| 55 | Reserved, zero |

A verifier rejects an unknown domain tag, a role other than the one the slot
expects, a payload shorter or longer than the stated size, and a digest
mismatch.

## Where the header lives

- **USB DFU:** the host sends the header and then the payload. The bootloader
  verifies the payload before it activates the image.
- **Radio OTA:** the host sends the payload alone. The device hashes the staged
  flash read-back and builds the header itself.
- **Lite1 slots:** the header is stored at the start of the slot, followed by
  erased padding up to offset 512. The payload starts at offset 512, and the
  program is linked for that address. Stage1 checks the stage2 slot and stage2
  checks the application slots on every boot.
- **Legacy ATS Lite and marker slots:** the slot stores the payload alone. The
  header is checked during the USB download.

## Manufacturing record

[Provisioning](../README.md#provision-a-production-unit) writes one record at
the start of `flash.manufacturing` on Lite1 and marker boards. This record
is separate from the image header and does not belong in `merged.hex`.
The [record format](src/manufacturing.rs) occupies 256 bytes. The application
borrows the USB string directly from flash without decoding the factory metadata.

| Bytes | Content |
|---|---|
| 0..7 | USB label prefix `ODY-SN:` |
| 7..71 | Product serial, padded with zeros |
| 71 | Product code: `1` for Lite1 or `2` for a marker board |
| 72 | Record format version `1` |
| 73 | CBOR offset in bytes, `75` when no later fixed fields exist |
| 74 | CBOR length in bytes, excluding padding |
| 75..offset | Later fixed fields for readers without a CBOR decoder |
| offset..252 | CBOR metadata, then zero padding |
| 252..256 | Little-endian IEEE CRC-32 of bytes `0..252` |

The CBOR map uses integer keys `0` for hardware revision, `1` for batch, and
`2` for manufacture date. Each value is a text string. Encode the metadata as a
definite-length map whose keys are unsigned integers that appear once, as in
[RFC 8949 core deterministic encoding](https://www.rfc-editor.org/rfc/rfc8949#section-4.2.1).
The programmer rejects a map with a repeated key or an indefinite length.
Add optional fields under unused keys. Keep the existing keys and types so the
programmer can validate a backup and preserve the original bytes, including
unknown fields. Reprovisioning with the same serial, revision, batch, and date
keeps the stored record, so fields from a later writer survive.

Bump the format version only when bytes `0..75` or the checksum change
meaning. Add a fixed field at the end of the existing fixed fields, starting at
`75` for the first one, and move the CBOR offset past it. Each field keeps its
offset after that. A reader uses a field only when the CBOR offset lies past
the field's end. The current writer emits offset `75` with no fixed extensions.
Firmware that does not know a field still validates the record and serves the
serial.

The application checks the product, format version, metadata length, checksum,
and tagged serial before it offers the USB string. The CRC detects corruption.
It does not authenticate the board or authorize an update.

## Signed firmware

Future signed batches are intended to use post-quantum signatures and a signed
key policy in flash. Unsigned firmware reserves policy space but implements
neither signature verification nor policy updates. Installing a verifier
requires physical stage1 reprovisioning; OTA cannot add one to unsigned units.
The [provisioning documentation](../README.md#lite1-provisioning-and-image-integrity)
describes the reserved regions and delegated policy-management requirements.
These choices remain open:

- **Where the signature goes.** One option is a trailer at the end of the
  payload, which the header's size and SHA-256 cover, so units without a
  verifier and both transfer paths carry it unchanged. The other is a Lite1
  prefix larger than 512 bytes, reserved and erased on unsigned images. Today's
  verifiers require the bytes after the header to be erased, so a reserved
  prefix needs that check relaxed first. Either keeps one binary per release
  for units with and without a verifier.
- **The signature algorithm.** ML-DSA signatures are 2,420, 3,309, and 4,627
  bytes for parameter sets 44, 65, and 87 (FIPS 204), and the signed digest must
  be at least as strong as the signature. A second, classical signature is
  optional.
- **The policy representation.** Root public keys in stage1 authorize delegation
  to replaceable policy-management keys, so the root private keys need not
  remain available for subsequent policy changes. Firmware-signing keys have
  no implicit management authority. The policy can list signing keys in full,
  or list their hashes with each image carrying its key. Its persistent format,
  thresholds, rollback protection, and power-safe update protocol remain to be
  designed.

The room left in each slot has not been measured against these sizes. Legacy
ATS Lite and marker slots store no header, so a verifier for those boards also
needs a stored payload length.
