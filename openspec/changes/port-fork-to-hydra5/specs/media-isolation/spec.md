# Media isolation

## ADDED Requirements

### Requirement: Native decoders run isolated
Video and AVIF data SHALL be decoded only in a process without network, home folder, session sockets and capabilities. The launcher process SHALL NOT load the video or AVIF decoder libraries. Sounds of downloaded themes SHALL follow the same rule.

#### Scenario: Decoder compromise
- **WHEN** the decoder process is under hostile control
- **THEN** it can return only pixels, audio samples, timing values and requests for byte ranges of media that the launcher already opened

#### Scenario: Launcher binary
- **WHEN** the libraries of the launcher process are listed
- **THEN** FFmpeg and dav1d are not among them

### Requirement: Bounded frames
The launcher SHALL check the size, the stride and the count of every frame against limits that it chose before the decode, and SHALL stop the decoder on a violation.

#### Scenario: Oversized frame
- **WHEN** the decoder announces a frame larger than the agreed limit
- **THEN** the launcher stops it and shows the placeholder

### Requirement: Off without isolation
When the isolated decoder is not available, video and AVIF SHALL be off and other images SHALL work.

#### Scenario: No bwrap
- **WHEN** bwrap is missing
- **THEN** trailers show the poster image and no decoder runs in the launcher
