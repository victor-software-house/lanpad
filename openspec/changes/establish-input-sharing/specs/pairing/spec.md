## ADDED Requirements

### Requirement: Pairing is one command

The Mac SHALL pair with a Windows computer it reaches by SSH through one command.
Pairing SHALL show no prompt on either screen and SHALL need no tool beyond lanpad.

#### Scenario: First pairing

- **WHEN** the user runs the pair command with the Windows computer's host name
- **THEN** each side stores the other's public key and the next connection succeeds

### Requirement: Only paired machines connect

Each side SHALL accept a connection only from the key it stored when pairing.

#### Scenario: Unknown key

- **WHEN** a machine with an unknown key connects
- **THEN** the connection is refused before any input is applied
