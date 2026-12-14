# Tasks: establish input sharing

## 1. Model

- [ ] 1.1 Model the [design.md](design.md) focus table in Temporal Logic of Actions (TLA).
  Check the model with TLC (the TLA model checker).
  Verify: `mise run check:model` passes in CI, and TLC checks these properties:
  - Outside a focus epoch, the receiver has no key, button or contact down.
  - After the Mac takes focus back, the receiver leaves the old epoch and keeps no key the Mac released.
  - A lost connection gives focus back to the Mac at once.

## 2. Interfaces

- [ ] 2.1 Write the protocol types (key events, contact frames, setup) with encode and decode, and no I/O.
  Verify: round-trip tests pass in CI.
- [ ] 2.2 Write the focus machine as a pure type that follows the checked model.
  Verify: one test per row of the focus table passes in CI.
- [ ] 2.3 Decide the crate split from the modules' dependency sets.
  Verify: each crate builds alone in CI.

## 3. Transport

- [ ] 3.1 Write the session: QUIC (the transport protocol) with pinned keys, zero-length connection IDs and stream priorities.
  Verify: a test with an unknown key is refused; a test drops datagrams and contacts still converge.
- [ ] 3.2 Set the keepalive and idle timeout from a cable-pull test and an idle test.
  Verify: the measured values and the test results are recorded here.

## 4. Platforms

- [ ] 4.1 Mac capture: event tap, trackpad contacts, cursor control, launchd agent.
  Verify: input crosses to the Windows computer and back with no stuck key over a 30-minute session.
- [ ] 4.2 Windows injection: service, session agent, synthetic touchpad, `SendInput`.
  Verify: input works on the lock screen and after a reboot.
- [ ] 4.3 Pairing command.
  Verify: a fresh pair of machines pairs with one command and connects.

## 5. Bulk data

- [ ] 5.1 Lazy clipboard and eager screenshots under the byte-rate cap.
  Verify: key delay p99 during a large transfer stays within its idle value.
