# Design: establish input sharing

## Context

See [proposal.md](proposal.md) for the motivation.
The Mac is the only input source and Windows the only target; Linux may come later if it adds no CI time.

| System | Side | Use |
|:--|:--|:--|
| lCGEventTapl at the device level | Mac | Keys, modifiers, buttons, wheel, pointer motion; swallowed while the Windows computer has focus |
| MultitouchSupport (private) | Mac | Raw trackpad contacts at about 125 Hz |
| Cursor control | Mac | Hide, dissociate and warp the cursor while the Windows computer has focus |
| launchd agent | Mac | Start the sender at login |
| Synthetic Precision Touchpad (`CreateSyntheticPointerDevice`, `InjectSyntheticPointerInput`) | Windows | Contacts, so Windows recognises gestures natively |
| `SendInput` | Windows | Keys, buttons, wheel, pointer |
| Service plus session agent | Windows | Runs from boot and injects on the active desktop, the lock screen included |
| QUIC ([quinn]) | Both | One connection: datagrams for contacts, streams for keys, setup and clipboard |

## Goals / Non-Goals

Goals: no stuck input after any loss or disconnect, no replayed input, the least overhead per packet, and no GPU use.

Non-goals: joining Universal Control, and a virtual display.
A device-arrangement window waits on the horizon of [tasks.yaml](../../../tasks.yaml).

## Decisions

### Forward events, with one focus owner

The sender forwards input as it happens.
Keys go on a reliable stream, so QUIC keeps their order and resends a lost packet.
Contacts go as whole snapshots in datagrams, so a lost datagram is healed by the next one and nothing is resent.

Alternative: replicate a whole input state in every datagram, with a numbered key log.
It re-implements ordering and acknowledgement that the QUIC stream already provides, so it was not chosen.
Prior art, checked on 2026-12-13:

- QUIC datagrams measured 3.7 ms against 3.25 ms for raw UDP on a LAN ([a 2024 measurement][rtns]).
- Moonlight keeps keys reliable.
- nvx_kinetix's stuck keys came from a queue that dropped the newest frame, and the network lost none.

### Focus machine

The focus machine runs on the event-tap thread, so the tap decides each event with no queue.
Connection events reach it through that thread's run loop.

| From | Event | To | Effect |
|:--|:--|:--|:--|
| Mac | Pointer crosses the edge, connection open | Pc | Hide and dissociate the cursor, new epoch |
| Mac | Pointer crosses the edge, no connection | Mac | Nothing |
| Pc | Receiver requests the return edge | Mac | Warp to the matching point, show the cursor, new epoch |
| Pc | Connection closes | Mac | Release at once |
| Pc | Release gesture | Mac | Release at once |

The receiver sends its return-edge request on its own ordered stream, tagged with the epoch it injects for.
The Mac ignores a request for any other epoch or connection.

A Temporal Logic of Actions (TLA) model of this table, written in TLA+, is checked before code: [model/Focus.tla](../../../model/Focus.tla).
The checker is TLC (the TLA model checker), run by `mise run check:model`.

### Contacts heal themselves

Each contact datagram carries every finger's absolute position, the button state and the set of keys held.
It also carries how many key events the sender had sent in its focus epoch.
After the fingers settle, the last snapshot repeats every 8 ms for 50 ms, so a lost final lift heals.

### Stale input is dropped

Prior art uses an age limit and replays nothing:

- JetKVM drops input older than 225 ms.
- A Moonlight host watchdog releases keys after 250 ms of silence, before Windows key repeat starts at about 500 ms.
- The Remote Desktop Protocol (RDP) Synchronize event sets every key up, and the client presses again the keys still down.

1. Every key event carries the sender's timestamp.
   The receiver tracks the smallest offset it has seen, so it needs no clock sync.
   It drops a press whose age passes the limit, and always applies a release.
2. On the first dropped press, the receiver releases everything once, then presses again the keys a contact datagram reports as held.
   It takes them only from a datagram whose key event count equals its own count.
   A release that came first on the stream is then never undone.
3. The sender keeps no queue while disconnected.

The limit starts at 250 ms and is set from measurement.

### Knowing the link is gone without polling

- A clean close or process exit sends a QUIC close, so the peer learns of it at once.
- A rebooted peer answers with a stateless reset, which ends the old connection at once.
- A local link change arrives as an OS event: `NWPathMonitor` on the Mac, `NotifyIpInterfaceChange` on Windows.
- A peer that goes silent shows only as missing acknowledgements.
  While Windows has focus, input traffic already needs acknowledgements, so QUIC's loss detection notices within a few round trips.
  When idle, nothing is in flight to get stuck, so the keepalive can be slow.

Keepalive and idle timeout are set from a cable-pull test and an idle test, with a multi-thread runtime.
nvx_kinetix lost healthy idle links with a 2 s keepalive when one runtime thread stalled.

### Per-packet cost

| Part | Bytes |
|:--|:--|
| QUIC short header, zero-length connection ID, 1-2 byte packet number | 2-3 |
| AES-128 Galois/Counter Mode (GCM) tag | 16 |
| UDP + IPv4 | 28 |

That is 46-47 bytes beyond the payload.
WireGuard adds 32 + 28, and Datagram TLS (DTLS) 1.3 about 19 + 28.
Settings: zero-length connection IDs, `send_datagram` (drops the oldest unsent datagram), a small datagram buffer, and `send_fairness(false)`.

### Bulk data never slows input

quinn sends every datagram before any stream data, but streams share one congestion window.
The clipboard stream therefore has a byte-rate cap, low priority and 256 KiB chunks, and the key stream has the highest priority.
The clipboard is lazy: a copy announces formats, and bytes move on paste (`NSPasteboardItemDataProvider`, `WM_RENDERFORMAT`).
A screenshot moves eagerly, under the same cap.

### Pairing

`lanpad pair <host>` uses an embedded SSH client, built on [russh], with `default-features = false`, only `ring` and the key types in use, and client code only.
It reads the Windows computer's public key and writes the Mac's key on the Windows computer.
The QUIC handshake checks the pinned keys, so pairing adds nothing to latency.

### Interfaces by module

Modules first; a crate only where a module needs its own dependency set or binary.

```rust
// protocol: no I/O.
pub enum KeyEvent { Down { usage: u16, at_us: u64 }, Up { usage: u16, at_us: u64 } }
pub struct ContactFrame { pub seq: u32, pub at_us: u64, pub contacts: ArrayVec<Contact, 5>, pub buttons: Buttons, pub keys_held: KeySet }
pub enum Setup { Hello { version: u16, screen: Screen, pad: PadSize } }

// session: QUIC with pinned keys.
pub async fn connect(me: &Identity, peer: &Peer) -> Result<Session, SessionError>;
pub async fn accept(me: &Identity, trusted: &[PublicKey]) -> Result<Session, SessionError>;

// focus: pure, unit-tested.
impl FocusMachine { pub fn on(&mut self, ev: FocusEvent) -> Effects; }

// inject (Windows)
impl Injector { pub fn apply(&mut self, ev: &Input); pub fn release_all(&mut self); }
```

## Risks / Trade-offs

- [A stall delays keys behind a lost packet by one retransmit] → the receiver records loss and key delay (p50, p99).
  A measurement decides whether keys ever move to datagrams.
- [MultitouchSupport is private and may change] → capture stays behind one module.

## Open Questions

- The keepalive and idle timeout values, set by the tests above.

[quinn]: https://github.com/quinn-rs/quinn
[russh]: https://github.com/Eugeny/russh
[rtns]: https://doi.org/10.1145/3696355.3699698
