---
name: focus-model
description: |-
  Check lanpad's focus model, written in Temporal Logic of Actions (TLA), with TLC (the TLA model checker), and decide what a result means.
  Use before and after any change to model/, to the Focus machine, Contacts heal themselves, Stale input is dropped or Knowing the link is gone sections of the establish-input-sharing design, or to the focus machine code once task 2.2 writes it.
  Also use when check:model fails, and when a counterexample must be judged a real bug or a modeling error.
---

# Focus model

[model/Focus.tla][focus-tla] models the focus machine and the Windows receiver it drives.
TLC checks it in every reachable state within the bounds in section 4.

The model checks the focus machine in [focus.rs][focus-rs] and receiver state in [receiver.rs][receiver-rs], along with [design.md][design].
Each model action points to the Rust code that performs it.

## 1. Properties

Each property is one promise of the design.
A failure means the design, or later the code, can do the harm in the last column.

| Property | Promise | Harm if it breaks |
|:--|:--|:--|
| `TypeOK` | Every model variable stays in its range. | None to a user; the model itself is malformed. |
| `FocusNeedsConnection` | Windows has focus only over an open connection. | The Mac swallows your input while nothing reaches Windows. |
| `IdleHoldsNothing` | Outside a focus epoch, the receiver has no key, button or contact down. | A key or finger stays down on Windows after you return to the Mac. |
| `NoFutureEpoch` | The receiver never injects for an epoch the Mac has not started. | The Mac's epoch check on return requests stops working. |
| `ReceiverLetsGo` | Once the Mac has focus, the receiver leaves the old epoch. | Windows keeps injecting after you are back on the Mac. |
| `LosesConnection` | The Mac learns of every lost connection. | The Mac keeps swallowing input for a dead link. |
| `ReleasesAtOnce` | Losing the connection gives focus back to the Mac in the same step. | Input typed after the link drops goes nowhere. |
| `NoStuckKey` | A key released on the Mac is not left down on Windows. | A key stays down on Windows and repeats. |

## 2. Coverage and sync commit

| Design text in [design.md][design] | Model in [model/Focus.tla][focus-tla] | Code in `lanpad::focus` |
|:--|:--|:--|
| Forward events, with one focus owner: keys on one ordered stream | `stream`, `Send`, `DeliverStream` | `FocusMachine::on` in [focus.rs][focus-rs], `ReceiverState::on_stream` in [receiver.rs][receiver-rs] |
| Focus machine table, both "Pointer crosses the edge" rows | `Cross`, which needs an open connection | `FocusEvent::EdgeCrossed` in [focus.rs][focus-rs] |
| Focus machine table, "Receiver requests the return edge", and the tagged requests | `RequestReturn`, `ReturnEdge` | `ReceiverState::request_return` in [receiver.rs][receiver-rs], `FocusEvent::ReturnRequested` in [focus.rs][focus-rs] |
| Focus machine table, "Connection closes" | `Kill`, `MacLoses`, `WinLoses`, `Connect` | `FocusEvent::Connect`, `FocusEvent::ConnectionLost`, `ReceiverState::on_connect`, `ReceiverState::on_connection_lost` |
| Focus machine table, "Release gesture" | `Gesture` | `FocusEvent::ReleaseGesture` in [focus.rs][focus-rs] |
| Contacts heal themselves | `Touch`, `Lift`, `Snapshot`, `DeliverDgram`, `DropDgram` | `FocusEvent::ContactsChanged`, `FocusEvent::SendSnapshot`, `ReceiverState::on_datagram` |
| Stale input is dropped, items 1 and 2 | `Down`, and the resync branch of `DeliverDgram` | `ReceiverState::apply_key_down` and `ReceiverState::on_datagram` in [receiver.rs][receiver-rs] |
| Stale input is dropped, item 3 | `Connect` and `DeliverStream` drop the old connection's state and messages | `ReceiverState::on_connect` and `ReceiverState::on_stream` in [receiver.rs][receiver-rs] |
| Knowing the link is gone without polling | Weak fairness on `MacLoses` and `WinLoses` in `Spec` | Transport connection lifecycle feeding `ConnectionLost` and `on_connection_lost` |

