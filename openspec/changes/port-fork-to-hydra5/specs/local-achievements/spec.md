# Local achievements

## ADDED Requirements

### Requirement: Detection and storage without an account
Signed out, the launcher SHALL load achievement definitions, detect unlocks from game files, notify the user and keep the unlocks after a restart.

#### Scenario: Unlock and restart
- **WHEN** a game unlocks an achievement and the launcher restarts
- **THEN** the achievement shows as unlocked with its time

### Requirement: Reset
The user SHALL be able to reset the achievements of a game, and the reset SHALL NOT delete files outside the prefix, the game folder and, for a classic, the trophy files of its emulator.

#### Scenario: Linked achievement folder
- **WHEN** the achievement folder is a link to another folder of the home
- **THEN** the reset leaves that folder intact

### Requirement: RetroAchievements with a user key
RetroAchievements progress SHALL work with the user's own Web API key and without a Hydra account.

#### Scenario: Valid key
- **WHEN** the user enters a valid key in desktop or Big Picture settings
- **THEN** progress of a matched ROM loads
