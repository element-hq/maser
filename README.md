# maser

Desktop sibling of [laser](../laser): how small (binary and RSS)
can a native Matrix client be on matrix-rust-sdk, with
[blenderui](https://crates.io/crates/blenderui) (Blender's UI toolkit via a C
kit, gpui-style Rust API) instead of a web view?

Scope: password login, room list, timeline, composer, back-pagination.

## Architecture

```
blenderui window (UI thread)  ──Cmd queue──▶  tokio thread: matrix-sdk + matrix-sdk-ui
  Render from snapshot structs ◀──UiSender──   SyncService, Timeline per open room
```

* `src/main.rs` is the whole thing. The SDK thread polls once a second, diffs
  `Vec<RoomSummary>` / `Vec<Item>` snapshots against the last ones and pushes
  changes to the view through `App::ui_sender()` (same snapshot-and-diff shape as
  laser's JSON API, minus the serialisation).
* Builds against two sibling checkouts, forked from laser's `laser` branches
  onto a local `maser` branch (local work only, never pushed):
  `../matrix-rust-sdk` (no regex, opt-in spaces/stickers/backups/
  verification) and `../ruma` (`RUMA_EVENT_ALLOWLIST` compile-time allowlist for
  event-enum deserializers, set in `.cargo/config.toml`; after editing it run
  `cargo clean -p ruma-events`).
* State: sqlite store in `~/.maser/` using the **system** libsqlite3 (not
  `bundled`), plus `session.json` (homeserver + tokens).
* blenderui with `default-features = false, features = ["freetype"]`: no image
  codecs, video, GPU path, file browser.

## Build & measure

```
cargo run --release
./size.sh            # binary size + idle RSS/footprint, release profile
./size.sh baseline   # plain --release for comparison
./build-nightly.sh   # nightly build-std + immediate-abort, smallest build (target-nightly/)
```

Needs CMake and a C compiler (blenderui-sys builds the BUI kit from source).
macOS Cocoa backend is marked experimental upstream; it works here.

Headless smoke test (no window, no screen-recording permission needed):

```
maser --screenshot out.ppm --steps "wait 5;click 120 12;wait 3;click 500 581;type hi;wait 1;click 858 581;wait 3"
```

Steps are `wait <s>`, `click <x> <y>`, `type <text>`, `key <keysym>`; the final
frame is written as a binary PPM (`sips -s format png out.ppm --out out.png`).

## Known gaps

* No Enter-to-send: blenderui 0.5 forwards only change and click events from
  the kit's text fields to Rust (`widget_event` drops keys and `BK_EV_SUBMIT`).
  Use the Send button until that is fixed upstream.
* Password login only; OIDC needs a browser hand-off and a loopback redirect
  (laser's flow), not started.
* `input_type("password")` renders the text unmasked in the kit field.
* Timeline is a plain scrolling div, not the kit's virtual chat list; fine for
  a few hundred items.

## Size log

See RESULTS.md.
