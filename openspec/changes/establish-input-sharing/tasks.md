# Tasks: establish input sharing

## 1. Model

- [x] 1.1 Model the [design.md](design.md) focus table in Temporal Logic of Actions (TLA).
  Check the model with TLC (the TLA model checker).
  Verify: `mise run check:model` passes in CI, and TLC checks these properties:
  - Outside a focus epoch, the receiver has no key, button or contact down.
  - After the Mac takes focus back, the receiver leaves the old epoch and keeps no key the Mac released.
  - A lost connection gives focus back to the Mac at once.

  2026-12-14 (UTC): [Verify run 49209526587][run-49209526587] passed `check:model` on [lanpad#2][lanpad#2].
  Keys.cfg found 589,994 distinct states and Contacts.cfg 8,766, with no error.
  With the key event count check removed from the snapshot rule, Keys.cfg reports a temporal property violation.
  That mutation ran once in a sandbox, not in CI.

  2026-12-14 (UTC): In a sandbox, statechart showed each property failing on a one-edit mutant, and both unmodified configs passing.
  `TypeOK` has no meaningful mutant.
  The [focus-model skill][focus-model] lists the mutants and their bug paths.
  [Verify run 49220462420][run-49220462420] passed `check:model` on [lanpad#4][lanpad#4].

## 2. Interfaces

- [x] 2.1 Write the protocol types (key events, contact frames, setup) with encode and decode, and no I/O.
  Verify: round-trip tests pass in CI.

  2026-12-16 (UTC): Added `lanpad-protocol::protocol` (`Setup`, `StreamMessage`, `ContactFrame`, `ReturnRequest`, strict canonical decoders) with round-trip and rejection tests in [lanpad#12][lanpad#12], verified in [Verify run 49684416492][run-49684416492].

- [x] 2.2 Write the focus machine as a pure type that follows the checked model.
  Verify: one test per row of the focus table passes in CI.

  2026-12-16 (UTC): Added `lanpad-protocol::focus` (`FocusMachine`, `ReceiverState`) matching every row of the model in [lanpad#12][lanpad#12] ([Verify run 49684416492][run-49684416492]).

- [x] 2.3 Decide the crate split from the modules' dependency sets.
  Verify: each crate builds alone in CI.

  2026-12-16 (UTC): Split into `lanpad-protocol` (zero dependencies), `lanpad-session`, and `lanpad`, enforced by `check:crates` and `cargo-deny` wrappers in CI.

## 3. Transport

- [x] 3.1 Write the session: QUIC (the transport protocol) with pinned keys, zero-length connection IDs and stream priorities.
  Verify: a test with an unknown key is refused; a test drops datagrams and contacts still converge.

  2026-12-16 (UTC): Implemented pinned SHA-256 X.509 `quinn` and `rustls` transport with zero-length CIDs in `lanpad-session`.
  Added stream priorities, unknown-key refusal checks, and convergence checks for dropped datagrams.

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

[run-49209526587]: https://github.com/victor-software-house/lanpad/actions/runs/49209526587
[lanpad#2]: https://github.com/victor-software-house/lanpad/pull/2
[run-49220462420]: https://github.com/victor-software-house/lanpad/actions/runs/49220462420
[lanpad#4]: https://github.com/victor-software-house/lanpad/pull/4
[run-49684416492]: https://github.com/victor-software-house/lanpad/actions/runs/49684416492
[lanpad#12]: https://github.com/victor-software-house/lanpad/pull/12
[focus-model]: ../../../.agents/skills/focus-model/SKILL.md
