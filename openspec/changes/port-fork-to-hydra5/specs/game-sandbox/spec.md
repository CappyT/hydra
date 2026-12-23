# Game sandbox

## ADDED Requirements

### Requirement: Filesystem and process isolation
A sandboxed process SHALL see only read-only system files, its own persistent home, its game folder, its prefix and the paths the user added. It SHALL NOT see the real home, host processes, host shared memory or host IPC objects, unless the user shared IPC for that game.

#### Scenario: Host secret
- **WHEN** a sandboxed process opens a file of the real home that no bind covers
- **THEN** the open fails

#### Scenario: Launcher ends
- **WHEN** the launcher process ends for any reason
- **THEN** every sandboxed process ends

#### Scenario: Launch task ends
- **WHEN** the internal task that started a game finishes while the launcher runs
- **THEN** the game keeps running

### Requirement: System call filter
A sandboxed process SHALL run under a system call filter. The default level is medium. The levels low, medium and high, the per-game override, the per-game off switch and the per-game audit mode SHALL block the same calls with the same errors as the Electron fork at version 4.4.4.

#### Scenario: Filter parity
- **WHEN** the filter is built for any level and mode
- **THEN** its bytes equal the bytes that the Electron fork builds for that level and mode

#### Scenario: Filter cannot be installed
- **WHEN** the filter file cannot be written or read
- **THEN** the program does not start

### Requirement: Network isolation and egress policy
Network isolation SHALL be on by default. A sandboxed process SHALL NOT reach any address of the host. Without the local-network permission it SHALL NOT reach private, link-local, CGNAT or multicast ranges, or networks that the host routes. Internet access and DNS SHALL work.

#### Scenario: Host service
- **WHEN** a sandboxed process connects to a host service on any host address
- **THEN** the connection is refused

#### Scenario: Policy cannot be loaded
- **WHEN** isolation is on and pasta, the address list or the egress policy is not available
- **THEN** the program does not start and the user sees the reason

#### Scenario: Interface-bound socket
- **WHEN** the nft policy is active and a process binds a socket to an interface and sends to the local network
- **THEN** the traffic is rejected

### Requirement: Permissions denied by default
Local network, microphone and camera SHALL be denied by default. Each has a global default and a per-game value, and the per-game value wins in both directions. Without the microphone permission the process SHALL be able to play audio and SHALL NOT record audio or load audio modules.

#### Scenario: Recording without permission
- **WHEN** a game without the microphone permission opens a recording stream
- **THEN** the stream is refused and playback still works

### Requirement: Identity and environment
A sandboxed process SHALL receive only allowlisted environment variables and a machine id that is stable per game and different from the host's. Launch-option variables SHALL apply only to the final program inside the sandbox.

#### Scenario: Exported secret
- **WHEN** the launcher runs with a secret in its environment
- **THEN** no sandboxed process can read it

#### Scenario: Preload in launch options
- **WHEN** the launch options set `LD_PRELOAD`
- **THEN** no process outside the final program loads that library

### Requirement: Bind path refusal
The launcher SHALL refuse a writable bind that, after symlink resolution, is the filesystem root, an ancestor of the home, a runtime or kernel path, launcher state, a credential or tool folder, or a hidden home path that is not a known game location.

#### Scenario: Symlink to a hidden folder
- **WHEN** a game folder is a symlink to `~/.config/autostart`
- **THEN** the launch is refused with a message

#### Scenario: Link planted in the own home
- **WHEN** a game leaves links in its own home, so that its folder would be mounted over a system folder at the next start
- **THEN** the next start is refused, or the program runs with every protection

#### Scenario: Folder swapped during the start
- **WHEN** a running program replaces a folder with a link while another program starts with it
- **THEN** the start uses the checked folder or is refused

#### Scenario: Records changed after the link
- **WHEN** a game left a link in its folder, and its download record goes away or the user picks another executable
- **THEN** a start with a path through that link is still refused

#### Scenario: Read-only folder that another game can write
- **WHEN** another sandbox exchanges a Proton folder with a link to a folder of the user during a start
- **THEN** the program never sees the folder of the user

#### Scenario: Program beside other downloads
- **WHEN** the executable is directly in or above a folder that holds the download of another game, or a game that runs without the sandbox
- **THEN** the start is refused with a message that asks for a folder of its own

#### Scenario: Port in a folder that a game wrote
- **WHEN** a game left links in a folder, and the user installs a port there or gives a port a ROM from there
- **THEN** the launcher writes, deletes and copies nothing behind these links

#### Scenario: Folder swapped while the launcher works
- **WHEN** a running game exchanges a folder with a link while the launcher starts a download, an extraction or an install there
- **THEN** the launcher refuses the work or works in the real folder of the game

#### Scenario: Launcher of a game above its program
- **WHEN** a launcher in the top folder and the program below it are two entries of the library, both with the sandbox
- **THEN** both start

#### Scenario: Emulator in a folder that a download wrote
- **WHEN** a download or a game could write the file of an emulator
- **THEN** the launcher does not start this emulator

#### Scenario: Game beside the launcher
- **WHEN** a game is directly in the folder that holds the AppImage of Hydra, or directly on the desktop
- **THEN** the start is refused with a message that names the reason

#### Scenario: Download with the name of a folder of the user
- **WHEN** a download has the name of a folder or file that is there already and that Hydra did not make
- **THEN** the download is refused and nothing in it changes

#### Scenario: Torrent with links
- **WHEN** the metadata of a torrent has a symbolic link
- **THEN** the download is refused before a file is written

#### Scenario: Link left by a game that ended
- **WHEN** a game replaced its prefix with a link to a folder of the user, and its installer, a prefix tool or another game starts with that path
- **THEN** the start is refused with a message that names the link

### Requirement: No inherited channels
A sandboxed process SHALL inherit no file descriptor except its standard streams. The start SHALL be refused when another one is open. It SHALL reach no session bus, container socket or launcher socket.

#### Scenario: Launcher instance socket
- **WHEN** a sandboxed process with network isolation off looks for the launcher's single-instance socket
- **THEN** it cannot connect to it

### Requirement: Off switch
The sandbox SHALL be on by default. The user SHALL be able to turn it off for one game or globally, and the per-game value wins. No import default, remote value or program SHALL turn it off. Extraction, helpers and save scans SHALL have no off switch.

#### Scenario: Global switch off, game switch on
- **WHEN** the global switch is off and the game's own switch is on
- **THEN** that game starts in the sandbox

### Requirement: Set-up result
A launch SHALL report success only after every protection is active. A set-up failure SHALL show its reason and SHALL NOT start another runtime.

#### Scenario: pasta fails after the start
- **WHEN** pasta ends during the set-up inside the sandbox
- **THEN** the program does not run, Wine is not tried and the user sees the reason

### Requirement: Nested display
When gamescope is present and no gamescope session is active, a game SHALL run in gamescope at the resolution and refresh rate of the display, with a per-game switch. On a Wayland session the game SHALL then not see the X11 server of the session.

#### Scenario: Gaming mode
- **WHEN** the launcher runs inside a gamescope session
- **THEN** no second gamescope starts
