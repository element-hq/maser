# maser: development notes

Implementation notes and history, kept as they were written: how things work, why, and the
smoke-test hooks for each feature. For an overview see [README.md](README.md).

maser began on [blenderui](https://crates.io/crates/blenderui) (Blender's UI toolkit) and moved to
egui. The opening, "Architecture", "Build & measure" and "Known gaps" sections describe the
blenderui version and are history; "Branch `egui`" describes the client as it is now.

Desktop sibling of [laser](../laser): how small (binary and RSS)
can a native Matrix client be on matrix-rust-sdk, with
[blenderui](https://crates.io/crates/blenderui) (Blender's UI toolkit via a C
kit, gpui-style Rust API) instead of a web view?

Scope: password or OIDC (MAS) login, room list with avatars/previews/unread
badges, timeline with avatars, timestamps, sender grouping, rich text
(`formatted_body` via ruma-html), colour emoji, reactions (toggle by clicking),
emotes (`m.emote` as "* sender body"; `/me ` in the composer sends one), emoji-only messages at double size,
Element Web's group-layout line spacing (18 px between senders, 1 + 22 + 3 px lines, 15 px body),
state events (runs of them folded into one line) and date dividers, infinite
back-scroll, rich room topic in the header (3 lines, click to expand), members
right panel (sorted, 50 more per scroll) with member profiles on avatar click,
composer with an attachment menu (plus button while the draft is empty: send a file via the
native picker or drag-and-drop onto the window, previewed with a caption field; images go with
a JPEG thumbnail and blurhash, EXIF orientation applied; or share a location from a map whose
centre is the pin, started at the device's fix (CoreLocation when the app is bundled; GeoClue on Linux and
Windows.Devices.Geolocation on Windows, both compiled by `./cross.sh linux|windows` but never run), else the
room's last share; the send button takes its place once there is text), log out, Dock icon, window title with the open room. Layout follows Compound (element-hq/compound: 300 px sidebar,
40/32 px avatars, decorative avatar colours from `useIdColorHash`) on Blender's
canvas and widgets.

## Architecture

```
blenderui window (UI thread)  ──Cmd queue──▶  tokio thread: matrix-sdk + matrix-sdk-ui
  Render from snapshot structs ◀──UiSender──   SyncService, Timeline per open room
```

* `src/main.rs` is the whole thing. The SDK thread follows the open room's
  `Timeline::subscribe()` diff stream (so local echo is immediate) and polls the
  room list once a second; both push plain snapshot structs to the view through
  `App::ui_sender()` (same snapshot shape as laser's JSON API, minus the
  serialisation).
* Builds against four sibling checkouts (see above for the blenderui pair), two forked from laser's `laser` branches
  onto a local `maser` branch (local work only, never pushed):
  `../matrix-rust-sdk` (no regex, opt-in spaces/stickers/backups/
  verification) and `../ruma` (`RUMA_EVENT_ALLOWLIST` compile-time allowlist for
  event-enum deserializers, set in `.cargo/config.toml`; after editing it run
  `cargo clean -p ruma-events`).
* Rich text: matrix-sdk-ui's `html` feature pulls in ruma-html (html5ever),
  which parses and sanitises `formatted_body`; the tree is mapped onto
  blenderui's HTML elements, so the UA stylesheet styles it. Links open in the
  browser; inline images show their alt text for now.
* Timeline scrolling: vendored blenderui gained bottom-anchored scroll
  containers (`Window::set_scroll_from_bottom`, `scroll_state`), so new
  messages and paginated history never move what is on screen. Wheeling up
  near the top paginates; rooms whose recent events are all joins/leaves keep
  paginating until there is a screenful of messages.
* Emoji: the kit's text engine has one face per run and no colour fonts, so
  emoji runs are rasterised with Apple Color Emoji through a small
  `BK_text_emoji_rgba` added to the vendored kit (`Image::emoji` in vendored
  blenderui) and inlined as images, cached per sequence and size. macOS only
  for now; elsewhere they fall back to the text font.
