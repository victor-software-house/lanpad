## ADDED Requirements

### Requirement: Keys arrive in order

The Windows computer SHALL apply key presses and releases in the order the Mac captured them.

#### Scenario: Fast typing

- **WHEN** the user types "ab" quickly
- **THEN** the Windows computer receives "a" before "b"

### Requirement: Contacts heal after loss

The Windows computer SHALL converge to the latest trackpad state after a lost update, without any update being resent.

#### Scenario: Lost final lift

- **WHEN** the update that lifts the last finger is lost
- **THEN** the Windows computer shows no finger down within 50 ms of the lift

### Requirement: Stale input is never replayed

The Windows computer SHALL drop a key press older than the age limit, and SHALL apply every key release.

#### Scenario: Stalled press

- **WHEN** a key press arrives older than the age limit
- **THEN** the Windows computer does not press the key, releases everything once, and presses again only the keys the Mac reports as held

### Requirement: Nothing waits for a lost connection

The Mac SHALL keep no input while disconnected, and SHALL send none of it after reconnecting.

#### Scenario: Reconnect after a drop

- **WHEN** the connection drops, the user types, and the connection returns
- **THEN** the Windows computer receives none of the keys typed while disconnected

### Requirement: A dead link is noticed without polling

lanpad SHALL detect a closed connection, a restarted peer and a local link change without a sub-second poll.

#### Scenario: Peer powered off while the Windows computer has focus

- **WHEN** the Windows computer loses power while it receives input
- **THEN** the Mac takes input back within one second
