# Changelog

## lanpad [0.0.6](https://github.com/victor-software-house/lanpad/compare/v0.0.5...v0.0.6) - 2026-12-18

### Breaking

- Switch clipboard sync to fill-on-demand delayed rendering.
  Send format names (`Text`, `Html`, `Rtf`, `Image`) on copy without reading bytes, then fetch only what gets pasted ([`27eebb0`](https://github.com/victor-software-house/lanpad/commit/27eebb0ba2944a3ace39576dd2fcee7d05830b90)).

  Use `NSPasteboardItemDataProvider` and `ImageIO` on macOS.
  Use delayed `SetClipboardData` (`WM_RENDERFORMAT`) with Graphics Device Interface Plus (`GDI+`) image conversion on Windows.
  Bump the protocol version to 3.

## lanpad [0.0.5](https://github.com/victor-software-house/lanpad/compare/v0.0.4...v0.0.5) - 2026-12-18

- Bump the protocol version to 2 for framed bulk streams.
  Drop the fixed 4 MiB/s sleep cap on bulk streams so they use spare link speed while input stays first ([`b83a5d4`](https://github.com/victor-software-house/lanpad/commit/b83a5d48a93637b84d87eeb335cf612237c8e148)).

  Pack bulk data with pure-Rust `LZ4` on a blocking thread for large payloads and skip small or packed inputs.
  Speed up clipboard checksums with table `CRC32` and chunked Adler-32.

## lanpad [0.0.4](https://github.com/victor-software-house/lanpad/compare/v0.0.3...v0.0.4) - 2026-12-18

- Stop Mac trackpad taps and clicks from firing twice on Windows.
  Route trackpad presses through the touch frame so click-and-drag works.
  Send button change flags and two-finger presses to the Windows touch pad ([`964bb37`](https://github.com/victor-software-house/lanpad/commit/964bb37621c7a3202cdc933b64d3bb4e613d125d)).

## lanpad [0.0.3](https://github.com/victor-software-house/lanpad/compare/v0.0.2...v0.0.3) - 2026-12-18

- Block Mac trackpad gestures while on Windows so the Mac side stays still.
  Stop sending extra mouse moves and scroll events when trackpad fingers are down.
  Park the hidden Mac cursor at screen center and raise the edge inset to stop focus bounce ([`3919701`](https://github.com/victor-software-house/lanpad/commit/39197012917e7d1309238ccd58eab106fb865491)).
- Fix Windows service startup.
  Add `TOKEN_ADJUST_DEFAULT` to the token mask so the service can start the receiver ([`39e50f6`](https://github.com/victor-software-house/lanpad/commit/39e50f6749b3df5bdb2a4ffcbce72db1e8699c31)).

## lanpad [0.0.2](https://github.com/victor-software-house/lanpad/compare/v0.0.1...v0.0.2) - 2026-12-18

- Add bidirectional clipboard sync for text, markup, screenshots, and concealed secrets over rate-capped bulk streams.
  Use a per-chunk idle timeout and dropped-stream counter in `BulkInbox` ([`f6631fa`](https://github.com/victor-software-house/lanpad/commit/f6631fa23d33b63a3a9feec19f4f22a9ec432627)).
- Reset unfinished bulk streams on drop instead of finishing them.
  Add a byte length to clipboard frames and keep non-zero alpha in Windows bitmaps.
  Build and publish signed Mac and Windows release binaries ([`757ddf1`](https://github.com/victor-software-house/lanpad/commit/757ddf1c6313150aa8f42bd338e81cb0fd6c9504)).
- Add screen layout math, key maps, and peer allowlists.
  Add Mac and Windows input drivers, network loops, CLI (command-line interface) commands, and service setup ([`2070796`](https://github.com/victor-software-house/lanpad/commit/20707963c2f95bcc1d0ca4c0b4bb752ca0844ca4)).
- Keep the Mac focus window on all Spaces so focus moves do not switch Spaces.
  Scale the Windows touchpad size from the screen size, with `LANPAD_TOUCHPAD_SCALE` as an override.
  Add `BulkInbox` so large clipboard and image streams finish safely in the background ([`664c5c4`](https://github.com/victor-software-house/lanpad/commit/664c5c4e8569ed7316d60b558ef2617b31d59f36)).

## lanpad 0.0.1 - 2026-12-16

- Split the workspace into three crates (`lanpad-protocol`, `lanpad-session`, and `lanpad`).
  Add the session transport with pinned keys, stream priorities, and zero-length IDs ([`1f345a3`](https://github.com/victor-software-house/lanpad/commit/1f345a3b4cca362c2f99b0b366df1166f00ffd45)).