* Avatars: 80 px crop thumbnails via the SDK media API, decoded with the `image`
  crate (png + jpeg only), circle-masked, and handed to blenderui as RGBA
  (`Image::from_rgba`); the view caches them by `mxc://` URI.
* State: sqlite state, crypto, event-cache and (egui branch) media stores in
  `~/.maser/` using the **system** libsqlite3 (not `bundled`). `session.json`
  holds homeserver + tokens.
* blenderui with `default-features = false`: no image codecs, video, GPU path,
  file browser or FreeType (stb_truetype renders the same). `CFLAGS` in
  `.cargo/config.toml` pass `-DBUI_NO_INTER` (system font instead of the
  embedded 854 KB Inter) and `-DBUI_NO_ICONS` (needs the sibling
  `../blenderui-sys`: crates.io 0.5.0 plus a one-hunk patch compiling out
  Blender's 781 icon SVGs). `../blenderui` + `../blenderui-sys` also carry a
  `BK_WHEEL_PIXELS` patch so trackpad scrolling is pixel-precise instead of
  40 px steps; both are candidates to upstream.
* Log out lives in the macOS application menu ("maser" > Log out) through a
  small `BK_app_menu_add` added to the vendored kit and `App::add_app_menu_item`
  in vendored blenderui. It invalidates the session server-side, stops sync and
  deletes `~/.maser`.
* TLS: rustls with the `ring` provider (the SDK's default aws-lc-rs is ~350 KB
  bigger); `idna_adapter` pinned to 1.1 so `url` uses unicode-rs, not ICU.

## Build & measure

```
cargo run --release
./size.sh            # binary size + idle RSS/footprint, release profile
./size.sh baseline   # plain --release for comparison
./build-nightly.sh   # nightly build-std + immediate-abort, smallest build (target-nightly/)
```

Needs CMake and a C compiler (blenderui-sys builds the BUI kit from source).
macOS Cocoa backend is marked experimental upstream; it works here.

macOS only shows its Location, Camera and Microphone permission prompts to bundled apps, so
`./bundle.sh` wraps the binary as `target/release/maser.app` (with `Info.plist`, whose usage
strings are also linked into the bare binary as an `__info_plist` section by `build.rs`). Run
the `.app` for location sharing and real camera calls; the bare binary does everything else.

Headless smoke test (no window, no screen-recording permission needed):

```
maser --screenshot out.ppm --steps "wait 5;click 120 12;wait 3;click 500 581;type hi;wait 1;click 858 581;wait 3"
```

Steps are `wait <s>`, `click <x> <y>`, `type <text>`, `key <keysym>`; the final
frame is written as a binary PPM (`sips -s format png out.ppm --out out.png`).

## Branch `egui`

Session verification: the SDK's `verification_state()` feeds a modal that opens whenever this
device isn't cross-signed by its owner. Two ways through it: a recovery key
(`recovery().recover()`, which pulls the cross-signing secrets from secret storage and signs the
device) or "Verify with another device" (`UserIdentity::request_verification()` to the account's
other devices, emoji SAS; an incoming request from another device opens the same modal via a
to-device event handler). The side that did not send the request starts SAS once it is ready;
a SAS in `Started` state is accepted (the SAS object's `we_started` is about the request, not
the SAS). Verification is not optional: the modal has no "Not now", only "Log out" (and with
several accounts it moves on to the next one left unverified). "Cancel" cancels the request in flight: the SDK cancels both when a new request meets
a lingering one. Needs the `verification` + `backups` SDK features and the `m.key.verification.*`
events in the allowlist. Not covered: an account with no cross-signing identity yet (the
"verify with another device" path says so), setting up recovery, QR codes. Hook steps:
`recover:<key, _ for spaces>`, `verify`, `sas:yes|no` (waits for the emoji), `bootstrap:<password>`
(first device: cross-signing + recovery, prints the recovery key; test-only).
Day separators follow laser: a pill (11 px, compound subtle background, year only outside the
current one) above the first item of each local day, computed from timestamps rather than the
SDK's date dividers, and none above a partial load's first item until the room start is loaded.
The newest pill scrolled past is repainted stuck straddling the header hairline (via the layer
painter, since a panel painter's clip can't be widened) and fades over 250 ms as the next in-flow
pill comes within a pill height of it.
Every timeline row has a 44 px left gutter carrying its hh:mm, painted while the pointer is over
the row and always on the newest item; the name line no longer carries a time.
Test runs (`--screenshot`) keep the window always on top: macOS stops painting an occluded window,
which stalls the frame-driven hook steps and the screenshot.
Locations: `m.location` messages and live shares (MSC3489 `beacon_info` + `beacon`, which
matrix-sdk-ui aggregates into one `MsgLikeKind::LiveLocation` item per share) render a 320x180
OpenStreetMap thumbnail (walkers, no default features; tiles cached under `~/.maser/tiles`) with
a marker and a LIVE/ENDED badge; clicking opens a pannable map lightbox that re-reads the item each
frame, so a live share keeps moving. A stop `beacon_info` only applies if its fields match the
start's (the SDK matches by sender and content). Hook step `map` opens the lightbox on the newest
location item. walkers costs about 285 KB; the beacon event types are in the ruma allowlist.
Calling (`src/rtc.rs`): MatrixRTC voice calls over the cascading SFU, csfu (csfu
@ 049f6f4, sibling checkout `../csfu`), with matrix-rust-rtc (`../matrix-rust-rtc`) as the
signalling library: memberships, media keys over to-device, and its call engine. No WebRTC: csfu
is WebTransport pub/sub with SFrame (AES-GCM, keyed per sender and track) and Opus. maser
implements the engine's `MediaTransport`/`OwnFocusTransport`/`TransportConnection`, track handles
and `FrameKeyRing` for csfu: one session per call with the SFU in `MASER_SFU` (default
`cirrus.arasphere.net:4480`; for a local one run `csfu-server --bind 127.0.0.1:4433 --self-host 127.0.0.1:4433` and set `MASER_SFU=127.0.0.1:4433`, since `localhost` resolves to ::1 here), which our
membership publishes as `{"type":"cascading_sfu","service_url":..}`. Peers' tracks cascade through
our SFU from the one their membership names. A peer is subscribable once its key has arrived:
addresses are `HKDF(key, rtc_backend_identity, label)`, so one reconcile loop joins the key ring
and the membership list, watches each peer's root for its track list, and subscribes `m.audio`.
Audio is cpal (default devices, resampled to 48 kHz mono, 20 ms Opus frames two to a payload,
peers mixed with a 120 ms jitter floor). Video is VP8 (libvpx, see below): the camera is captured
at up to 720p 30 fps (nokhwa, AVFoundation, downscaled by an integer factor) and sent as three
simulcast layers on csfu's `m.video`, `m.video.h` and `m.video.q` tracks (full, half, quarter;
the quarter at 15 fps), each announced with its size. A receiver subscribes one layer per peer:
the smallest at least four fifths of the tile's physical height, re-picked whenever the layout
changes (the UI reports tile sizes through the engine's `MediaConstraints`; a switch unsubscribes
the old address and starts the decoder again at a keyframe). Frames go through csfu's payload
framing, sequence reordering and keyframe requests on the way in.
`MASER_TONE` substitutes a moving test card. Both codecs are bundled, not system libraries: Opus
is built from source by opusic-sys (cmake) behind `vendor/audiopus_sys`, a stand-in for the
`audiopus_sys` crate csfu-client links (the real one needs autotools or a system libopus), and
libvpx is linked statically from the archive and headers under `vendor/libvpx-1.17.0-macos-arm64`
(Homebrew's build; `.cargo/config.toml` points `env-libvpx-sys` at it, bindgen runs at build
time). Other targets need their own libvpx archive there. Tiles sit under the call strip; "Video off" mutes
the track (peers see the flag). The SFU link is WebTransport, falling back to the server's
WebSocket endpoint on the same port when QUIC cannot connect within 5 s (`MASER_FORCE_WS=1`
forces it); csfu-client carries a local commit for the WebSocket client link. Memberships use the pre-sticky room-state format
(`org.matrix.msc3401.call.member`): the MSC4354 sticky format needs `msc4354_enabled` on Synapse,
which the test server lacks. matrix-rust-rtc carries three local commits: no LiveKit token
override (needs a newer ruma), `JoinTransport::Custom` to publish an untyped transport, and the
room-state dialect offering a non-LiveKit focus verbatim. Calls need an encrypted room (keys are
only exchanged there) and a key sender whose device is cross-signed (the core's default). No
screen share or key-rotation aliasing, no reconnect beyond the engine's, no
active-speaker levels. Hanging up, and quitting during a call, close the SFU session (`SfuClient::close`, a second local csfu-client commit) and leave the membership before the process goes. Hook steps `call`, `mute`, `video`, `hangup`, `quit` (as closing the window), `sleep:<secs>`.
Key backup: the client is built with `BackupDownloadStrategy::AfterDecryptionFailure` (the SDK
default is `Manual`, under which recovery restores the backup key but no event ever asks the
backup for anything). Each undecryptable event then triggers one key download; the event cache's
redecryptor rewrites the stored UTDs when keys arrive, and the timeline updates. MASER_TRACE
prints backup state, redecryptor reports and the items a room opens with.
Login page: once a homeserver is typed (or at first paint for the default) the SDK thread
probes it for OAuth 2.0 auth metadata: with it, only the browser login is offered; without
it, only username and password.
`MASER_HS=<url>` prefills the field for smoke tests. Same SDK thread, commands and snapshots; the view is eframe 0.37 (glow backend,
accesskit, system fonts) instead of blenderui. What it buys: selectable text
everywhere, native draggable scrollbars, resizable side panels, colour emoji via
the platform font, screen-reader support via accesskit, and
`ScrollArea::show_rows` for the member list. Fonts: Inter Regular/Bold are
bundled (`assets/fonts`, ~690 KB) in place of egui's own (Ubuntu Light, Hack and its emoji fonts,
~1.4 MB); monospace, other scripts and emoji come from the system's fonts. What it costs: ~1.5 MB more binary (see RESULTS.md) and a heavier
dependency graph (winit, glutin, glow, accesskit). Smoke test:
`MASER_OPEN="room name" [MASER_PANEL=members] maser --screenshot out.png --wait 8`
(captures the real window; there is no headless mode).

