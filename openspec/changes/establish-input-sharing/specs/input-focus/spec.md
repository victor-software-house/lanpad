## ADDED Requirements

### Requirement: One owner decides focus

The Mac SHALL be the only side that decides whether the Mac or the Windows computer receives input.

#### Scenario: Crossing with an open connection

- **WHEN** the pointer crosses the shared edge and the connection is open
- **THEN** the Windows computer receives input and the Mac cursor is hidden

#### Scenario: Crossing with no connection

- **WHEN** the pointer crosses the shared edge and no connection is open
- **THEN** the Mac keeps input and every event reaches Mac applications

### Requirement: Focus returns to the Mac

The Mac SHALL take input back on any of three events.
The pointer on Windows reaches the return edge, the user presses the release gesture, or the connection closes.

#### Scenario: Return edge

- **WHEN** the Windows computer reports that its pointer pushes against the return edge
- **THEN** the Mac cursor appears at the matching point of the Mac edge

#### Scenario: Connection lost while the Windows computer has focus

- **WHEN** the connection closes while the Windows computer receives input
- **THEN** the Mac receives input at once

### Requirement: Losing focus releases everything

The Windows computer SHALL release every key, button and contact it holds for lanpad when focus returns to the Mac or the connection closes.

#### Scenario: Key held during a disconnect

- **WHEN** a key is down on the Windows computer and the connection closes
- **THEN** the Windows computer releases that key
