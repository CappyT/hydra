# Release integrity

## ADDED Requirements

### Requirement: Origin of bundled binaries
Every third-party binary in a release SHALL come from a pinned official release with a verified SHA-256, or SHALL be built from pinned source by the fork's CI. A shared library MAY come from the signed packages of the distribution of the build image, which bring its security updates; `libdav1d` runs only in the closed sandbox. No release SHALL contain a binary that upstream committed.

#### Scenario: Torrent library
- **WHEN** CI builds a release
- **THEN** the torrent library in it was compiled in that CI from the pinned source

### Requirement: No unpinned runtime binaries
The launcher SHALL NOT download and run its own tools at run time without a hash pinned in the release. Emulators and recompiled ports that the user installs are the exception: a port runs in the sandbox. A runtime that a program downloads inside the sandbox, such as the Proton of umu, is untrusted like a game.

#### Scenario: New umu release
- **WHEN** umu publishes a new version
- **THEN** the launcher keeps the version of its release

### Requirement: Signed updates from the fork
The launcher SHALL install only updates that carry a valid signature of the fork's key. A build without a key SHALL NOT update. The launcher SHALL trust one spare key for a key change. Environment variables SHALL NOT change the feed or the key.

#### Scenario: Upstream release feed
- **WHEN** the Hydra API announces a newer upstream version
- **THEN** the launcher does not download it

#### Scenario: Unsigned manifest
- **WHEN** the feed serves a manifest without a valid signature
- **THEN** no update is downloaded
