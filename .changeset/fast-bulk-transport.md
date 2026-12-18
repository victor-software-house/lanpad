---
lanpad-session: patch
lanpad: patch
---

Drop the fixed 4 MiB/s sleep cap on bulk streams so they use spare link speed.
Input stays first under strict stream priority and `BBR` congestion control.

Pack bulk data with pure-Rust `LZ4` and skip small or packed inputs.
Speed up clipboard checksums with table `CRC32` and chunked Adler-32.
