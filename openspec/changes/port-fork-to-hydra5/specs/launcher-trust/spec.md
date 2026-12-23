# Launcher trust

## ADDED Requirements

### Requirement: Safe access to hostile folders
When the launcher reads or writes a folder that a sandboxed process can write, it SHALL NOT follow a link out of that folder, SHALL NOT block on a special file and SHALL read a bounded amount. A file that the launcher only parses, such as an achievement file, MAY be read through a link: its content reaches no other program.

#### Scenario: Pipe as achievement file
- **WHEN** a game replaces an achievement file with a named pipe
- **THEN** the achievement watcher skips it and keeps working

#### Scenario: Planted link before a write
- **WHEN** a port replaces its configuration file with a link to `~/.bashrc` and the launcher saves settings
- **THEN** `~/.bashrc` does not change

### Requirement: Port folders are not shared with a live port
The launcher SHALL NOT write into the folders of a recompiled port while a process of that port runs. The ROM choice SHALL be stored outside the port folder, and the user's ROM SHALL NOT be hard-linked into it.

#### Scenario: Trophy reset during play
- **WHEN** the user resets trophies while the port runs
- **THEN** the launcher writes nothing in the port folder until the port ends, and resets the trophies then

### Requirement: Process data never selects what runs
The launcher SHALL NOT store an executable path, a prefix or a launch option taken from a process that is in another process namespace, and SHALL NOT take a prefix from any process.

#### Scenario: Forged process
- **WHEN** a sandboxed game renames itself to the executable name of another library game
- **THEN** no game record changes

### Requirement: Running state comes from the launcher
The launcher SHALL decide that a sandboxed game runs from the sandbox it started, not from names or paths that the game reports.

#### Scenario: End of a game
- **WHEN** the sandbox of a game ends
- **THEN** the game counts as closed, whatever processes with its name run elsewhere

#### Scenario: Installer window
- **WHEN** an installer or a prefix tool of a game runs
- **THEN** no playtime is added and no backup starts when it ends

### Requirement: Names from a server are not paths
An id, a file name or a folder name that a server or a torrent gives SHALL NOT select a path outside the folder that the launcher chose for it, and SHALL NOT add a line to a file that the desktop or a tool runs.

#### Scenario: Download named after the folder above
- **WHEN** a host names a download `...zip` and the user removes it later
- **THEN** nothing is written to or deleted from the folder above the downloads

#### Scenario: Hostile game id
- **WHEN** the API gives a game whose id holds `../` or a line break
- **THEN** the game is not added to the library

### Requirement: Links and deep links
The launcher SHALL open only `http` and `https` links outside itself, and SHALL open only folders in the file manager. A deep link SHALL start a game only through the sandboxed route and SHALL NOT carry a path or launch options.

#### Scenario: File link in a readme
- **WHEN** remote text holds a link to `file:///home/user/x.desktop`
- **THEN** a click opens nothing
