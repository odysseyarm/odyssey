# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Stage 2 checks both vector tables but hashes only the selected application on a normal boot. If a trial fails verification, it verifies the confirmed application before rollback. If the confirmed application fails verification, the device enters USB recovery.
