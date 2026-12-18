---
lanpad-protocol: patch
lanpad-session: patch
lanpad: patch
---

Bump the protocol version to 2 for framed bulk streams.
Drop the fixed 4 MiB/s sleep cap on bulk streams so they use spare link speed while input stays first.

Pack bulk data with pure-Rust `LZ4` on a blocking thread for large payloads and skip small or packed inputs.
Speed up clipboard checksums with table `CRC32` and chunked Adler-32.
