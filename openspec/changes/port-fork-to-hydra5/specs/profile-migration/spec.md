# Profile migration

## ADDED Requirements

### Requirement: One-way takeover
The first start SHALL import the Electron profile and take over its games, prefixes, sandbox homes and backups in place. Before the import the user SHALL confirm that saves and prefixes do not go back. The import SHALL NOT change the database of the Electron app.

#### Scenario: Confirmation
- **WHEN** the first start finds an Electron profile
- **THEN** nothing is imported before the user confirms

#### Scenario: Refusal
- **WHEN** the user declines the import
- **THEN** the launcher ends and no file changes

#### Scenario: Interrupted import
- **WHEN** the import stops before its end
- **THEN** the next start repeats it from the unchanged source

### Requirement: No use at the same time
The launcher SHALL refuse the import and the start while the Electron app runs on the imported profile.

#### Scenario: Electron app is open
- **WHEN** the user starts the launcher while the Electron app runs
- **THEN** the launcher shows the reason and ends

### Requirement: Fork settings survive
Sandbox, permission, seccomp, network, gamescope, backup and collection settings of the Electron fork SHALL apply after the import, per game and globally.

#### Scenario: Hardened game
- **WHEN** a game has seccomp level high in the Electron profile
- **THEN** it starts with level high after the import

### Requirement: Saves and sync history continue
After the import a game SHALL find its saves. The device identity, the sync markers and the backup location SHALL stay the same, so the import itself causes no conflict and no restore.

#### Scenario: First launch after the import
- **WHEN** a synced game starts for the first time after the import and no other device has a newer backup
- **THEN** its saves are unchanged and no protected backup is created