Links in rich text and bare URLs (messages and topics) are clickable:
`Text` records link byte ranges while building the layout job and hit-tests
the galley on click. Compound icons (`assets/icons`, 48 px rasters of the
SVGs via rsvg-convert) for members/close/back/send. The open room gets a read
receipt on every timeline update, so unread badges clear. Timeline scrolling:
the first rendered event id (plus the paginating spinner) is the "content
above" key; when it changes and the content height changes, the offset shifts
by the growth and the frame is discarded and re-run (`request_discard`) so the
uncorrected layout is never painted. A timeline shorter than the viewport is
padded at the top (same discard trick) so it sits at the bottom and grows upward. Scroll animation is off because
an animated target outlives the frame that set it and fights those shifts.
egui's kinetic scroll physics (coasting and rubber band) are off: a programmatic offset past
the previous frame's bounds (a prepend shift, or the content rewrapping when a panel or the
window is resized) was read as overscroll, sprung back and left a velocity that coasted for
half a second (the "drift" after loading a timeline, and the bounce while resizing).
egui also lays the content out with the previous frame's offset and only sticks to the bottom
and clamps afterwards, so any frame whose content or viewport height changes (resize, rewrap, a
page landing) would paint once with a stale offset: the timeline compares the painted offset
with the final one and discards such a pass too (`max_passes` is 3: pad, prepend and stale
offset can each need one). Snapshots from the SDK thread are only drained on a frame's first
pass. The pagination spinner is painted over the top of the scroll area, not laid out in it, so
starting or finishing a page never changes the content height. `MASER_TRACE=1` prints the
per-frame scroll state. The client is built with
`handle_refresh_tokens()` and persists refreshed tokens to `session.json` (MAS
access tokens expire in minutes; without this, media and sync fail while cached
rooms still render). The last open room is remembered in `~/.maser/last_room` and reopened on launch.
`~/.maser/layout` (JSON, written half a second after it last changed) holds the window
position and inner size, both panel widths and the right panel's contents (`members` or
`member:<id>`, which resolves once the room opens); while a saved session restores, the
app draws that layout empty instead of a blank window or the login form. The side panels are capped so the centre column keeps 200 px (and the window has a
matching minimum size). Members panel has a live filter over name and id. Images and videos render as
thumbnails (server-scaled to fit 800x600, or the sender's thumbnail for encrypted
media) with their caption; a blurhash (`xyz.amorgan.blurhash`, decoded at 32x32)
shows until the thumbnail lands. Tapping an image, or the avatar in member info,
opens a full-window viewer of the original (thumbnail plus spinner while it
downloads; Esc or click closes). Tapping a video downloads it to the temp dir and
hands it to the OS player (`open` / `xdg-open`): no in-app video decoding. All
media goes through the SDK's sqlite media store, so avatars, thumbnails and
originals come back offline and are fetched once (default SDK retention policy).
`MASER_SHOTS=n` with `--screenshot` writes a series 100 ms apart; the input hook
also takes `right:<w>` (right panel width, as a separator drag would set it),
`size:<w>,<h>` (window inner size) and `open:<room name prefix>` (as a room list click), `say:<text, _ for spaces>` (sends in the open room), `retry` (sends again all that failed to send there), `logout` (signs the first account out, unasked), `appsettings` (the app settings dialog: theme and room list layout), `list:<0|1|2>` (the room list as resizable sections in one scroll, sections that each scroll, or whole sections), `pills:<yes|no>` (the filter pills along its top), `pill:<n>` (one of them on) and `combined:<yes|no>` (people and rooms as one section), `point:<x>,<y>` (moves the pointer) and `press` (clicks where it is), `attach:<path>` (opens the upload preview) and `upload` (sends it), `unsend` (cancels the newest upload under way) and `save:<path>` (downloads the newest attachment there), `loc:<lat>,<lon>` and `pick` (the location picker). `MASER_TRACE=1` also prints every timeline diff batch and the resulting item ids (`diffs:` / `items:`, local echoes prefixed `L:`). Cmd/Ctrl-K opens a room
switcher (name and canonical alias, arrows/Enter/Esc, all hits in a scrolling list;
`MASER_SWITCHER=<query>` pre-opens it and `MASER_KEYS="down enter"` injects input for
smoke tests: keys, `wait:<frames>`, `wheel:<px>`).

