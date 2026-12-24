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
* **Calls**: MatrixRTC voice and video, in builds that have calls: what makes them is a crate
  of its own, built on this one, and is not in this repository.
* **Updates**: on macOS the app checks for signed releases and updates itself.

## Hadron rooms and their transports (branch `hadron`)

This branch builds on the hadron SDK stack: rooms encrypted with MLS and held by their members'
devices, not by a server (`docs/hadron/` in the SDK checkout). An account's hadron rooms are
carried by what it was logged in on:

| transport | how | build |
|---|---|---|
| Matrix | the homeserver's to-device messages; ordinary rooms work as ever beside them | always |
| with a direct route (iroh) | beside either of the others: devices that have met reach each other directly (local network, or through n0's relays too), and the server or mixnet carries what the route cannot. The members of an account's rooms learn its device's address | feature `iroh` (default; native only) |
| Katzenpost Pigeonhole | a group on the mixnet's storage in the homeserver's place, through a Katzenpost client daemon: no homeserver, no password, a user id of one's own choosing, hadron rooms only | feature `pigeonhole` (native only): it links `pigeonhole_protocols`, which is AGPL-3.0-only, and so is a binary built with it |

The login page chooses between Matrix and the mixnet (in a `pigeonhole` build) and whether a route
is opened; Settings, Transport shows each account's and changes the route (from the next start).
It is kept beside the session, as `transport.json`.

* A hadron room is made with the Hadron switch of "Create a room". A user's devices share one
  place in a room, which goes into none until recovery is set up: Settings, Transport, "Set up
  recovery" (it shows the recovery key, which is what another device of the account is let in
  with).
* On a mixnet there is nobody to ask who a user id is, so people meet by a code handed over
  some other way. As it is logged in by default ("Rooms as groups of their own"), a room is a
  mixnet group of its own with no MLS, the login's group holds only the account's own devices,
  and two users meet in a group of the two of them: one shows a code (Settings, Transport,
  Contacts) and the other adds it. From then each can invite the other to rooms. Nothing needs
  setting up first (a first device makes its identity itself). Invite someone only once the
  mixnet has carried their keys over (until then: "is not a contact of ours"). Not there yet,
  in the SDK: a room of more than two, a second device, removing a member, leaving, receipts,
  typing and verification.
* With that switch off, rooms are hadron's own (MLS) and everyone meets in the one group: a
  device founds it or asks to join, and is shown a code to hand someone in it, who pastes it
  into "Admit a device". Recovery has to be set up, as above.
* Everything takes as long as the mixnet does: seconds to minutes a step on a local one.

```sh
cargo run --release --features pigeonhole
```

## Building

maser builds from this repository alone: cargo fetches its two forked dependencies from their public branches (`Cargo.lock` pins the commits).

