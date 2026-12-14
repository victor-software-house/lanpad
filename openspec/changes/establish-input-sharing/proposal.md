# Establish input sharing

## Motivation

lanpad lets one Mac's keyboard, trackpad and mouse drive a Windows computer on the same local network.
The first prototype works most of the time, but it locked input twice on 2026-12-13.

Both times the Mac and Windows each believed a different side had focus.
Two components each owned focus, and neither was tied to the connection.

This change sets the behaviour and the interfaces before any code is written in this repository.

## Changes

- One focus owner on the Mac, tied to the connection: a closed connection returns focus to the Mac and releases everything on the Windows computer.
- Keys travel in order on a reliable stream of QUIC (the transport protocol).
- Trackpad contacts travel as whole snapshots in QUIC datagrams, repeated briefly after the fingers settle.
- The Windows computer drops a key press that arrives too old, and never replays input.
- Clipboard and screenshot transfers stay under a byte-rate cap and never delay input.
- Pairing runs as one command from the Mac with no prompt and no installed tool.

## Capabilities

### New Capabilities

- `input-focus`: which machine receives input, how focus moves, and what a lost connection does.
- `input-delivery`: how keys, buttons, wheel, pointer and contacts reach the Windows computer, and how stale input is handled.
- `bulk-transfer`: clipboard and screenshot transfer alongside input.
- `pairing`: how the two machines learn and trust each other's keys.

### Modified Capabilities

None.

## Impact

- New Rust workspace in this repository: a Mac sender and a Windows receiver.
- The Windows receiver runs as a service with a session agent, so it works from boot and on the lock screen.
- The earlier prototype keeps running until this version is validated and tested.
