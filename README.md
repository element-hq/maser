# maser

A small, native desktop Matrix client: Rust, [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk)
and [egui](https://github.com/emilk/egui), with no web view. It is an experiment in how small and
fast a full-featured client can be (the release binary is about 18 MB) and how far Element's
[Compound](https://compound.element.io) design carries on a native toolkit.

Status: experimental. macOS (Apple silicon) is the platform it is developed and tested on. Linux
and Windows builds cross-compile but have never been run.

## Features

* **Accounts**: password or OAuth 2.0 (MAS) login, several accounts at once in one merged room
  list, each with its own colour.
* **Encryption**: end-to-end encryption, session verification (recovery key or emoji with
  another device), key backup.
* **Room list**: sections (favourites, invites, people, rooms, low priority) in a choice of
  layouts, optional filter pills, spaces, unread and mention counts, recent threads under their
  room, a Cmd-K switcher.
* **Timeline**: rich text, replies, edits (with history), reactions (with an emoji picker), read
  receipts, typing notifications, threads in a side panel, pills for Matrix links.
* **Custom emoji**: MSC2545 image packs (your own, the room's, and rooms enabled everywhere) in
  the picker, as reactions, and in messages as `:shortcode:`, with an editor for your own pack
  (Settings) and a room's (Room settings).
* **Media**: images (with a zooming viewer), files and video with upload and download progress, an in-app video player,
  static and live location sharing on a map.
* **Composer**: Markdown, mentions and room completion, per-room drafts, attachments by picker,
  paste or drag and drop.
* **Rooms**: public directory, create rooms and chats, invites, room settings, member list and
  profiles, power levels, remove and ban.
* **Calls**: MatrixRTC voice and video (Opus, VP8 simulcast, SFrame) over
  [csfu](https://github.com/csfu), a WebTransport SFU, rather than WebRTC.
* **Updates**: on macOS the app checks for signed releases and updates itself.

## Building

maser builds against patched checkouts of its main dependencies, expected as sibling directories:

| directory | what |
|---|---|
| `../matrix-rust-sdk` | matrix-rust-sdk, trimmed for size |
| `../ruma` | ruma, with a compile-time allowlist of event types (`.cargo/config.toml`) |
| `../matrix-rust-rtc` | MatrixRTC signalling |
| `../csfu` | the SFU's client library |

These forks are not published yet, so for now the project cannot be built from this repository
alone.

```sh
cargo run --release        # the bare binary
./bundle.sh                # wraps it as target/release/maser.app
```

Use the `.app` for anything that needs a macOS permission prompt (camera, microphone, location).
Needs a recent stable Rust and CMake (Opus is built from source; libvpx is vendored for macOS
arm64). `./cross.sh linux|windows` cross-compiles with cargo-zigbuild.

Sessions, stores and settings live in `~/.maser`.

The code is rustfmt-clean (the defaults: 100 columns), which a commit hook checks: set it up once
per clone with `git config core.hooksPath .githooks` (and `git config blame.ignoreRevsFile
.git-blame-ignore-revs`, so `git blame` skips the reformatting). rustfmt leaves alone what it
cannot fit, and macro bodies: keep those to 100 columns by hand.

### In a browser

```sh
web/build.sh          # release: about 17.9 MB of wasm, 4.9 MB brotli (`web/build.sh quick` to try things)
web/serve.sh          # http://localhost:8090
```

Needs the `wasm32-unknown-unknown` target, `wasm-bindgen-cli` (the version in Cargo.lock) and,
for release, `wasm-opt` and `brotli`. The same app on the same canvas (eframe's web backend),
with the browser's own IndexedDB (the SDK's stores), localStorage (ours), fetch, file dialogs
and downloads; videos play in a `<video>` laid over the canvas, and voice messages record and play
through WebAudio (`web/voice-test.mjs` tries that end to end with Playwright).

Calls are Chromium only (WebTransport and WebCodecs: Opus and VP8 are the browser's, each
tile a `<video>` over the canvas). An SFU with a self-signed certificate has to be named by
its hash, `?MASER_SFU_HASH=<base64 SHA-256 of the DER certificate>`:

```sh
echo | openssl s_client -connect cirrus.arasphere.net:4480 2>/dev/null \
  | openssl x509 -outform der | openssl dgst -sha256 -binary | base64
```

Messages can be translated there (an experiment: the translate button on a message's hover
bar for that message, and the one in the room's header for every message in view of the room
while it is on): Bergamot, Mozilla's engine, as a 5 MB wasm module of its own that `web/build.sh` fetches
from npm and the page loads when first asked, with a model of 20 to 30 MB per language pair
from Mozilla's bucket of those Firefox uses (directly on localhost; elsewhere by way of
`translate-models/` beside the page, which the host must proxy there: `web/_redirects` does
on Netlify). The room's button leaves alone what is in the browser's language, and what is
too short to tell. Each guesses the language: the menu under the room's button (on hover, or a right
click), and "Translate from…" in a message's menu, say it instead. That menu can also have what
you send in the room translated into its language. Translations are remembered (in the
account's store), so each text is translated once.

The desktop app has the same with `cargo build --release --features bergamot`: the engine is
then linked in (`bergamot.sh` builds it the first time, which wants cmake and a few minutes;
some 5 MB more of binary) and the models are kept in `~/.maser/translate` once fetched. So
far only on an arm64 Mac.

The test hooks below are query parameters there (`?MASER_OPEN=room%20name&MASER_KEYS=...`;
spaces as `%20`, not `+`). Message search there has no index: it scans the events the rooms'
caches have loaded for all of the words. Not in the web build yet: rich copy and paste.

## Releases

`./release.sh <version>` tags a release; GitHub Actions (`.github/workflows/release.yml`) builds
the macOS bundle, signs it with the project's ed25519 update key and attaches it to the GitHub
release. A small public manifest ([maser-releases](https://github.com/ara4n/maser-releases)) tells
running apps that a newer version exists. The app then has the user's browser download the build
(which needs access to this repository), verifies its signature and replaces itself. Builds are
ad-hoc code signed, not notarised.

## Testing

There is no headless mode: smoke tests drive the real window through environment hooks and take
screenshots.

```sh
MASER_OPEN="room name" MASER_KEYS="appsettings" maser --screenshot out.png --wait 8
```

`MASER_KEYS` takes a list of steps (keys, clicks, and one or more hooks per feature) and
`MASER_TRACE=1` logs timeline, scroll and sync state. The hooks are listed feature by feature in
[NOTES.md](NOTES.md). Use a throwaway `HOME`: tests act on whatever session is in `~/.maser`.

## Source layout

| file | what |
|---|---|
| `main.rs` | shared types: commands to the SDK thread, view state, snapshots |
| `app.rs` | frame loop and test hooks |
| `backend.rs`, `sdk.rs` | the SDK thread: sync, timelines, media |
| `roomlist.rs`, `timeline.rs`, `composer.rs`, `panels.rs`, `media.rs`, `text.rs` | the view |
| `actions.rs`, `rooms.rs`, `modals.rs`, `login.rs` | message actions, room management, dialogs, login |
| `rtc.rs`, `video.rs`, `geo.rs` | calls, video playback, location |
| `emoji.rs` | emoji picker, custom emoji (MSC2545) |
| `update.rs` | self-update |
| `cpd.rs` | Compound's design tokens, generated by `./cpd.py` from a `../compound-design-tokens` checkout (rerun it by hand when Compound changes) |

The UI thread renders plain snapshot structs; a tokio thread owns the SDK clients and pushes
snapshots and timeline diffs to it.

## Known gaps

* PNG, JPEG and GIF images decode (no WebP: one shows as the server's still thumbnail). GIFs
  animate while pointed at, or always (Settings).
* The emoji picker has no skin tones; the pack editor handles one pack per room and
  no per-image usage.
* Verification has no QR codes, and recovery cannot be set up from the app.
* Calls have no screen sharing.
* Thread lists show the first page only; no typing notifications in threads.
* Self-update is macOS only.

## More

* [NOTES.md](NOTES.md): implementation notes and history.
* [RESULTS.md](RESULTS.md): binary size and memory measurements (mostly from the earlier
  blenderui version).