Source layout (egui branch): `main.rs` holds the shared types (`Cmd`, `Maser`, snapshots);
`app.rs` the frame loop and input hooks; `backend.rs`/`sdk.rs` the SDK thread; `panels.rs`,
`timeline.rs`, `composer.rs`, `media.rs`, `text.rs` the view; `actions.rs` what can be done
to a message; `rooms.rs` the directory, new chats/rooms, invites and room settings;
`modals.rs`, `login.rs`, `geo.rs`, `rtc.rs` the rest.

Messages: right-click for quick reactions, reply, edit, copy link (a `matrix:` URI), view
source, download and remove. Replies and edits go through the composer (context line above
it, close button or Esc to cancel; an edit gives the previous draft back). "(edited)" opens
the versions as word diffs. Files get a card with a download button. `matrix:` and matrix.to
links are pills (avatar and name; "Message from <user>" for events, whose sender is looked
up on demand) that navigate in-app: room, member panel, or scroll to and flash the message.

Rooms: the list header ("All chats" until spaces exist) has Explore (public directory search
and join) and a plus menu (start a chat, create a room). People are picked from the user
directory or by typing a Matrix id; the same picker invites from the members panel. Room
settings (cog in the room header) change name, avatar and topic and can turn encryption on.
Room list rows show the previewed message's author (username, "You" for ours) and time.