During resync completion, `resync_keys` emits only keys not already pressed in `held_keys` while aligning `held_keys` with `frame.keys_held`.

The checks run from [model/Keys.cfg][keys-cfg] and [model/Contacts.cfg][contacts-cfg].
[mise-tasks/check/model.sh][model-sh] runs them, and [mise.model.toml][mise-model] pins Java and TLC.

Sync commit: [`235109d`][sync].
At that commit the model describes the design sections above.
A later change to any file or section in this record needs another look.
Move the sync commit forward only after you confirm that the model describes the design, or the code, at the new commit.

## 3. Run

`mise run check:model` runs TLC on both configs and exits non-zero on any failure.
Locally, [.miserc.toml][miserc] already loads the `model` mise profile.
In CI, only the Build and test job loads it.
On 4 vCPUs the task takes about 70 seconds.

Read every result, pass or failure, with `/pstack:statechart`.
Give it [scripts/statechart-view.mjs][view] as its view.
The view labels states and steps in the design's words, such as "you press the release gesture".
Both configs are too large for a full chart.
A pass gives a report, and a failure charts only the bug path.

## 4. Bounds and assumptions

A pass covers only these bounds and assumptions.

| Constant | [Keys.cfg][keys-cfg] | [Contacts.cfg][contacts-cfg] | Meaning |
|:--|:--|:--|:--|
| `Keys` | `{k1, k2}` | `{}` | Keys you can press; buttons behave as keys |
| `Fingers` | `{}` | `{f1}` | Fingers on the trackpad |
| `MaxEpoch` | 3 | 3 | Focus changes up to epoch 3 |
| `MaxConn` | 2 | 2 | Two connections, so one reconnect |
| `MaxStream` | 2 | 2 | A press waits while two stream messages are in flight |
| `MaxSeq` | 1 | 1 | One contact snapshot per epoch |
| `MaxKeyEvents` | 3 | 3 | Key messages per epoch |

Keys.cfg reaches 589,994 distinct states and Contacts.cfg 8,766.

- Weak fairness on `MacLoses`, `WinLoses` and `DeliverStream`: each side learns of a dead connection, and the stream delivers.
  `ReceiverLetsGo`, `LosesConnection` and `NoStuckKey` depend on it.
- One return-edge report is in flight at a time, because the receiver sends its requests on one ordered stream.
- The model leaves out presses made while the Mac has focus, because they never reach Windows.
- `Down` picks freely whether a press is stale.
  Time, timestamps and the 250 ms limit are not modeled.
- Keys and contacts are checked in separate configs, so no snapshot carries both.
- Contact liveness is not checked.
  No property requires that a lifted finger is eventually lifted on Windows, because the network may drop every snapshot.
- Cursor warp, the clipboard, pairing, the keepalive values and QUIC (the transport protocol) itself are outside the model.

## 5. Proof that each property can fail

Each mutant below is one edit to a scratch copy of [model/Focus.tla][focus-tla].
Check it with a config that names only its property and keeps the constants of the named config.
Never commit a mutant, and rerun the mutants of every property whose model text you change.

`TypeOK` has no meaningful broken variant, because it guards the model's own variable ranges.

1. `IdleHoldsNothing`, Keys.cfg.
   In `Apply`'s `leave` case, replace `/\ winKeys' = {}` with `/\ UNCHANGED winKeys`.
   Bug path, 7 steps: the Mac connects, the pointer crosses to Windows, you press k1, and you press the release gesture.
   Windows then gets enter, the press of k1 and leave, and sits idle with k1 down.
2. `IdleHoldsNothing`, Contacts.cfg.
   In `Apply`'s `leave` case, replace `/\ winTouch' = {}` with `/\ UNCHANGED winTouch`.
   Bug path, 8 steps: the Mac connects, the pointer crosses, you touch the trackpad, the Mac sends a snapshot, and you press the release gesture.
   Windows then gets enter, applies the snapshot, gets leave, and sits idle with a finger down.