| dependency | what |
|---|---|
| [matrix-rust-sdk-tachyon](https://github.com/element-hq/matrix-rust-sdk-tachyon), branch `matthew/maser` | matrix-rust-sdk with hadron and its transports (`matthew/tachyon`), with maser's SDK patches on top. It uses crates.io's ruma |
| [matrix-rich-text-editor](https://github.com/element-hq/matrix-rich-text-editor), branch `matthew/maser` | the composer's model, with fixes that are open as pull requests there |

To work on either, clone it beside maser and point cargo at it with a `[patch]` section. Calls are not part of this build: they are a crate of their own (`MASER_CALLS` names it to the scripts) that is not published.

```sh
cargo run --release        # the bare binary
./bundle.sh                # wraps it as target/release/maser.app
```

Use the `.app` for anything that needs a macOS permission prompt (camera, microphone, location).
Needs a recent stable Rust and CMake (Opus is built from source). `./cross.sh linux|windows` cross-compiles with cargo-zigbuild.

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
the macOS bundle and the Linux and Windows binaries (x86_64, by `cross.sh`), signs the bundle with
the project's ed25519 update key and attaches all three to the GitHub release. The release also carries a small manifest
(`latest.json`) that tells running apps that a newer version exists. The app then has the user's
browser download the build, verifies its signature and replaces itself. Builds are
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

For hadron: `MASER_HADRON=on|off` overrides whether an account has it (off unless switched on at
login or in Settings, Transport), `MASER_IROH=off|lan|relay` overrides its route, and
`MASER_PIGEONHOLE="@user:domain <daemon> <group> [found] [mls]"` logs in on a mixnet (`mls`:
rooms are hadron's, in one shared group). Hooks: `hadronon` (switches it on for the first account) and `takeup:<key>` (gives its recovery
key, for a device that has not taken its invisible chats up), `setup` (recovery; the key is logged), `hadron`
(the switch, in `dialog:create`), `joininvite` (accepts the first invitation), `admit:<code>`
(the code a joining device logs as `pigeonhole: voucher`), and `contact` (logs `pigeonhole:
contact code`) with `contact:<code>` (adds whose it is). `reset:<password>` resets the account's
identity as the verify prompt's button does (the new recovery key is logged).

Logs: the SDK's lines go to stderr with maser's own (`~/.maser/maser.log` when launched as an
app), at info and up unless `MASER_LOG` says otherwise (`MASER_LOG=debug`, or
`matrix_sdk::event_cache=debug`, as `RUST_LOG` would). Settings, "Report a problem" sends the
end of that log to Element's rageshake server, as Element Web's reports go (and under its app id
for now, labelled `maser`). `MASER_RAGESHAKE_URL` points a test at another server; the hook is
`report:<text>`.

An account says which key agreement its invisible chats use (account data
`org.matrix.experimental.hadron.suites`). Where that is not this build's (X-Wing by default; X25519
with `--no-default-features --features iroh`), the verify prompt and Settings say that they will
not appear here; nothing is shared between the two.

## Source layout

| file | what |
|---|---|
| `main.rs` | shared types: commands to the SDK thread, view state, snapshots |
| `app.rs` | frame loop and test hooks |
| `backend.rs`, `sdk.rs` | the SDK thread: sync, timelines, media |
| `roomlist.rs`, `timeline.rs`, `composer.rs`, `panels.rs`, `media.rs`, `text.rs` | the view |
| `actions.rs`, `rooms.rs`, `modals.rs`, `login.rs` | message actions, room management, dialogs, login |
| `rtc.rs`, `video.rs`, `geo.rs` | what the app needs of a call, video playback, location |
| `emoji.rs` | emoji picker, custom emoji (MSC2545) |
| `transport.rs` | what carries an account's hadron rooms: Matrix, an iroh route, Katzenpost Pigeonhole |
| `update.rs` | self-update |
| `cpd.rs` | Compound's design tokens, generated by `./cpd.py` from a `../compound-design-tokens` checkout (rerun it by hand when Compound changes) |

The UI thread renders plain snapshot structs; a tokio thread owns the SDK clients and pushes
snapshots and timeline diffs to it.

## Known gaps

* PNG, JPEG and GIF images decode (no WebP: one shows as the server's still thumbnail). GIFs
  animate while pointed at, or always (Settings).
* The emoji picker has no skin tones; the pack editor handles one pack per room and
  no per-image usage.
* Verification has no QR codes.
* Hadron: nothing marks a hadron room as one; a room made with the switch has no avatar; its
  threads are not listed; a direct route is changed only by restarting. On a mixnet: an account
  whose daemon cannot be reached at launch is not loaded (and so cannot be logged out), a new
  chat with someone is a new room each time, and attachments, calls and whatever else asks a
  homeserver fail.
* Calls have no screen sharing.
* Thread lists show the first page only; no typing notifications in threads.
* Self-update is macOS only.

## More

* [NOTES.md](NOTES.md): implementation notes and history.
* [RESULTS.md](RESULTS.md): binary size and memory measurements (mostly from the earlier
  blenderui version).

## Licence

[AGPL-3.0-only](LICENSE).