Room list (`roomlist.rs`): sections for Favourites, Invites, People (DMs), Rooms and Low
priority (empty ones are left out), each with a collapsing label and its own scroll; drag
the strip under a section to size it (the last open one takes the rest; heights and
collapsed state persist in `~/.maser/layout`). Right-click a room to favourite it, make it
low priority, mark it unread or copy its link; clicking an invitation offers accept/decline.
A green count is missed notifications, a grey dot a room that is merely unread. Clicking
the header title opens the space switcher (filterable tree of joined spaces, read from
`m.space.child` state every 5 s); choosing a space narrows the list to its rooms, through
subspaces. Cmd/Ctrl-K finds spaces too. When in any spaces, a rail at the far left shows
"All chats" and each space (tree order) with a badge of the notifications missed in its rooms. Hooks: `roomact:fav|low|unread|link|menu`,
`space:<name prefix>`, `spaces`, `collapse:<section label>`. Within a section, rooms with
missed notifications come first.

Accounts: several can be logged in at once. Each has its own session and stores (the first
in `~/.maser`, others in `~/.maser/accounts/<n>`) and its own SDK client and sync; the
backend merges their room lists (a room several are in appears once, tagged with each) and
acts as one "current" account, which the view sets (`Cmd::As`) to the identity talking in
the open room. Their avatars sit at the top of the rail: clicking one shows who it is, a
toggle (off: greyed, its rooms and spaces left out; it still syncs), a colour swatch,
Manage (the MAS account page, OAuth accounts only), Log out (click twice) and "Add another
account" (the login form in a modal). A toggled-on account has its colour as a line left
of its avatar; with more than one account every room row has a dog-ear at its top, against the list's left edge, in the colour of the account(s)
in it (fanned between them), and the composer shows who is talking, with a menu to switch
when several of ours are in the room. The DM, create-room and directory dialogs get a
dropdown for which account acts. The verify modal names the account it is for. Colours and
toggles persist in `~/.maser/layout`. Hooks: `account:<n>` (open its menu), `acctoggle:<n>`,
`swatch:<n>:<m>`, `as:<n>`, `login:<user>:<pass>`, `addaccount`, `dialogas:<n>`, `later`.

