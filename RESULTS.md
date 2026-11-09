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
| + blenderui without `freetype` (stb_truetype; renders the same) | 9 832 KB | |
| + `-DBUI_NO_ICONS` (patched `../blenderui-sys`: Blender's 781 icon SVGs compiled out) + sqlite state/crypto/event-cache stores only (media store in memory) | 8 926 KB | **current stable build**; state+crypto only would be 8 796 KB but loses offline history |
| + nightly flags as above | 7 850 KB | **smallest so far** |
| stable, live timeline stream instead of polling (futures-util) | 8 943 KB | +17 KB |
| stable, + OIDC login (oauth client registration, loopback redirect) + Enter-to-send | 9 042 KB | +99 KB |
| stable, + avatars (`image` png+jpeg decoders, chrono) and the Compound layout | 9 237 KB | +195 KB |
| stable, + rich text via ruma-html/html5ever (`matrix-sdk-ui/html`), Dock icon PNG, infinite scroll | 9 787 KB | +550 KB, ~470 KB of it html5ever + ruma-html |
| stable, + state events, emoji bitmaps, reactions, topics, members panel, profiles | 9 836 KB | +49 KB |

Dynamic deps are all system: libsqlite3, libc++, Security, Cocoa, CoreGraphics.
For comparison laser's wasm (private SDK, nightly) is 7 226 KB raw.

## Memory (release, local Synapse, 2 rooms)

| state | RSS (`ps`) | physical footprint (`vmmap`) |
|---|---:|---:|
| headless, synced | 19 MB | 7.9 MB |
| window, synced + room open | 143 MB | 56.3 MB (was 72.7 MB with Inter + FreeType + icons) |

RSS is dominated by resident pages of the dyld shared cache (AppKit & co.,
~700 MB of `__TEXT` mapped); footprint is the process-private number. Of the
~63 MB window footprint about 17 MB is IOSurface, 8 MB CG raster data and
~28 MB malloc (the CPU rasteriser's buffers for a 900×600 window at 2×).
The SDK + sync itself is the ~7 MB headless figure plus ~11 MB once a room
is open.

## Where the bytes go (stable build before the icon/store trims, `cargo bloat --profile bloat`)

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

Sections (current stable): `__text` 7.2 MB, `__const` 0.9 MB, `__cstring`
0.1 MB (was 0.85 MB with the icon SVGs), `__gcc_except_tab` 6 KB (1.2 MB before
the kit stopped pulling in C++ unwinding via FreeType); nightly has 1 KB.

## Not yet tried

* `curve25519-dalek` precomputed tables (~125 KB `__const`) via vodozemac.
* std (~0.9 MB): more `build-std` features, or `-Zlocation-detail=none` effects on
  what remains.
* matrix_sdk_sqlite (~1 MB .text): fewer migrations (`legacy-migrations`-style
  feature as laser did for IndexedDB).
* The kit itself: Blender widgets we never show (number sliders, colour
  pickers, menus, file browser code paths).

| 2026-11-08 | egui branch: eframe 0.37 glow + accesskit + system_fonts, same SDK | 11,630 KB stable | main at the same commit: 10,072 KB |
| 2026-11-09 | egui + walkers (locations, +285 KB) + MatrixRTC calls (matrix-rust-rtc, csfu-client, wtransport/quinn + WebSocket fallback, cpal, nokhwa) with Opus and libvpx linked statically, attachment menu (rfd) | 15,139 KB | calls cost about 3 MB, of which the two codecs are about 1.5 MB (libvpx VP8 encoder+decoder, libopus) |

### egui branch memory (release, local Synapse, room open, 10 s after launch, `footprint`)

| build | footprint | of which |
|---|---:|---|
| main (blenderui) | 77 MB | 17 MB IOSurface, 33 MB malloc (CPU raster buffers), 8 MB CG raster |
| egui (glow) | 91 MB | 42 MB IOSurface (GL swapchain at 2×), 21 MB malloc |

RSS: 162 MB vs 119 MB (shared-cache pages, not meaningful). `vmmap`'s
"physical footprint" line is unstable for the GL process (90-270 MB between
runs, counting reclaimable graphics memory); `footprint(1)` is the number above.
