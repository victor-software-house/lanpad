---------------------------- MODULE Focus ----------------------------
(***************************************************************************)
(* The focus machine of the establish-input-sharing design, with the      *)
(* Windows receiver it drives.  The Mac alone decides focus.  Keys and     *)
(* buttons travel on one ordered stream per connection.  Contacts travel   *)
(* as whole snapshots in datagrams, which the network may drop or          *)
(* reorder.  Buttons behave as keys here.                                  *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Keys, Fingers, MaxEpoch, MaxConn, MaxStream, MaxSeq, MaxKeyEvents

None == 0

VARIABLES
    focus,     \* "Mac" or "Pc": the side that gets input
    epoch,     \* the Mac's focus epoch, one more on every focus change
    macConn,   \* the connection the Mac uses, None while it has none
    nextConn,  \* the number of the next connection
    dead,      \* connections the network has ended
    held,      \* keys the user holds on the Mac
    pcHeld,    \* keys pressed during this Pc epoch and still held
    touch,     \* fingers on the Mac trackpad
    stream,    \* stream messages in flight, each <<connection, message>>
    dgrams,    \* contact datagrams in flight
    seq,       \* the last datagram number the Mac sent in this epoch
    sent,      \* key messages the Mac sent in this epoch
    back,      \* return-edge requests in flight, by epoch
    winConn,   \* the connection the receiver serves, None while it has none
    active,    \* the epoch the receiver injects for, None outside one
    winKeys,   \* keys down on Windows
    winTouch,  \* contacts down on Windows
    winSeq,    \* the last datagram number the receiver applied
    got,       \* key messages the receiver took in this epoch
    resync     \* TRUE after a dropped stale press, until a snapshot arrives

mac == <<focus, epoch, macConn, nextConn, held, pcHeld, touch, seq, sent>>
win == <<winConn, active, winKeys, winTouch, winSeq, got, resync>>
vars == <<mac, win, dead, stream, dgrams, back>>

Msg(kind, arg) == [kind |-> kind, arg |-> arg]

Init ==
    /\ focus = "Mac"
    /\ epoch = 0
    /\ macConn = None
    /\ nextConn = 1
    /\ dead = {}
    /\ held = {}
    /\ pcHeld = {}
    /\ touch = {}
    /\ stream = <<>>
    /\ dgrams = {}
    /\ seq = 0
    /\ sent = 0
    /\ back = {}
    /\ winConn = None
    /\ active = None
    /\ winKeys = {}
    /\ winTouch = {}
    /\ winSeq = 0
    /\ got = 0
    /\ resync = FALSE

Send(m) == stream' = Append(stream, <<macConn, m>>)

\* Every focus change starts a new epoch with no keys forwarded in it.
NewEpoch(to) ==
    /\ focus' = to
    /\ epoch' = epoch + 1
    /\ pcHeld' = {}
    /\ seq' = 0
    /\ sent' = 0

----------------------------------------------------------------------------
(* The Mac *)

Connect ==
    /\ macConn = None
    /\ nextConn <= MaxConn
    /\ macConn' = nextConn
    /\ nextConn' = nextConn + 1
    \* The receiver accepts the new connection and drops all state of the old one.
    /\ winConn' = nextConn
    /\ active' = None
    /\ winKeys' = {}
    /\ winTouch' = {}
    /\ winSeq' = 0
    /\ got' = 0
    /\ resync' = FALSE
    /\ UNCHANGED <<focus, epoch, held, pcHeld, touch, seq, sent, dead, stream, dgrams, back>>

\* A peer exit, a reboot or a lost link ends the connection on both sides.
Kill ==
    /\ macConn # None
    /\ macConn \notin dead
    /\ dead' = dead \cup {macConn}
    /\ UNCHANGED <<mac, win, stream, dgrams, back>>

\* Close, stateless reset, a link event or loss detection tells the Mac.
MacLoses ==
    /\ macConn \in dead
    /\ macConn' = None
    /\ IF focus = "Pc" THEN NewEpoch("Mac") ELSE UNCHANGED <<focus, epoch, pcHeld, seq, sent>>
    /\ UNCHANGED <<nextConn, held, touch, win, dead, stream, dgrams, back>>

Cross ==
    /\ focus = "Mac"
    /\ macConn # None
    /\ epoch < MaxEpoch
    /\ NewEpoch("Pc")
    /\ Send(Msg("enter", epoch + 1))
    /\ UNCHANGED <<macConn, nextConn, held, touch, win, dead, dgrams, back>>

ReturnEdge ==
    \E e \in back :
        /\ back' = back \ {e}
        /\ IF e = epoch /\ focus = "Pc"
              THEN /\ NewEpoch("Mac")
                   /\ Send(Msg("leave", e))
              ELSE UNCHANGED <<focus, epoch, pcHeld, seq, sent, stream>>
        /\ UNCHANGED <<macConn, nextConn, held, touch, win, dead, dgrams>>

Gesture ==
    /\ focus = "Pc"
    /\ NewEpoch("Mac")
    /\ Send(Msg("leave", epoch))
    /\ UNCHANGED <<macConn, nextConn, held, touch, win, dead, dgrams, back>>

Press(k) ==
    /\ k \notin held
    /\ held' = held \cup {k}
    /\ IF focus = "Pc"
          THEN /\ Len(stream) < MaxStream
               /\ sent < MaxKeyEvents
               /\ pcHeld' = pcHeld \cup {k}
               /\ sent' = sent + 1
               /\ Send(Msg("down", k))
          ELSE UNCHANGED <<pcHeld, sent, stream>>
    /\ UNCHANGED <<focus, epoch, macConn, nextConn, touch, seq, win, dead, dgrams, back>>

Release(k) ==
    /\ k \in held
    /\ held' = held \ {k}
    /\ IF focus = "Pc"
          THEN /\ pcHeld' = pcHeld \ {k}
               /\ sent' = sent + 1
               /\ Send(Msg("up", k))
          ELSE UNCHANGED <<pcHeld, sent, stream>>
    /\ UNCHANGED <<focus, epoch, macConn, nextConn, touch, seq, win, dead, dgrams, back>>

Touch(f) ==
    /\ f \notin touch
    /\ touch' = touch \cup {f}
    /\ UNCHANGED <<focus, epoch, macConn, nextConn, held, pcHeld, seq, sent, win, dead, stream, dgrams, back>>

Lift(f) ==
    /\ f \in touch
    /\ touch' = touch \ {f}
    /\ UNCHANGED <<focus, epoch, macConn, nextConn, held, pcHeld, seq, sent, win, dead, stream, dgrams, back>>

\* A snapshot carries every contact, the keys forwarded in this epoch, and
\* how many key messages the Mac had sent when it took them.
Snapshot ==
    /\ focus = "Pc"
    /\ seq < MaxSeq
    /\ seq' = seq + 1
    /\ dgrams' = dgrams \cup
         {[conn |-> macConn, epoch |-> epoch, seq |-> seq + 1,
           touch |-> touch, keys |-> pcHeld, sent |-> sent]}
    /\ UNCHANGED <<focus, epoch, macConn, nextConn, held, pcHeld, touch, sent, win, dead, stream, back>>

----------------------------------------------------------------------------
(* The network and the Windows receiver *)

WinLoses ==
    /\ winConn \in dead
    /\ winConn' = None
    /\ active' = None
    /\ winKeys' = {}
    /\ winTouch' = {}
    /\ winSeq' = 0
    /\ got' = 0
    /\ resync' = FALSE
    /\ UNCHANGED <<mac, dead, stream, dgrams, back>>

\* A press past the age limit is dropped: release everything, then take the
\* held keys from the next snapshot.
Down(k) ==
    \/ /\ winKeys' = winKeys \cup {k}
       /\ UNCHANGED resync
    \/ /\ winKeys' = {}
       /\ resync' = TRUE

Apply(m) ==
    CASE m.kind = "enter" ->
            /\ active' = m.arg
            /\ winSeq' = 0
            /\ got' = 0
            /\ UNCHANGED <<winKeys, winTouch, resync>>
      [] m.kind = "leave" ->
            /\ active' = None
            /\ winKeys' = {}
            /\ winTouch' = {}
            /\ resync' = FALSE
            /\ UNCHANGED <<winSeq, got>>
      [] m.kind = "down" ->
            /\ IF active # None THEN Down(m.arg) ELSE UNCHANGED <<winKeys, resync>>
            /\ got' = got + 1
            /\ UNCHANGED <<active, winTouch, winSeq>>
      [] m.kind = "up" ->
            /\ winKeys' = winKeys \ {m.arg}
            /\ got' = got + 1
            /\ UNCHANGED <<active, winTouch, winSeq, resync>>

DeliverStream ==
    /\ stream # <<>>
    /\ stream' = Tail(stream)
    /\ LET h == Head(stream) IN
         IF h[1] = winConn /\ winConn # None
            THEN Apply(h[2])
            ELSE UNCHANGED <<active, winKeys, winTouch, winSeq, got, resync>>
    /\ UNCHANGED <<mac, winConn, dead, dgrams, back>>

DeliverDgram ==
    \E d \in dgrams :
        /\ dgrams' = dgrams \ {d}
        /\ IF d.conn = winConn /\ winConn # None /\ d.epoch = active /\ d.seq > winSeq
              THEN /\ winTouch' = d.touch
                   /\ winSeq' = d.seq
                   \* Keys come back only from a snapshot taken at the same
                   \* point of the stream, so a later release is never undone.
                   /\ IF resync /\ d.sent = got
                         THEN /\ winKeys' = d.keys
                              /\ resync' = FALSE
                         ELSE UNCHANGED <<winKeys, resync>>
              ELSE UNCHANGED <<winTouch, winSeq, winKeys, resync>>
        /\ UNCHANGED <<mac, winConn, active, got, dead, stream, back>>

DropDgram ==
    \E d \in dgrams :
        /\ dgrams' = dgrams \ {d}
        /\ UNCHANGED <<mac, win, dead, stream, back>>

RequestReturn ==
    /\ active # None
    /\ active \notin back
    /\ back' = back \cup {active}
    /\ UNCHANGED <<mac, win, dead, stream, dgrams>>

----------------------------------------------------------------------------

Next ==
    \/ Connect \/ Kill \/ MacLoses \/ Cross \/ ReturnEdge \/ Gesture
    \/ \E k \in Keys : Press(k) \/ Release(k)
    \/ \E f \in Fingers : Touch(f) \/ Lift(f)
    \/ Snapshot
    \/ WinLoses \/ DeliverStream \/ DeliverDgram \/ DropDgram \/ RequestReturn

\* Each side learns of a dead connection, and the stream delivers.
Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(MacLoses)
    /\ WF_vars(WinLoses)
    /\ WF_vars(DeliverStream)

----------------------------------------------------------------------------
(* Properties *)

Epochs == 0..(MaxEpoch + 1)

TypeOK ==
    /\ focus \in {"Mac", "Pc"}
    /\ epoch \in Epochs
    /\ macConn \in 0..MaxConn
    /\ winConn \in 0..MaxConn
    /\ active \in Epochs
    /\ winKeys \subseteq Keys
    /\ winTouch \subseteq Fingers

\* Windows has focus only over an open connection.
FocusNeedsConnection == focus = "Pc" => macConn # None

\* Outside a focus epoch the receiver holds no key, button or contact.
IdleHoldsNothing == active = None => winKeys = {} /\ winTouch = {}

\* The receiver never runs ahead of the Mac's epoch.
NoFutureEpoch == active <= epoch

\* Once the Mac has focus, the receiver leaves the old epoch.
ReceiverLetsGo ==
    \A e \in Epochs : (focus = "Mac" /\ epoch = e) ~> (active = None \/ epoch # e)

\* The Mac learns of every lost connection.
LosesConnection ==
    \A c \in 1..MaxConn : (macConn = c /\ c \in dead) ~> (macConn # c)

\* Losing the connection gives focus back to the Mac in the same step.
ReleasesAtOnce ==
    [][macConn # None /\ macConn' = None => focus' = "Mac"]_vars

\* A key released on the Mac is not left down on Windows.
NoStuckKey ==
    \A k \in Keys :
        (focus = "Pc" /\ k \notin held) ~> (k \notin winKeys \/ k \in held \/ focus = "Mac")

=============================================================================