Threads: the client runs with the SDK's threading support on, so thread replies stay out
of the room's timeline (the root shows "N replies in thread"). The header's thread button
lists the room's threads in the right panel (first page of `/threads`); a message's menu
has "Reply in thread". An open thread is a second live timeline (`TimelineFocus::Thread`)
drawn in the right panel by the same timeline and composer code: its state (`View`) is
swapped into the app's own fields while it is drawn or updated (`Maser::within`), and its
commands travel wrapped in `Cmd::InThread`. The panel has a back button (to what it showed
before, if anything) and a close button. Threads active in the last day or with unread
messages hang under their room in the room list as one-line rows on a drawn tree, named by
their first message, bold with a dot or count when unread (the event cache's per-thread
counts). Not yet: typing in a thread, threads past
the first page. Hooks: `threads`, `thread:<n>`, `startthread`, `threadsay:<text>`,
`threadback`, `threadclose`.

Timeline extras: who is typing shows under the newest message (its space is kept once they
stop, until the timeline next changes) and our typing is sent; where we had read up to is
a green line that fades after 5 s; other people's read receipts are small overlapping faces
at the right (over four: the three most recent and "+N"). HTML messages render as blocks
(paragraphs, quotes behind a bar, lists, code), Matrix links in them as pills. View source
shows the decrypted and the encrypted form.

Composer: multiline (Shift-Enter for a line break), sent as Markdown rendered to HTML. A
matrix: or matrix.to link pasted in becomes a pill (its label on a pill background, the
link on hover), sent as a link so readers get a pill; timeline pills and named links show
their URL on hover too. Typing `@` or `#` lists matching members or rooms (by name or
alias) over the input: Up/Down, Enter or a click picks one, Esc dismisses. A pill in the
draft is its label between invisible marks (`PILL_MARK`) with its link kept beside
(`draft_pills`); the pill is painted over the text field, and a user pill sets
`m.mentions`. Hooks: `focus`, `paste:<text>`, `type:<text>`, `key:<up|down|enter|esc>`, `send`.

The right panel is remembered per room (`rooms` in `~/.maser/layout`): what it showed
(members, a member, the thread index, a thread) and its width. A file dropped on the window
goes to the thread when dropped over an open thread panel (decided once the pointer next
moves, since no positions arrive during an OS drag); the upload modal has a "Send in
thread" checkbox while a thread is open. Hook: `drop:<x>:<path>`. A
file to send is previewed in a modal (up to 800x600, a video by its poster) with a caption.

