# maser size & memory log

macOS arm64, Rust 1.96, matrix-sdk 0.19.1, blenderui 0.5.0
(`default-features = false, features = ["freetype"]`), system libsqlite3.

## Binary

| build | size | notes |
|---|---:|---|
| `--profile baseline` (opt3, no LTO, panic=unwind) | 73 673 KB | 56 906 KB after `strip` |
| `--release` (opt-level=z, fat LTO, cgu=1, panic=abort, strip), crates.io SDK | 13 008 KB | |
| same, sibling `matrix-rust-sdk` + `ruma` (branch `maser`: no regex, no backups/verification/spaces/stickers, ruma event allowlist) | 11 548 KB | -11%; **current stable build** |
| + nightly `-Zbuild-std` + `optimize_for_size` + `immediate-abort` + `fmt-debug=none` (`build-nightly.sh`) | 10 503 KB | -9% |
| stable + rustls `ring` provider instead of aws-lc-rs, `idna_adapter` pinned to 1.1 (unicode-rs, no ICU), `-DBUI_NO_INTER` (system font instead of the embedded 854 KB Inter) | 10 278 KB | -11% vs 11 548 |
| + blenderui without `freetype` (stb_truetype; renders the same) | 9 832 KB | **current stable build** |
| + nightly flags as above | 8 755 KB | **smallest so far** |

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

## Where the bytes go (stable 9 832 KB build, `cargo bloat --profile bloat`)

| bucket | KB | note |
|---|---:|---|
| matrix_sdk_sqlite | 1 013 | state + crypto + event cache + media stores |
| std | 892 | shrinks with build-std / optimize_for_size |
| matrix_sdk | 889 | |
| matrix_sdk_crypto + vodozemac + curve25519 tables | ~830 | |
| matrix_sdk_base | 505 | |
| blenderui + blenderui_sys + taffy + tailwind | ~700 | plus 792 KB of Blender icon SVG strings in `__cstring` |
| ruma (events, client_api, common) | 405 | after the event allowlist |
| rustls + ring + webpki | ~290 | was ~640 with aws-lc-rs |
| reqwest + hyper + h2 + http | ~250 | |

Sections: `__text` 7.0 MB, `__const` 0.9 MB, `__cstring` 0.85 MB (icons SVGs
are 0.79 MB of that), `__gcc_except_tab` 1.2 MB on stable vs 1 KB on nightly.

## Not yet tried

* Blender's 781 icon SVGs (792 KB of strings) compiled into the kit.
* sqlite state + crypto stores only (event cache and media in memory, as laser).
