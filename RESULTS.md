# maser size & memory log

macOS arm64, Rust 1.96, matrix-sdk 0.19.1 (crates.io), blenderui 0.5.0
(`default-features = false, features = ["freetype"]`), system libsqlite3.

## Binary

| build | size | notes |
|---|---:|---|
| `--profile baseline` (opt3, no LTO, panic=unwind) | 73 673 KB | 56 906 KB after `strip` |
| `--release` (opt-level=z, fat LTO, cgu=1, panic=abort, strip) | 13 008 KB | **current** |

Dynamic deps are all system: libsqlite3, libc++, Security, Cocoa, CoreGraphics.
For comparison laser's wasm (private SDK, nightly) is 7 226 KB raw.

## Memory (release, local Synapse, 2 rooms)

| state | RSS (`ps`) | physical footprint (`vmmap`) |
|---|---:|---:|
| headless, synced | 20 MB | 7.4 MB |
| window, login screen | 148 MB | 62.6 MB |
| window, synced + room open | 182 MB | 73.4 MB |

RSS is dominated by resident pages of the dyld shared cache (AppKit & co.,
~700 MB of `__TEXT` mapped); footprint is the process-private number. Of the
~63 MB window footprint about 17 MB is IOSurface, 8 MB CG raster data and
~28 MB malloc (the CPU rasteriser's buffers for a 900×600 window at 2×).
The SDK + sync itself is the ~7 MB headless figure plus ~11 MB once a room
is open.

## Not yet tried

* ruma event allowlist / `-Zbuild-std` / `immediate-abort` as in laser.
* `rustls` with the `ring` provider instead of aws-lc-rs.
* blenderui GPU path (not available on macOS in 0.5).
* Swap to the minimised private SDK checkout.
