// Labels model/Focus.tla states and steps in the words of the design, for statechart.
const seq = (s) => (Array.isArray(s) ? s : Object.values(s ?? {}));
const set = (s) => (Array.isArray(s) ? s : Object.values(s ?? {}));
const names = (s) => set(s).join(" and ");
const linkOf = (v) =>
  v.macConn === 0 ? "none" : set(v.dead).includes(v.macConn) ? "gone, Mac not told yet" : "open";

export const title = "lanpad focus machine";

export const state = (v) => {
  const held = set(v.pcHeld);
  const focus =
    (v.focus === "Mac" ? "Mac has focus" : "Windows has focus") +
    ` (epoch ${v.epoch})` +
    (held.length ? `, you hold ${names(held)}` : "");
  const down = [];
  if (set(v.winKeys).length) down.push(`${names(v.winKeys)} down`);
  if (set(v.winTouch).length) down.push("finger down");
  const receiver =
    (v.active === 0 ? "idle" : `injecting for epoch ${v.active}`) +
    (down.length ? `, ${down.join(", ")}` : "") +
    (v.resync ? ", waiting for a snapshot" : "");
  return { "Focus:": focus, "Link:": linkOf(v), "Receiver:": receiver };
};

const added = (a, b) => set(b).filter((x) => !set(a).includes(x));
const removed = (a, b) => added(b, a);

export const step = (action, from, to) => {
  switch (action) {
    case "Connect":
      return "the Mac connects";
    case "Kill":
      return "the link drops";
    case "MacLoses":
      return "the Mac learns the link is gone";
    case "WinLoses":
      return "Windows learns the link is gone";
    case "Cross":
      return "the pointer crosses to Windows";
    case "Gesture":
      return "you press the release gesture";
    case "ReturnEdge":
      return from.focus !== to.focus
        ? "the Mac takes the return-edge request"
        : "the Mac ignores a stale return-edge request";
    case "RequestReturn":
      return "the pointer on Windows pushes against the return edge";
    case "Press":
      return `you press ${names(added(from.pcHeld, to.pcHeld))}`;
    case "Release":
      return `you release ${names(removed(from.pcHeld, to.pcHeld))}`;
    case "Touch":
      return "you touch the trackpad";
    case "Lift":
      return "you lift your finger";
    case "Snapshot":
      return "the Mac sends a contact snapshot";
    case "DropDgram":
      return "the network drops a snapshot";
    case "DeliverDgram":
      if (from.winSeq === to.winSeq) return "Windows ignores an old snapshot";
      return from.resync && !to.resync
        ? "Windows applies a snapshot and takes its held keys"
        : "Windows applies a snapshot";
    case "DeliverStream": {
      const [conn, msg] = seq(seq(from.stream)[0]);
      if (conn !== from.winConn || from.winConn === 0) return "Windows discards a message from an old link";
      if (msg.kind === "enter") return `Windows gets enter for epoch ${msg.arg}`;
      if (msg.kind === "leave") return "Windows gets leave";
      if (msg.kind === "up") return `Windows gets the release of ${msg.arg}`;
      if (from.active === 0) return `Windows ignores a press of ${msg.arg} outside an epoch`;
      return to.resync && !set(to.winKeys).includes(msg.arg)
        ? `Windows drops a stale press of ${msg.arg} and releases everything`
        : `Windows gets the press of ${msg.arg}`;
    }
    default:
      return action;
  }
};
