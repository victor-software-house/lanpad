---
lanpad: patch!
---

Switch clipboard sync to fill-on-demand delayed rendering.
Send format names (`Text`, `Html`, `Rtf`, `Image`) on copy without reading bytes, then fetch only what gets pasted.

Use `NSPasteboardItemDataProvider` and `ImageIO` on macOS.
Use delayed `SetClipboardData` (`WM_RENDERFORMAT`) with Graphics Device Interface Plus (`GDI+`) image conversion on Windows.
Bump the protocol version to 3.