Members: a row opens the member's info: avatar (up to 256 px), power level (a dropdown
of Owner/Admin/Mod/User/Custom, options beyond our own power disabled), Message (DM),
and Remove/Ban (a modal asks the reason) when we may. Invite sits right of the filter.
Hooks: `member:<id prefix>`, `level:<n>`, `kick`, `ban`.

Cmd/Ctrl-[ and ] step back and forth through the rooms viewed (hooks `back`, `forward`).
The video scrubber seeks exactly; with it focused the arrow keys step a frame (hooks
`vseek:<secs>`, `vstep:<frames>`). Pasting into a composer a copied file, or an image when the
clipboard holds no text, opens the upload preview as picking it would (hook `pasteimage`). A link pasted over selected text makes that text a Markdown link to it (hook `selectall`; the hooks' own pastes never read the real clipboard).

Video (`video.rs`): sending one attaches a poster frame, size and length (Quick Look and
Spotlight, so macOS only); clicking one in the timeline downloads it and plays it in place
(AVPlayer, frames pulled into a texture) with play/pause, time, seek and mute. Elsewhere a
thread of ours plays it against a wall clock (sound through cpal), from one of two decoders:
Media Foundation's source reader on Windows (compiled, never run), and on Linux a static FFmpeg
that `cross.sh` builds with only what an mp4/mov/webm needs (H.264, HEVC, VP8, VP9, AAC, MP3,
Opus, Vorbis; no AV1; ~3 MB; LGPL). `./cross.sh mac` builds this Mac a binary with the FFmpeg
player in AVPlayer's place, which is how it is tested. Hook: `play` (newest video, muted).

Hooks for those: `act:menu|reply|edit|remove|history|source|link|translate|react`, `translateroom` (the room header's translate button; `translatefrom:<code>` turns it on from that language, `act:translatefrom` opens the newest message's list of languages) (on the newest
message each applies to), `cancel`, `goto:<matrix URI>`, `dialog:dm|create|invite|settings|explore`,
`find:<text>`, `choose`, `roomname:`/`roomtopic:`/`roomavatar:<value>`, `public`, `encrypt`,
`submit`, `quit`.

Gaps on this branch: emoji-presentation sequences (`❤\uFE0F`) are routed to an "emoji" family
by hand (`append`) because egui ignores the variation selector and would use
Inter's text glyph, and the platform emoji font can't go first since Apple
Color Emoji also claims space, digits, # and *; bare `❤` without the selector
stays monochrome; only png/jpeg media decode (no gif/webp); the topic collapses to one truncated line; no macOS app-menu
Log out.

## Known gaps

* Enter-to-send relies on the vendored blenderui patch that forwards the kit's
  `BK_EV_SUBMIT` as a Return key-down (after the change event).
* OIDC: dynamic registration as a native app, system browser (`$BROWSER` or
  `open`), one-shot loopback listener on 127.0.0.1 for the redirect. Tested
  against laser's Synapse + MAS stack on :8008.
* `input_type("password")` renders the text unmasked in the kit field.
* No text selection in the timeline: blenderui's layout engine has no
  selection model (the kit's own text fields and its virtual chat list do).
  Needs a selection pass in `../blenderui` (hit-test glyph runs, paint the
  range, copy to the pasteboard).
* The members panel is blenderui's `uniform_list` (O(visible rows) per frame;
  avatars fetched as rows scroll into view). Opening it runs one cheap
  ids-only store query, so the first page appears at once; rows resolve
  their name/avatar from the store as they come into view. Sorted by id
  (names aren't known up front). The SDK has no paginated member API.
* Timeline renders only the newest 100 items (plus 100 more per scroll-up
  before paginating). Variable-height rows rule out `uniform_list`; items
  already scrolled past are never dropped again, so a very long read-back
  session grows the element count.
* Scrollbars: vertical thumbs are draggable (vendored blenderui patch);
  horizontal ones are paint-only.

## Size log

See RESULTS.md.