3. `FocusNeedsConnection`, Keys.cfg.
   In `MacLoses`, replace the `IF focus = "Pc"` line with `UNCHANGED <<focus, epoch, pcHeld, seq, sent>>`.
   Bug path, 4 steps: the Mac connects, the link drops, and the pointer crosses to Windows.
   The Mac then learns the link is gone, and Windows keeps focus.
4. `ReleasesAtOnce`, Keys.cfg, with the same edit as mutant 3.
   Bug path: the same 4 steps, whose last step ends the connection and leaves focus on Windows.
5. `NoFutureEpoch`, Keys.cfg.
   In `Cross`, send `Msg("enter", epoch + 2)`.
   Bug path, 3 steps: the Mac connects, the pointer crosses to Windows in epoch 1, and Windows gets enter for epoch 2.
6. `ReceiverLetsGo`, Keys.cfg.
   In `Gesture`, replace `/\ Send(Msg("leave", epoch))` with `/\ UNCHANGED stream`.
   Bug path, 10 steps: after a reconnect, the pointer crosses, Windows enters epoch 1, and you press the release gesture.
   The Mac ignores each later return request as stale, and Windows injects for epoch 1 forever.
7. `LosesConnection`, Keys.cfg.
   In `Spec`, remove `/\ WF_vars(MacLoses)`.
   Bug path, 11 steps: after two crossings and returns, the link drops and Windows learns it.
   The Mac is never told and keeps the dead link forever.
   The property depends on the fairness assumption in section 4.
8. `NoStuckKey`, Keys.cfg.
   In `DeliverDgram`, replace `IF resync /\ d.sent = got` with `IF resync`.
   Bug path, 19 steps: after a reconnect, you press k2 and then k1 on Windows.
   Windows drops the press of k1 as stale and releases everything.
   The Mac sends a snapshot while you still press k1, and then you release k1.
   That older snapshot puts k1 down on Windows forever.

For the three liveness properties, the path is TLC's counterexample, which may be longer than the shortest one.
Each invariant mutant runs in seconds.

Each liveness mutant takes one to five minutes, because statechart runs TLC with one worker.
Deleting the `winKeys` or `winTouch` line outright leaves that variable unassigned.
TLC then stops with an error instead of a violation, so mutants 1 and 2 keep the value with `UNCHANGED`.

## 6. A real bug or a modeling error

Replay the counterexample one step at a time against the design text in section 2, or against the focus machine code once it exists.

- If a step cannot happen in the design or the code, the model is wrong.
  Fix the model from the design or the code, say what was wrong, and rerun section 5 for the property.
- If every step can happen, it is a real bug.
  Report the path in the design's words, with the harm from section 1.
  Never weaken the property or the model to make it pass, and change product code only when asked.

When a change alters a promise on purpose, update the property and this coverage record in the same change.
Cite the design text that changed.
`/pstack:maintain-formal-verification-skill` brings the model back in line after changes that skipped this skill, such as a merge.

[focus-tla]: ../../../model/Focus.tla
[focus-rs]: ../../../crates/lanpad-protocol/src/focus.rs
[receiver-rs]: ../../../crates/lanpad-protocol/src/focus/receiver.rs
[keys-cfg]: ../../../model/Keys.cfg
[contacts-cfg]: ../../../model/Contacts.cfg
[model-sh]: ../../../mise-tasks/check/model.sh
[mise-model]: ../../../mise.model.toml
[miserc]: ../../../.miserc.toml
[design]: ../../../openspec/changes/establish-input-sharing/design.md
[view]: scripts/statechart-view.mjs
[sync]: https://github.com/victor-software-house/lanpad/commit/235109d7354b4922557031700bb8c57f17c31f9f
