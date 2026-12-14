## ADDED Requirements

### Requirement: Bulk data never delays input

Clipboard and screenshot transfers SHALL stay under a byte-rate cap below the link capacity, and SHALL never delay input.

#### Scenario: Large copy during typing

- **WHEN** a large image transfers while the user types
- **THEN** key delay stays within its usual range

### Requirement: Clipboard moves on paste

A copy SHALL announce only its formats, and the data SHALL move when the other side pastes.

#### Scenario: Copy without paste

- **WHEN** the user copies on the Mac and never pastes on the Windows computer
- **THEN** no clipboard data crosses the link

### Requirement: Screenshots land at once

A screenshot taken on the Mac for the Windows computer SHALL move without waiting for a paste.

#### Scenario: Screenshot shortcut

- **WHEN** the user takes a screenshot for the Windows computer
- **THEN** the Windows computer has the image without a paste
