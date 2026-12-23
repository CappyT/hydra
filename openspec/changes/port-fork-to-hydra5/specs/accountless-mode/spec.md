# Accountless mode

## ADDED Requirements

### Requirement: One switch
One build-time switch SHALL force the signed-out state everywhere, also when an imported profile holds a session or user details. No request SHALL carry a session token.

#### Scenario: Imported session
- **WHEN** the imported Electron profile holds a session token
- **THEN** the launcher is signed out and sends no token

### Requirement: No account surface
No desktop or Big Picture screen SHALL show sign-in, subscription, Hydra Cloud, friends, chat, leaderboards, checkout, Recap or support chat.

#### Scenario: Screen sweep
- **WHEN** every route of the desktop and Big Picture interface is opened
- **THEN** none shows an account or subscription element

### Requirement: Remote flags cannot enable gated features
A feature flag served by the API SHALL NOT enable an account feature or a feature that this change keeps off.

#### Scenario: Flag served as on
- **WHEN** the API serves `RECAP_2026_TAKEOVER` as on
- **THEN** nothing changes in the interface

### Requirement: No telemetry
The launcher SHALL NOT send analytics, crash reports or update health reports, and environment variables SHALL NOT enable them.

#### Scenario: Start with analytics variables
- **WHEN** the launcher starts with the analytics variables set
- **THEN** it contacts no analytics host

### Requirement: Local features without an account
Collections, pins, favourites, SteamGridDB artwork with the user's key, and download sources SHALL work signed out.

#### Scenario: New collection
- **WHEN** the user creates a collection, orders it and restarts the launcher
- **THEN** the collection and its order are kept

### Requirement: Local screenshots
The user SHALL be able to take screenshots of a running game, look at them and delete them without an account. The launcher SHALL offer no upload and SHALL show no pictures of other users.

#### Scenario: Shortcut in a sandboxed game
- **WHEN** the user presses the screenshot shortcut while the window of a sandboxed game is active
- **THEN** a picture of that window alone is in the screenshots folder and on the page of the game
