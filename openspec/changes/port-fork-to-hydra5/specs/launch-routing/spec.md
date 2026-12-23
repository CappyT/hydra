# Launch routing

## ADDED Requirements

### Requirement: One route for untrusted programs
Every program whose binary, arguments or input files come from a download, a game folder, a prefix or a remote server SHALL start through the sandbox. This covers games, game installers, Wine and Proton runs, prefix creation, winetricks, recompiled ports, their ROM tools and self-extracting releases. Emulator binaries are the only exemption, apart from the user's own off switch for a game.

#### Scenario: Tray
- **WHEN** the user clicks a recent game in the tray
- **THEN** it starts exactly as from the library, in the sandbox

#### Scenario: Installer
- **WHEN** the user runs a downloaded installer and umu fails
- **THEN** no fallback runs it outside the sandbox and no desktop handler opens it

#### Scenario: Windows program with no runtime
- **WHEN** umu and Wine both fail for a `.exe`
- **THEN** the launch fails with a message and the file is not executed directly

### Requirement: Steam games stay in the sandbox
A game of a Steam library SHALL start through the sandbox and SHALL NOT be handed to the Steam client.

#### Scenario: Steam library executable
- **WHEN** the user starts a game whose executable is in a Steam library
- **THEN** no `steam://` link is opened

### Requirement: Emulator exemption
The launcher SHALL run, unsandboxed, only an emulator that it installed, that a system location provides or that the user picked. It SHALL NOT execute or select an emulator found in a download folder.

#### Scenario: Planted emulator
- **WHEN** a download contains an executable named `rpcs3`
- **THEN** emulator detection neither runs it nor offers it

### Requirement: Enforced single route
The build SHALL fail when code starts a process outside the reviewed list of start points.

#### Scenario: New spawn after an upstream merge
- **WHEN** an upstream merge adds a direct process start, or a blanket exception from the lint
- **THEN** the lint step fails

### Requirement: Browser engine outside the launcher
Web pages of download hosts SHALL be shown only by a separate sandboxed program. The launcher process SHALL NOT load a browser engine.

#### Scenario: Libraries of the launcher
- **WHEN** the libraries of the launcher process are listed
- **THEN** WebKitGTK is not among them

### Requirement: No privilege elevation
The launcher SHALL NOT ask for root rights.

#### Scenario: Close a game that cannot be signalled
- **WHEN** closing a game fails with a permission error
- **THEN** the launcher reports the failure and does not call pkexec
