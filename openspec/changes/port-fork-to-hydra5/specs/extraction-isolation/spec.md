# Extraction isolation

## ADDED Requirements

### Requirement: Sandboxed archive tools
Listing, reading and extracting an archive SHALL run without network, without the home folder, with the archive volumes read-only and with only the destination writable. In-place extraction SHALL follow the same rule, with the archive volumes writable. Without the sandbox tool, extraction SHALL fail.

#### Scenario: No bwrap
- **WHEN** bwrap is missing and a download finishes
- **THEN** extraction fails with a message and no archive tool runs

### Requirement: No link leaves the destination
After every extraction step, and before the next step writes, the destination SHALL hold no symbolic link that is absolute or resolves outside it.

#### Scenario: Nested archive
- **WHEN** an outer archive plants a link to the home folder and a nested archive writes through it
- **THEN** the link is gone before the nested archive is extracted

#### Scenario: Destination is a link
- **WHEN** a game left a link in the place of the destination of a later extraction
- **THEN** the extraction is refused and nothing is written behind the link

### Requirement: Bounded listing
Listing an archive SHALL stop at a fixed time and output size.

#### Scenario: Endless listing
- **WHEN** an archive makes the tool print without end
- **THEN** the listing fails within the limit
