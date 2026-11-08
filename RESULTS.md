# maser size & memory log

macOS arm64, Rust 1.96, matrix-sdk 0.19.1, blenderui 0.5.0
(`default-features = false, features = ["freetype"]`), system libsqlite3.

## Binary

| build | size | notes |
|---|---:|---|
| `--profile baseline` (opt3, no LTO, panic=unwind) | 73 673 KB | 56 906 KB after `strip` |
| `--release` (opt-level=z, fat LTO, cgu=1, panic=abort, strip), crates.io SDK | 13 008 KB | |
| same, sibling `matrix-rust-sdk` + `ruma` (branch `maser`: no regex, no backups/verification/spaces/stickers, ruma event allowlist) | 11 548 KB | -11%; **current stable build** |
| + nightly `-Zbuild-std` + `optimize_for_size` + `immediate-abort` + `fmt-debug=none` (`build-nightly.sh`) | 10 503 KB | -9%; **smallest so far** |

Dynamic deps are all system: libsqlite3, libc++, Security, Cocoa, CoreGraphics.
For comparison laser's wasm (private SDK, nightly) is 7 226 KB raw.

## Memory (release, local Synapse, 2 rooms)

| state | RSS (`ps`) | physical footprint (`vmmap`) |
|---|---:|---:|
| headless, synced | 18 MB | 7.0 MB |
| window, login screen | 148 MB | 62.6 MB |
| window, synced + room open | 178 MB | 72.7 MB |

RSS is dominated by resident pages of the dyld shared cache (AppKit & co.,
~700 MB of `__TEXT` mapped); footprint is the process-private number. Of the
~63 MB window footprint about 17 MB is IOSurface, 8 MB CG raster data and
~28 MB malloc (the CPU rasteriser's buffers for a 900×600 window at 2×).
The SDK + sync itself is the ~7 MB headless figure plus ~11 MB once a room
is open.

## Not yet tried

* Where the bytes go: a `cargo bloat` / `nm` pass on an unstripped build.
* `rustls` with the `ring` provider instead of aws-lc-rs.
* Trimming blenderui further (it ships Inter + FreeType + the whole kit; no
  GPU path on macOS in 0.5).
* Dropping matrix-sdk-ui's Timeline for the event cache directly.
