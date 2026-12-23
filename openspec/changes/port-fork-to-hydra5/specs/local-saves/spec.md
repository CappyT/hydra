# Local saves

## ADDED Requirements

### Requirement: Backup exchange with the Electron fork
Backups SHALL use the layout, the metadata and the storage backends (local folder, rclone) of the Electron fork, so each application can list and restore backups of the other.

#### Scenario: Backup from the Deck
- **WHEN** a Steam Deck with the Electron fork wrote the newest backup
- **THEN** this launcher lists it with its host name and can restore it

### Requirement: Restore before launch, back up after close
With automatic backup on, the launcher SHALL look for a newer backup before the game starts and SHALL create a backup after the game ends.

#### Scenario: Newer remote backup
- **WHEN** the newest backup is newer than the sync marker and this device has no unsynced play
- **THEN** it is restored before the game starts

#### Scenario: Backend offline
- **WHEN** the backend cannot be listed
- **THEN** the user gets a notification, the game starts and the next launch treats a newer backup as a conflict

### Requirement: Never overwrite saves on doubt
A first-run restore SHALL happen only when a completed scan found zero save files. Any error or doubt SHALL keep the local saves.

#### Scenario: Scan fails on first run
- **WHEN** no sync marker exists and the scan fails
- **THEN** the newest backup becomes the baseline and nothing is restored

### Requirement: Keep both on conflict
When this device has unsynced play and another device has a newer backup, the local saves SHALL first be stored as a protected backup, then the newer backup is restored. When the protected backup fails, nothing is restored.

#### Scenario: Crash and play elsewhere
- **WHEN** a session crashed here and the user then played on another device
- **THEN** both versions exist after the next launch and the user is told

### Requirement: Retention
After each backup the launcher SHALL keep the newest N unprotected backups and all protected backups. N is 10 unless the user sets it globally or per game.

#### Scenario: Protected backup
- **WHEN** retention runs
- **THEN** no protected backup is deleted

### Requirement: Contained scan and restore
A backup SHALL NOT include files reached through a link out of the save location. A restore SHALL write only into the prefix or the sandbox home of the game, whatever the backup metadata says. For a classic it SHALL write only into the save folder that the user chose for that game, and without one it SHALL make no automatic backup and tell the user.

#### Scenario: Linked secret
- **WHEN** a game replaces a save file with a link to `~/.ssh/id_ed25519`
- **THEN** the backup does not hold the key

### Requirement: Emulator saves without an account
The launcher SHALL store, list, rename, restore and delete backups of PS1 and PS2 memory card saves and of PSP, GameCube and Wii saves on the local disk, without an account. It SHALL read the backups that version 4.4.4 made.

#### Scenario: Backup of a memory card save
- **WHEN** the user backs up a save of a PS2 memory card without an account
- **THEN** the backup is in the backup folder and in the list, and no server gets it
