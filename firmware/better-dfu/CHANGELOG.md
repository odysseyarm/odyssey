# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

<!-- next-header -->
## Unreleased - ReleaseDate

- changed: Do not reset in the GetStatus request
- Allow enabling the `application` and `dfu` feature at the same time
- Scope DFU-mode class requests and alternate settings to the DFU interface.
- Return exactly six status bytes and reject undersized response buffers.
- Reject download payload lengths that do not match the control request.
- Erase the first sector for every download with the `embassy-boot` updater. A download after one that was aborted in its first block was written over unerased flash. Needs `embassy-boot` 0.7 with `erase_dfu`.
- Keep the selected alternate setting after `DFU_ABORT` and `DFU_CLRSTATUS`. The next download went to the application, although USB still had the other setting selected.
- Add `take_dfu_request`, so that an application's request for DFU counts for one start.

## 0.2.0 - 2025-08-27

- First release with changelog.
