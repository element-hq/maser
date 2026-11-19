//! Rich text for egui: layout jobs with links, HTML rendering, emoji and fonts.

use super::*;

/// Laid-out text plus the byte ranges of its links.
#[derive(Default)]
pub(crate) struct Text {
    pub(crate) job: LayoutJob,
    pub(crate) links: Vec<(std::ops::Range<usize>, String)>,
    /// Byte ranges drawn as pills (Matrix links to rooms, users and messages).
    pills: Vec<(std::ops::Range<usize>, Pill)>,
    /// Custom emoji (MSC2545 inline images): the mark each is painted ahead of, its mxc URI, its
    /// size and what it is called.
    imgs: Vec<(std::ops::Range<usize>, String, f32, String)>,
    /// As a block of formatted text: space above, the indent of its text, the x (and an id) of
    /// each quote bar it sits in, and the list markers hung left of its first line (its own, at
    /// its indent; and those of the items around it that begin with it, each at its own).
    gap: f32,
    indent: f32,
    bars: Vec<(f32, u32)>,
    markers: Vec<(String, TextFormat, f32)>,
    /// A code block: its background goes right across, not only behind its text.
    pre: bool,
    /// The blocks that follow this one (formatted messages are several: paragraphs, quotes, list
    /// items).
    then: Vec<Text>,
}

/// A pill: its text, and whose avatar sits at its left (`id` and `name` pick the fallback
/// colour and initial).
struct Pill {
    label: String,
    id: String,
    name: String,
    avatar: Option<String>,
}

/// Something a pill was drawn without; `Maser::ui` fetches it.
pub(crate) enum Want {
    /// An avatar (mxc URI) not yet a texture.
    Avatar(String),
    /// A custom emoji (mxc URI) not yet a texture (`e:<uri>`).
    Emote(String),
    /// Who sent this event: (room id or alias, event id).
    Sender(String, String),
    /// A user's name and avatar.
    User(String),
}

/// What the UI thread knows for drawing pills. Fed from the snapshots it receives, read while
/// laying text out on the same thread.
#[derive(Default)]
struct Known {
    /// Name and avatar by Matrix id (rooms, their aliases, users).
    names: HashMap<String, (String, Option<String>)>,
    /// Sender by event id.
    senders: HashMap<String, String>,
    tex: HashMap<String, (egui::TextureId, Vec2)>,
    asked: std::collections::HashSet<String>,
    wants: Vec<Want>,
}

thread_local! { static KNOWN: std::cell::RefCell<Known> = Default::default(); }

/// Remember what these ids are called and look like: (id, name, avatar).
pub(crate) fn name_ids(names: impl IntoIterator<Item = (String, String, Option<String>)>) {
    KNOWN.with_borrow_mut(|k| {
        k.names.extend(
            names
                .into_iter()
                .map(|(id, name, avatar)| (id, (name, avatar))),
        )
    });
}

/// Remember who sent these events: (event, sender).
pub(crate) fn event_senders(senders: impl IntoIterator<Item = (String, String)>) {
    KNOWN.with_borrow_mut(|k| k.senders.extend(senders));
}

/// A user's name and avatar (asked for, once, when we do not know them yet).
pub(crate) fn face(id: &str) -> (String, Option<String>) {
    KNOWN.with_borrow_mut(|k| match k.names.get(id) {
        Some(n) => n.clone(),
        None => {
            if k.asked.insert(id.to_owned()) {
                k.wants.push(Want::User(id.to_owned()));
            }
            (
                id.trim_start_matches('@')
                    .split(':')
                    .next()
                    .unwrap_or(id)
                    .to_owned(),
                None,
            )
        }
    })
}

pub(crate) fn pill_tex(uri: String, tex: (egui::TextureId, Vec2)) {
    KNOWN.with_borrow_mut(|k| {
        k.tex.insert(uri, tex);
    });
}

pub(crate) fn pill_wants() -> Vec<Want> {
    KNOWN.with_borrow_mut(|k| std::mem::take(&mut k.wants))
}

/// The pill for a link to a Matrix room, user or message; None for any other URL.
/// `text` is the link's own text (an HTML mention carries the display name there).
fn pill(text: &str, url: &str) -> Option<Pill> {
    use matrix_sdk::ruma::{MatrixToUri, MatrixUri, matrix_uri::MatrixId};
    if !url.starts_with("matrix:") && !url.starts_with("https://matrix.to/") {
        return None;
    }
    let id = MatrixUri::parse(url)
        .map(|u| u.id().clone())
        .or_else(|_| MatrixToUri::parse(url).map(|u| u.id().clone()))
        .ok()?;
    let own = Some(text).filter(|t| *t != url && !t.trim().is_empty());
    KNOWN.with_borrow_mut(|k| {
        // A room, user or alias under its known name, else the link's text, else the id.
        let named = |k: &Known, id: &str, own: Option<&str>| {
            let known = k.names.get(id).cloned();
            let avatar = known.as_ref().and_then(|n| n.1.clone());
            let name = known
                .map(|n| n.0)
                .or(own.map(str::to_owned))
                .unwrap_or_else(|| id.to_owned());
            Pill {
                label: name.clone(),
                id: id.to_owned(),
                name,
                avatar,
            }
        };
        Some(match &id {
            MatrixId::User(u) => {
                if !k.names.contains_key(u.as_str()) && k.asked.insert(u.to_string()) {
                    k.wants.push(Want::User(u.to_string()));
                }
                named(k, u.as_str(), own)
            }
            MatrixId::Room(r) => named(k, r.as_str(), own),
            MatrixId::RoomAlias(a) => named(k, a.as_str(), None),
            // A message: "Message from" its sender, once we know who that is; its room until then.
            MatrixId::Event(r, e) => match k.senders.get(e.as_str()).cloned() {
                Some(s) => {
                    let p = named(k, &s, None);
                    Pill {
                        label: tf!("Message from {0}", 0 = p.name),
                        ..p
                    }
                }
                None => {
                    if k.asked.insert(e.to_string()) {
                        k.wants.push(Want::Sender(r.to_string(), e.to_string()));
                    }
                    let p = named(k, r.as_str(), None);
                    Pill {
                        label: if k.names.contains_key(r.as_str()) {
                            tf!("Message in {0}", 0 = p.name)
                        } else {
                            tr("Message").to_owned()
                        },
                        ..p
                    }
                }
            },
            _ => return None,
        })
    })
}

/// Brackets a pill's label in the composer's text (invisible): the draft holds the label,
/// `Maser::draft_pills` the link it stands for.
pub(crate) const PILL_MARK: char = '\u{2060}';
/// A custom emoji in the composer: its image's side, and the size its shortcode is laid out at
/// under it.
pub(crate) const EMOTE: f32 = SPACE_5X;
pub(crate) const HIDDEN: f32 = 1.0;

/// Swap the Matrix links just pasted into a draft for their pills' labels. Returns each
/// (marked label, link) and the byte where the last one ends (for the cursor).
pub(crate) fn pill_paste(
    draft: &mut String,
    pasted: &str,
) -> (Vec<(String, String)>, Option<usize>) {
    let (mut pills, mut end) = (vec![], None);
    for url in pasted.split_whitespace() {
        if let Some(p) = pill(url, url)
            && let Some(i) = draft.find(url)
        {
            let label = format!("{PILL_MARK}{}{PILL_MARK}", p.label);
            draft.replace_range(i..i + url.len(), &label);
            end = Some(i + label.len());
            pills.push((label, url.to_owned()));
        }
    }
    (pills, end)
}

/// The mention being typed up to the cursor (a byte offset): where it starts, its sigil
/// (@ for people, # for rooms) and what has been typed after that.
pub(crate) fn mention_at(draft: &str, cursor: usize) -> Option<(usize, char, &str)> {
    let before = draft.get(..cursor)?;
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || *c == PILL_MARK)
        .map_or(0, |(i, c)| i + c.len_utf8());
    let sigil = before[start..]
        .chars()
        .next()
        .filter(|c| matches!(c, '@' | '#' | ':'))?;
    let q = &before[start + 1..];
    // (An emoji's shortcode, two letters in: not a smiley, nor the colon after a word.)
    (sigil != ':'
        || (q.len() >= 2
            && q.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))))
    .then_some((start, sigil, q))
}

/// The bare word typed up to the cursor, for Tab to complete as someone's name: where it starts and
/// the word.
pub(crate) fn word_at(draft: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = draft.get(..cursor)?;
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || *c == PILL_MARK)
        .map_or(0, |(i, c)| i + c.len_utf8());
    (start < cursor && !before[start..].starts_with(['@', '#'])).then(|| (start, &before[start..]))
}

#[test]
fn mentions_at() {
    assert_eq!(word_at("hi ne", 5), Some((3, "ne")));
    assert_eq!((word_at("hi ", 3), word_at("hi @ne", 6)), (None, None));
    assert_eq!(mention_at("hi @al", 6), Some((3, '@', "al")));
    assert_eq!(mention_at("#", 1), Some((0, '#', "")));
    assert_eq!(mention_at("hi @al there", 12), None);
    assert_eq!(mention_at("mail a@b", 8), None);
    assert_eq!(mention_at("\u{2060}Bob\u{2060}@c", 11), Some((9, '@', "c")));
}

/// A pill painted over text laid out with `PILL_LEAD` ahead of its label (the composer's:
/// a text edit paints only text). `a` and `b`: the cursor's rects at the label's ends.
// ponytail: the selection highlight does not show through a pill; paint it under if that grates.
pub(crate) fn paint_pill(
    painter: &egui::Painter,
    a: Rect,
    b: Rect,
    url: &str,
    label: &str,
    f: &TextFormat,
) {
    let Some(p) = pill(label, url) else { return };
    if a.top() != b.top() {
        return;
    } // wrapped across rows: left as text, as in the timeline
    let tex = KNOWN.with_borrow_mut(|k| {
        p.avatar.as_ref().and_then(|u| {
            k.tex.get(u).map(|t| t.0).or_else(|| {
                k.wants.push(Want::Avatar(u.clone()));
                None
            })
        })
    });
    painter.rect_filled(
        Rect::from_min_max(
            pos2(a.left() - PILL_LEAD, a.top()),
            pos2(b.right() - SPACE_0_5X, b.bottom()),
        )
        .shrink2(Vec2::new(0.0, 1.0)),
        10.0,
        c(BORDER),
    );
    paint_avatar(painter, pill_avatar(a), tex, &p.id, &p.name);
    let g = painter.layout_no_wrap(label.to_owned(), f.font_id.clone(), c(TEXT_PRIMARY));
    painter.galley(
        pos2(a.left(), a.center().y - g.size().y / 2.0),
        g,
        Color32::PLACEHOLDER,
    );
}

/// A draft as it is sent: its pills as Markdown links (pills again for whoever reads it).
pub(crate) fn pill_expand(draft: &str, pills: &[(String, String)]) -> String {
    let mut out = draft.to_owned();
    // (A custom emoji's pill is its shortcode, which `emote_expand` makes the image.)
    for (label, url) in pills.iter().filter(|p| !p.1.starts_with("mxc://")) {
        out = out.replace(
            label,
            &format!(
                "[{}]({url})",
                label.trim_matches(PILL_MARK).replace(['[', ']'], "")
            ),
        );
    }
    out.replace(PILL_MARK, "")
}

/// Markdown links to Matrix things as just their text (a sent pill, in the plain body).
pub(crate) fn pill_plain(body: &str) -> String {
    let mut out = body.to_owned();
    for scheme in ["](matrix:", "](https://matrix.to/"] {
        while let Some(mid) = out.find(scheme)
            && let Some(open) = out[..mid].rfind('[')
            && let Some(close) = out[mid..].find(')')
        {
            let label = out[open + 1..mid].to_owned();
            out.replace_range(open..mid + close + 1, &label);
        }
    }
    // (And a custom emoji, sent as an image, by its shortcode.)
    while let Some(a) = out.find("<img data-mx-emoticon ")
        && let Some(alt) = out[a..].find("alt=\"")
        && let Some(end) = out[a..].find('>')
        && alt < end
    {
        let code = out[a + alt + 5..]
            .split('"')
            .next()
            .unwrap_or_default()
            .to_owned();
        out.replace_range(a..a + end + 1, &code);
    }
    out
}

#[test]
fn pill_pastes() {
    assert_eq!(
        pill_plain("ask [Bob](https://matrix.to/#/@bob:example.org) and [x](https://example.org)"),
        "ask Bob and [x](https://example.org)"
    );
    let mut d = "ask https://matrix.to/#/@bob:example.org now".to_owned();
    let (pills, end) = pill_paste(&mut d, "https://matrix.to/#/@bob:example.org");
    assert_eq!(d, "ask \u{2060}@bob:example.org\u{2060} now");
    assert_eq!(end, Some(d.len() - 4));
    assert_eq!(
        pill_expand(&d, &pills),
        "ask [@bob:example.org](https://matrix.to/#/@bob:example.org) now"
    );
    // Not a Matrix link: left alone. A label edited apart: plain text.
    assert_eq!(
        pill_paste(
            &mut "see https://example.org".to_owned(),
            "https://example.org"
        )
        .1,
        None
    );
    assert_eq!(
        pill_expand("ask \u{2060}@bob:example.or now", &pills),
        "ask @bob:example.or now"
    );
    assert_eq!(
        pill_expand(
            "so \u{2060}:blob:\u{2060}",
            &[(
                "\u{2060}:blob:\u{2060}".to_owned(),
                "mxc://hs/blob".to_owned()
            )]
        ),
        "so :blob:"
    );
}

#[test]
fn pill_labels() {
    name_ids([
        ("!r:hs".to_owned(), "Lounge".to_owned(), None),
        ("@a:hs".to_owned(), "Alice".to_owned(), None),
    ]);
    let label = |text, url| pill(text, url).map(|p| p.label);
    assert_eq!(
        label("x", "https://matrix.to/#/@a:hs").as_deref(),
        Some("Alice")
    );
    assert_eq!(
        label("Bob", "https://matrix.to/#/@b:hs").as_deref(),
        Some("Bob")
    );
    assert_eq!(
        label("matrix:u/b:hs", "matrix:u/b:hs").as_deref(),
        Some("@b:hs")
    );
    assert_eq!(label("x", "matrix:roomid/r:hs").as_deref(), Some("Lounge"));
    assert_eq!(
        label("x", "matrix:roomid/r:hs/e/ev").as_deref(),
        Some("Message in Lounge")
    );
    event_senders([("$ev".to_owned(), "@a:hs".to_owned())]);
    assert_eq!(
        label("x", "matrix:roomid/r:hs/e/ev").as_deref(),
        Some("Message from Alice")
    );
    assert_eq!(
        label("x", "https://matrix.to/#/%23room:hs").as_deref(),
        Some("#room:hs")
    );
    assert_eq!(label("x", "https://example.org/"), None);
    // An HTML mention is a pill too, under the link's text.
    let t = rich(
        "hi <a href=\"https://matrix.to/#/@c:hs\">Carol</a>!",
        "",
        14.0,
        Color32::WHITE,
    );
    assert_eq!(
        t.pills
            .iter()
            .map(|p| p.1.label.as_str())
            .collect::<Vec<_>>(),
        ["Carol"]
    );
}

/// Text with no links or pills, for previews and quotes.
pub(crate) fn plain_job(text: &str, size: f32, colour: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    append(
        &mut job,
        text,
        &TextFormat {
            font_id: FontId::proportional(size),
            color: colour,
            ..Default::default()
        },
    );
    job
}

/// `plain_job` with each of `marked`'s words highlighted wherever the text has it.
/// ponytail: ASCII case folding, whole query words; a hit the index found by stemming ("run" for
/// "running") is not lit.
pub(crate) fn marked_job(text: &str, marked: &str, size: f32, colour: Color32) -> LayoutJob {
    let plain = TextFormat {
        font_id: FontId::proportional(size),
        color: colour,
        ..Default::default()
    };
    let lit = TextFormat {
        background: Color32::from_rgba_unmultiplied(255, 196, 0, 96),
        ..plain.clone()
    };
    let (lower, words) = (text.to_ascii_lowercase(), marked.to_ascii_lowercase());
    let words: Vec<&str> = words.split_whitespace().collect();
    let (mut job, mut at) = (LayoutJob::default(), 0);
    // The earliest word from here on, the longest of those that start there.
    while let Some((i, w)) = words
        .iter()
        .filter_map(|w| lower[at..].find(w).map(|i| (at + i, *w)))
        .min_by_key(|(i, w)| (*i, usize::MAX - w.len()))
    {
        append(&mut job, &text[at..i], &plain);
        append(&mut job, &text[i..i + w.len()], &lit);
        at = i + w.len();
    }
    append(&mut job, &text[at..], &plain);
    job
}

#[test]
fn marked_job_lights_each_word() {
    let job = marked_job("Hello there, HELLO", "hello the", 13.0, Color32::WHITE);
    // "Hello", "the" and "HELLO" (the longer word wins where two start together).
    assert_eq!(
        job.sections
            .iter()
            .filter(|s| s.format.background != Color32::TRANSPARENT)
            .count(),
        3
    );
    assert_eq!(job.text, "Hello there, HELLO");
}

/// Room ahead of a pill's label: 2 px, the 16 px avatar, 4 px.
pub(crate) const PILL_LEAD: f32 = SPACE_5X;
/// After a pill's label: its rounded end, and a gap before what follows.
pub(crate) const PILL_TAIL: f32 = SPACE_2X;
/// A pill's avatar: as far inside the pill's left edge as inside its top and bottom.
fn pill_avatar(a: Rect) -> Rect {
    let d = a.height() - SPACE_1_5X;
    Rect::from_center_size(
        pos2(a.left() - PILL_LEAD + SPACE_0_5X + d / 2.0, a.center().y),
        Vec2::splat(d),
    )
}

impl Text {
    pub(crate) fn plain(text: &str, size: f32, colour: Color32) -> Text {
        let mut t = Text::default();
        t.append(
            text,
            &TextFormat {
                font_id: FontId::proportional(size),
                color: colour,
                ..Default::default()
            },
        );
        t
    }

    /// Its pills in order (blocks after the first aside: `inline` first for all): (label, link).
    pub(crate) fn mentions(&self) -> Vec<(String, String)> {
        self.pills
            .iter()
            .filter_map(|(r, p)| {
                Some((
                    p.label.clone(),
                    self.links
                        .iter()
                        .find(|(l, _)| l.start < r.end && r.start < l.end)?
                        .1
                        .clone(),
                ))
            })
            .collect()
    }

    /// Fixed line height (CSS `line-height`), so rows keep their pitch whatever font a glyph falls
    /// back to.
    pub(crate) fn leading(mut self, h: f32) -> Text {
        for s in &mut self.job.sections {
            s.format.line_height = Some(h);
        }
        for (_, f, _) in &mut self.markers {
            f.line_height = Some(h);
        }
        self.then = std::mem::take(&mut self.then)
            .into_iter()
            .map(|b| b.leading(h))
            .collect();
        self
    }

    /// All of it bold (bar what is in another face: code).
    pub(crate) fn strong(mut self) -> Text {
        for s in &mut self.job.sections {
            if s.format.font_id.family == egui::FontFamily::Proportional {
                s.format.font_id.family = bold_family();
            }
        }
        self
    }

    /// Each row centred in the width it is shown in.
    pub(crate) fn centred(mut self) -> Text {
        self.job.halign = Align::Center;
        for b in &mut self.then {
            b.job.halign = Align::Center;
        }
        self
    }

    /// As one line of one size, for a preview: blocks run together, headings no bigger than the
    /// rest.
    pub(crate) fn inline(mut self, size: f32) -> Text {
        for b in std::mem::take(&mut self.then) {
            if !self.job.text.ends_with(' ')
                && let Some(last) = self.job.sections.last_mut()
            {
                self.job.text.push(' ');
                last.byte_range.end += 1;
            }
            let off = self.job.text.len();
            self.job.text.push_str(&b.job.text);
            self.job
                .sections
                .extend(b.job.sections.into_iter().map(|mut s| {
                    s.byte_range = s.byte_range.start + off..s.byte_range.end + off;
                    s
                }));
            self.pills.extend(
                b.pills
                    .into_iter()
                    .map(|(r, p)| (r.start + off..r.end + off, p)),
            );
            self.imgs.extend(
                b.imgs
                    .into_iter()
                    .map(|(r, u, h, n)| (r.start + off..r.end + off, u, h, n)),
            );
            self.links.extend(
                b.links
                    .into_iter()
                    .map(|(r, u)| (r.start + off..r.end + off, u)),
            );
        }
        // Whitespace runs (a code block's lines and indents) are one space: `to[i]` is where byte i
        // went.
        let (mut text, mut to) = (String::new(), Vec::with_capacity(self.job.text.len() + 1));
        for ch in self.job.text.chars() {
            to.extend(std::iter::repeat_n(text.len(), ch.len_utf8()));
            if !ch.is_whitespace() {
                text.push(ch)
            } else if !text.ends_with(' ') {
                text.push(' ')
            }
        }
        to.push(text.len());
        self.job.text = text;
        for s in &mut self.job.sections {
            s.byte_range = egui::text::ByteIndex(to[s.byte_range.start.0])
                ..egui::text::ByteIndex(to[s.byte_range.end.0]);
            s.format.font_id.size = size;
            s.format.line_height = None;
        }
        self.job
            .sections
            .retain(|s| s.byte_range.start != s.byte_range.end);
        for (r, _) in &mut self.pills {
            *r = to[r.start]..to[r.end];
        }
        for (r, _, h, _) in &mut self.imgs {
            *r = to[r.start]..to[r.end];
            *h = h.min(size * 4.0 / 3.0);
        }
        for (r, _) in &mut self.links {
            *r = to[r.start]..to[r.end];
        }
        self
    }

    /// Append, linkifying bare http(s) URLs.
    pub(crate) fn append(&mut self, text: &str, f: &TextFormat) {
        let mut rest = text;
        while let Some(i) = [
            "http://",
            "https://",
            "matrix:r/",
            "matrix:roomid/",
            "matrix:u/",
        ]
        .iter()
        .filter_map(|s| rest.find(s))
        .min()
        {
            let end = i + rest[i..]
                .find(char::is_whitespace)
                .unwrap_or(rest.len() - i);
            let end = i + rest[i..end]
                .trim_end_matches(['.', ',', ';', ':', ')', '!', '?', '>', '"', '\''])
                .len();
            append(&mut self.job, &rest[..i], f);
            self.link(&rest[i..end], &rest[i..end], f);
            rest = &rest[end..];
        }
        append(&mut self.job, rest, f);
    }

    pub(crate) fn link(&mut self, text: &str, url: &str, f: &TextFormat) {
        let start = self.job.text.len();
        match pill(text, url) {
            // A pill: an avatar and the target's name on a rounded background (both painted in
            // `show`): room for the avatar ahead of the label, and for the pill's end after it.
            Some(p) => {
                let f = TextFormat {
                    color: c(TEXT_PRIMARY),
                    ..f.clone()
                };
                // its own section: a plain append may merge into the last
                self.job.append("", PILL_LEAD, f.clone());
                append(&mut self.job, &p.label, &f);
                self.job
                    // room for the pill's end, and a gap after it
                    .append(&PILL_MARK.to_string(), PILL_TAIL, f.clone());
                self.pills.push((start..self.job.text.len(), p));
            }
            None => append(&mut self.job, text, &link_format(f)),
        }
        self.links
            .push((start..self.job.text.len(), url.to_owned()));
    }

    /// A custom emoji in the line: room for it ahead of an invisible mark, where `block` paints it.
    fn image(&mut self, uri: &str, name: &str, f: &TextFormat) {
        let (start, h) = (self.job.text.len(), (f.font_id.size * 4.0 / 3.0).round());
        // its own section, as a pill's lead is
        self.job.append(&PILL_MARK.to_string(), h, f.clone());
        self.imgs.push((
            start..self.job.text.len(),
            uri.to_owned(),
            h,
            name.to_owned(),
        ));
    }

    /// A quiet trailing marker that is a link, such as " (edited)" to the edit history.
    pub(crate) fn note(mut self, text: &str, url: &str) -> Text {
        // On the last block, where the text ends.
        if let Some(last) = self.then.pop() {
            self.then.push(last.note(text, url));
            return self;
        }
        // A size below the text it trails (on a system line, itself small, the smallest), so it
        // reads as a marker.
        let size = if self
            .job
            .sections
            .last()
            .is_some_and(|s| s.format.font_id.size <= FONT_SIZE_BODY_SM)
        {
            FONT_SIZE_BODY_XS
        } else {
            FONT_SIZE_BODY_SM
        };
        let f = TextFormat {
            font_id: FontId::proportional(size),
            color: c(TEXT_SECONDARY),
            line_height: self.job.sections.last().and_then(|s| s.format.line_height),
            ..Default::default()
        };
        append(&mut self.job, " ", &f);
        let start = self.job.text.len();
        append(&mut self.job, text, &f);
        self.links
            .push((start..self.job.text.len(), url.to_owned()));
        self
    }

    /// Show as a label; clicks on a link open it (returns true), hovering shows a hand.
    /// Blocks stack, each at its indent, with quote bars down their left (truncated: the first
    /// only).
    pub(crate) fn show(
        mut self,
        ui: &mut egui::Ui,
        truncate: bool,
        sense: Sense,
    ) -> (egui::Response, bool) {
        let then = std::mem::take(&mut self.then);
        let centred = self.job.halign == Align::Center;
        if truncate || (then.is_empty() && self.indent == 0.0 && self.gap == 0.0 && !centred) {
            return self.block(ui, truncate, sense);
        }
        let left = ui.cursor().left();
        let (mut all, mut opened, mut quoted): (Option<egui::Response>, bool, Vec<(f32, u32)>) =
            (None, false, vec![]);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for b in std::iter::once(self).chain(then) {
                let (gap, bars, indent, markers) =
                    (b.gap, b.bars.clone(), b.indent, b.markers.clone());
                ui.add_space(gap);
                let (r, o) = ui
                    .horizontal_top(|ui| {
                        ui.add_space(indent);
                        b.block(ui, false, sense)
                    })
                    .inner;
                for (m, f, at) in markers {
                    let g = ui.painter().layout_job(LayoutJob::single_section(m, f));
                    ui.painter().galley(
                        pos2(left + at - SPACE_1_5X - g.size().x, r.rect.top()),
                        g,
                        Color32::PLACEHOLDER,
                    );
                }
                // A bar runs on through the gap from a block above in the same quote.
                for (n, (x, _)) in bars.iter().enumerate() {
                    let top = r.rect.top()
                        - if quoted.get(n) == Some(&bars[n]) {
                            gap
                        } else {
                            0.0
                        };
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            pos2(left + x, top),
                            pos2(left + x + SPACE_0_5X, r.rect.bottom()),
                        ),
                        1.0,
                        c(TEXT_SECONDARY),
                    );
                }
                quoted = bars;
                opened |= o;
                all = Some(match all.take() {
                    Some(a) => a.union(r),
                    None => r,
                });
            }
        });
        (all.unwrap(), opened)
    }

    fn block(mut self, ui: &mut egui::Ui, truncate: bool, sense: Sense) -> (egui::Response, bool) {
        self.job.wrap.max_width = ui.available_width();
        if truncate {
            self.job.wrap.max_rows = 1;
            self.job.wrap.break_anywhere = true;
        }
        let across = self
            .pre
            .then(|| egui::Rangef::new(ui.cursor().left(), ui.max_rect().right()));
        let galley = ui.fonts_mut(|f| f.layout_job(self.job));
        let (code_bg, pill_bg) = (
            ui.painter().add(egui::Shape::Noop),
            ui.painter().add(egui::Shape::Noop),
        );
        // (Clicks are taken only where there is a link to click: text without one leaves them to
        // what is under it.)
        // Centred: each row about the middle of the width there is (`show` has put this in a row).
        let centred = galley.job.halign == Align::Center;
        if centred {
            ui.add_space(((ui.available_width() - galley.size().x) / 2.0).max(0.0));
        }
        let mut resp = ui.add(
            Label::new(galley.clone())
                .selectable(!truncate || !self.links.is_empty())
                .sense(if self.links.is_empty() {
                    sense
                } else {
                    sense | Sense::CLICK
                }),
        );
        // Where the galley's origin is (the label paints a centred one from its middle).
        let origin = if centred {
            resp.rect.center_top()
        } else {
            resp.rect.min
        };
        if let Some(x) = across {
            let block = Rect::from_x_y_ranges(x, resp.rect.y_range());
            ui.painter().set(
                code_bg,
                egui::Shape::rect_filled(
                    block.expand2(Vec2::new(SPACE_1X, 0.0)),
                    4.0,
                    c(BG_SUBTLE),
                ),
            );
        }
        let at = |byte: usize| {
            galley.pos_from_cursor(egui::text::CCursor::new(
                galley.text()[..byte].chars().count(),
            ))
        };
        // Cut short, the row ends in an ellipsis: a pill wholly past it is not drawn (it would land
        // on the ellipsis).
        let shown = if galley.elided {
            galley
                .rows
                .last()
                .map_or(0, |r| r.glyphs.len().saturating_sub(1))
        } else {
            usize::MAX
        };
        for (r, uri, h, name) in self
            .imgs
            .iter()
            .filter(|(r, ..)| galley.text()[..r.start].chars().count() < shown)
        {
            let a = at(r.start).translate(origin.to_vec2());
            let (key, rect) = (
                format!("e:{uri}"),
                Rect::from_center_size(pos2(a.left() - h / 2.0, a.center().y), Vec2::splat(*h)),
            );
            let still = KNOWN.with_borrow_mut(|k| {
                k.tex.get(&key).copied().or_else(|| {
                    k.wants.push(Want::Emote(uri.clone()));
                    None
                })
            });
            let anim = anim_frame(
                ui,
                &key,
                Some(&MediaSource::Plain(uri.as_str().into())),
                96,
                rect,
                false,
            );
            if let Some(t) = anim.or(still.map(|s| s.0)) {
                ui.painter().image(
                    t,
                    still.map_or(rect, |s| fit(rect, s.1)),
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            // Pointed at, it says what it is called (as its sender had it).
            if !name.is_empty() && ui.rect_contains_pointer(rect) {
                resp.clone().on_hover_text_at_pointer(name);
            }
        }
        if !self.pills.is_empty() {
            // ponytail: a pill that wraps across rows gets no background (its text still links).
            let shapes = self
                .pills
                .iter()
                .filter(|(r, _)| galley.text()[..r.start].chars().count() < shown)
                .filter_map(|(r, p)| {
                    let off = origin.to_vec2();
                    let (a, b) = (at(r.start).translate(off), at(r.end).translate(off));
                    let tex = KNOWN.with_borrow_mut(|k| {
                        p.avatar.as_ref().and_then(|u| {
                            k.tex.get(u).map(|t| t.0).or_else(|| {
                                k.wants.push(Want::Avatar(u.clone()));
                                None
                            })
                        })
                    });
                    paint_avatar(ui.painter(), pill_avatar(a), tex, &p.id, &p.name);
                    (a.top() == b.top()).then(|| {
                        egui::Shape::rect_filled(
                            Rect::from_min_max(
                                pos2(a.left() - PILL_LEAD, a.top()),
                                b.right_bottom() - Vec2::new(SPACE_0_5X, 0.0),
                            )
                            .shrink2(Vec2::new(0.0, 1.0)),
                            10.0,
                            c(BORDER),
                        )
                    })
                })
                .collect();
            ui.painter().set(pill_bg, egui::Shape::Vec(shapes));
        }
        let link = resp
            .hover_pos()
            .filter(|_| !self.links.is_empty())
            .and_then(|pos| {
                let ch = galley.cursor_from_pos(pos - origin).index;
                let byte = galley
                    .text()
                    .char_indices()
                    .nth(ch.into())
                    .map_or(galley.text().len(), |(b, _)| b);
                self.links.iter().find(|(r, _)| r.contains(&byte)).cloned()
            });
        if let Some((range, url)) = link {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
            // Right-clicked: the message's menu (opened where the pointer is) offers to copy it.
            if !url.starts_with("maser:")
                && ui.input(|i| i.pointer.secondary_clicked())
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::unique("menu link"), (url.clone(), pos)));
            }
            // Underlined while pointed at (a pill has its background instead), just under the
            // baseline: a format's own underline sits at the bottom of the line's height.
            if !self.pills.iter().any(|(r, _)| *r == range) {
                let chars = |byte: usize| galley.text()[..byte].chars().count();
                let (from, to, mut n) = (chars(range.start), chars(range.end), 0);
                let colour = c(if url.starts_with("maser:") {
                    TEXT_SECONDARY
                } else {
                    LINK
                });
                for row in &galley.rows {
                    let mut span: Option<(f32, f32, f32)> = None;
                    for g in &row.glyphs {
                        if (from..to).contains(&n) {
                            span = Some((span.map_or(g.pos.x, |s| s.0), g.max_x(), g.pos.y));
                        }
                        n += 1;
                    }
                    if row.ends_with_newline {
                        n += 1;
                    }
                    if let Some((a, b, y)) = span {
                        let at = origin + row.pos.to_vec2();
                        ui.painter().hline(
                            (at.x + a)..=(at.x + b),
                            at.y + y + SPACE_0_5X,
                            Stroke::new(1.0, colour),
                        );
                    }
                }
            }
            // Where it goes, when the text does not say (a pill, a named link).
            if !url.starts_with("maser:") && !galley.text().contains(&url) {
                resp = resp.on_hover_text_at_pointer(&url);
            }
            // (A translation's mark: what it was translated from.)
            if let Some((_, lang)) = url.split_once("#from=") {
                resp = resp.on_hover_text_at_pointer(tf!("Translated from {lang}", lang));
            }
            if resp.clicked() {
                // Ours and Matrix permalinks go to `Maser::follow` (next frame); the rest to the
                // browser.
                if is_internal_link(&url) {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(egui::Id::unique("follow"), url));
                } else {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                return (resp, true);
            }
        }
        (resp, false)
    }
}

/// `size` scaled to sit whole in the middle of `rect`.
pub(crate) fn fit(rect: Rect, size: Vec2) -> Rect {
    Rect::from_center_size(
        rect.center(),
        size * (rect.width() / size.x).min(rect.height() / size.y),
    )
}

/// A link by its colour; `Text::block` underlines it while it is pointed at.
pub(crate) fn link_format(f: &TextFormat) -> TextFormat {
    TextFormat {
        color: c(LINK),
        ..f.clone()
    }
}

/// Two versions of a message as one text: words only in the old one struck through in red,
/// words only in the new one in green.
pub(crate) fn diff_job(old: &str, new: &str, size: f32) -> LayoutJob {
    let base = TextFormat {
        font_id: FontId::proportional(size),
        color: c(TEXT_PRIMARY),
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    for (op, word) in diff_words(old, new) {
        let f = match op {
            0 => base.clone(),
            1 => TextFormat {
                color: c(cpd::TEXT_SUCCESS_PRIMARY),
                background: c(cpd::BG_SUCCESS_SUBTLE),
                ..base.clone()
            },
            _ => TextFormat {
                color: c(CRITICAL),
                strikethrough: Stroke::new(1.0, c(CRITICAL)),
                ..base.clone()
            },
        };
        append(&mut job, word, &f);
        if word != "\n" {
            append(&mut job, " ", &base);
        }
    }
    job
}

/// Longest common subsequence over whitespace-separated words, a line's end being a word too
/// (so the lines stay lines): (0 kept, 1 added, -1 removed).
fn diff_words<'a>(old: &'a str, new: &'a str) -> Vec<(i8, &'a str)> {
    let words = |s: &'a str| -> Vec<&'a str> {
        s.split_inclusive('\n')
            .flat_map(|l| {
                let end = l.ends_with('\n').then(|| &l[l.len() - 1..]);
                l.split_whitespace().chain(end)
            })
            .collect()
    };
    let (x, y) = (words(old), words(new));
    // ponytail: an O(n*m) table, fine for chat messages; past 4M cells show a plain replacement
    // (Myers' diff if anyone edits novels).
    if x.len() * y.len() > 4_000_000 {
        return x
            .iter()
            .map(|w| (-1, *w))
            .chain(y.iter().map(|w| (1, *w)))
            .collect();
    }
    let mut l = vec![vec![0u32; y.len() + 1]; x.len() + 1];
    for i in (0..x.len()).rev() {
        for j in (0..y.len()).rev() {
            l[i][j] = if x[i] == y[j] {
                l[i + 1][j + 1] + 1
            } else {
                l[i + 1][j].max(l[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < x.len() && j < y.len() {
        if x[i] == y[j] {
            out.push((0, x[i]));
            i += 1;
            j += 1;
        } else if l[i + 1][j] >= l[i][j + 1] {
            out.push((-1, x[i]));
            i += 1;
        } else {
            out.push((1, y[j]));
            j += 1;
        }
    }
    out.extend(x[i..].iter().map(|w| (-1, *w)));
    out.extend(y[j..].iter().map(|w| (1, *w)));
    out
}

#[test]
fn diff_words_marks_changes() {
    assert_eq!(
        diff_words("a b c", "a x c"),
        [(0, "a"), (-1, "b"), (1, "x"), (0, "c")]
    );
    assert_eq!(diff_words("", "new words"), [(1, "new"), (1, "words")]);
    assert_eq!(
        diff_words("same text", "same text"),
        [(0, "same"), (0, "text")]
    );
    assert_eq!(
        diff_words("drop the end", "drop"),
        [(0, "drop"), (-1, "the"), (-1, "end")]
    );
    assert_eq!(
        diff_words("a\nb", "a\nc"),
        [(0, "a"), (0, "\n"), (-1, "b"), (1, "c")]
    );
}

/// Only emoji (and whitespace): shown at double size.
/// ponytail: code-point blocks, not the Unicode emoji table, so keycaps (1️⃣) miss and a few
/// text dingbats (✓) hit; switch to the `emojis` crate (already in the lock file) if it matters.
pub(crate) fn emoji_only(s: &str) -> bool {
    let mut any = false;
    s.chars().filter(|c| !c.is_whitespace()).all(|c| {
        let e = matches!(
            c as u32,
            0x1F000..=0x1FAFF
                | 0x2600..=0x27BF
                | 0x231A..=0x231B
                | 0x23E9..=0x23FA
                | 0x2B05..=0x2B55
                | 0xE0020..=0xE007F
        );
        any |= e;
        e || matches!(c, '\u{200D}' | '\u{FE0F}')
    }) && any
}

#[test]
fn emoji_only_lines() {
    for s in ["👍", "🎉 🎉", "❤️", "👨‍👩‍👧", "🇬🇧", "👋🏽"] {
        assert!(emoji_only(s), "{s}");
    }
    for s in ["", " ", "ok 👍", "123", "\u{FE0F}"] {
        assert!(!emoji_only(s), "{s}");
    }
}

pub(crate) fn emoji_family() -> egui::FontFamily {
    egui::FontFamily::Name("emoji".into())
}

/// `job.append`, but emoji sequences (`X\u{FE0F}`, and those joined by ZWJ like 🤸‍♂️) go whole to
/// the "emoji" family: the colour font then wins over Inter's text glyph for ❤️ ☺️ ✈️, and a joined
/// sequence stays in one section, which is as far as shaping (its single glyph) reaches. egui
/// picks the first font with a glyph and ignores the variation selector; the emoji font can't
/// simply go first because Apple Color Emoji also claims space, digits, # and *.
pub(crate) fn append(job: &mut LayoutJob, text: &str, f: &TextFormat) {
    const ZWJ: char = '\u{200D}';
    const VS16: char = '\u{FE0F}';
    const KEYCAP: char = '\u{20E3}';
    // A char that belongs with the one before it: a joiner, the selector, a skin tone, the keycap
    // around a digit (9️⃣).
    let trails =
        |c: char| c == ZWJ || c == VS16 || c == KEYCAP || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c);
    let emoji = TextFormat {
        font_id: FontId::new(f.font_id.size, emoji_family()),
        ..f.clone()
    };
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let (mut plain_from, mut n) = (0, 0);
    while n < chars.len() {
        // The cluster starting here: this char, what trails it, and whatever a ZWJ joins on.
        let mut m = n + 1;
        while m < chars.len() && (trails(chars[m].1) || chars[m - 1].1 == ZWJ) {
            m += 1;
        }
        if chars[n..m]
            .iter()
            .any(|(_, c)| *c == ZWJ || *c == VS16 || *c == KEYCAP)
            && !trails(chars[n].1)
        {
            let (a, b) = (chars[n].0, chars.get(m).map_or(text.len(), |c| c.0));
            if a > plain_from {
                job.append(&text[plain_from..a], 0.0, f.clone());
            }
            job.append(&text[a..b], 0.0, emoji.clone());
            plain_from = b;
        }
        n = m;
    }
    if plain_from < text.len() {
        job.append(&text[plain_from..], 0.0, f.clone());
    }
}

#[test]
fn append_keeps_joined_emoji_whole() {
    let f = TextFormat::default();
    let mut job = LayoutJob::default();
    append(&mut job, "a 🤸\u{200D}♂\u{FE0F} b ❤\u{FE0F}", &f);
    assert_eq!(job.sections.len(), 4);
    assert_eq!(job.text, "a 🤸\u{200D}♂\u{FE0F} b ❤\u{FE0F}");
    assert!(
        job.sections[1].format.font_id.family == emoji_family()
            && job.sections[3].format.font_id.family == emoji_family()
    );
    assert!(job.sections[0].format.font_id.family != emoji_family());
}

/// A Matrix HTML body as one egui text layout: ruma-html parses and sanitises it (spec
/// allowlist, reply fallback stripped); inline tags map to text formats, block tags to
/// line breaks. ponytail: no clickable links or images; egui's fonts have no bold face,
/// so <b> is rendered brighter. `lead` is plain text put before it on the first line (an
/// emote's "* sender ").
/// A message's HTML as blocks of text: paragraphs apart, quotes indented behind a bar (in
/// the secondary colour), list items behind their bullet or number, code as it was typed.
pub(crate) fn rich(html: &str, lead: &str, size: f32, colour: Color32) -> Text {
    use matrix_sdk::ruma::html::{Html, NodeData, NodeRef};
    #[derive(Default)]
    struct W {
        done: Vec<Text>,
        cur: Text,
        /// Space owed above the next block (margins collapse: the largest wins).
        gap: f32,
        indent: f32,
        bars: Vec<(f32, u32)>,
        quotes: u32,
        markers: Vec<(String, TextFormat, f32)>,
        /// The lists we are in: the next number of an ordered one.
        lists: Vec<Option<u64>>,
        pre: bool,
    }
    impl W {
        /// End the block being written (if anything is in it).
        fn flush(&mut self) {
            let mut b = std::mem::take(&mut self.cur);
            if b.job.text.trim().is_empty() {
                return;
            }
            b.pre = self.pre;
            // (A code block's background is the block's, right across: not its text's too.)
            if b.pre {
                for s in &mut b.job.sections {
                    s.format.background = Color32::TRANSPARENT;
                }
            }
            (b.gap, b.indent, b.bars, b.markers) = (
                std::mem::take(&mut self.gap),
                self.indent,
                self.bars.clone(),
                std::mem::take(&mut self.markers),
            );
            self.done.push(b);
        }
        fn text(&mut self, t: &str, f: &TextFormat) {
            if self.pre {
                return append(&mut self.cur.job, t, f);
            }
            // HTML whitespace: runs collapse to a space, and none starts a block (or a line,
            // after a `<br>`).
            let t = t.replace(['\n', '\t'], " ");
            let t = if self.cur.job.text.is_empty() || self.cur.job.text.ends_with('\n') {
                t.trim_start()
            } else {
                &t
            };
            if !t.is_empty() {
                self.cur.append(t, f);
            }
        }
    }
    fn walk(w: &mut W, n: NodeRef, f: &TextFormat, size: f32) {
        match n.data() {
            NodeData::Text(t) => w.text(&t.borrow(), f),
            NodeData::Element(el) => {
                let attr = |k: &str| {
                    el.attrs
                        .borrow()
                        .iter()
                        .find(|a| &*a.name.local == k)
                        .map(|a| a.value.to_string())
                };
                // A mention or other Matrix link: a pill, named by the link's text until we know
                // better.
                if &*el.name.local == "a"
                    && let Some(href) = attr("href")
                        .filter(|h| h.starts_with("matrix:") || h.starts_with("https://matrix.to/"))
                {
                    fn inner(n: NodeRef, out: &mut String) {
                        if let NodeData::Text(t) = n.data() {
                            out.push_str(&t.borrow());
                        }
                        for ch in n.children() {
                            inner(ch, out);
                        }
                    }
                    let mut text = String::new();
                    inner(n, &mut text);
                    w.cur.link(&text, &href, f);
                    return;
                }
                let mut f = f.clone();
                let tag = el.name.local.to_string();
                // Blocks, and the space they keep from their neighbours.
                let margin = match tag.as_str() {
                    "p" | "blockquote" | "ul" | "ol" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5"
                    | "h6" | "table" | "hr" => Some(size * 0.6),
                    "li" => Some(size * 0.25),
                    "div" | "tr" => Some(0.0),
                    _ => None,
                };
                match tag.as_str() {
                    "b" | "strong" => f.font_id.family = bold_family(),
                    "i" | "em" => f.italics = true,
                    "u" => f.underline = Stroke::new(1.0, f.color),
                    "s" | "del" => f.strikethrough = Stroke::new(1.0, f.color),
                    "code" | "pre" => {
                        f.font_id = FontId::monospace(size);
                        f.background = c(BG_SUBTLE);
                    }
                    "a" => f = link_format(&f),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        f.font_id = FontId::new(size * 1.3, bold_family());
                        f.line_height = None;
                    }
                    "blockquote" => f.color = c(TEXT_SECONDARY),
                    "br" => return append(&mut w.cur.job, "\n", &f),
                    // An image in the line is a custom emoji (MSC2545; the sanitiser drops the
                    // attribute that says so), at the text's size. ponytail: so
                    // is any other inline image; give those their own size if anyone sends them.
                    "img" => {
                        return match attr("src").filter(|s| s.starts_with("mxc://")) {
                            Some(src) => w.cur.image(
                                &src,
                                &attr("title").or_else(|| attr("alt")).unwrap_or_default(),
                                &f,
                            ),
                            None => w.text(
                                &format!(
                                    "[{}]",
                                    attr("alt")
                                        .or_else(|| attr("title"))
                                        .unwrap_or_else(|| "image".into())
                                ),
                                &f,
                            ),
                        };
                    }
                    _ => {}
                }
                if let Some(col) = attr("data-mx-color")
                    .and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok())
                {
                    f.color = rgb(col);
                }
                let (indent, bars, pre) = (w.indent, w.bars.len(), w.pre);
                if let Some(m) = margin {
                    w.flush();
                    w.gap = w.gap.max(m);
                }
                match tag.as_str() {
                    "blockquote" => {
                        w.quotes += 1;
                        w.bars.push((w.indent, w.quotes));
                        w.indent += 12.0;
                    }
                    "ul" => {
                        w.lists.push(None);
                        w.indent += 24.0;
                    }
                    "ol" => {
                        w.lists.push(Some(
                            attr("start").and_then(|s| s.parse().ok()).unwrap_or(1),
                        ));
                        w.indent += 24.0;
                    }
                    "li" => {
                        // (With those of the items around it that it begins: not one left by
                        // an item before it that had nothing in it.)
                        let at = w.indent;
                        w.markers.retain(|m| m.2 < at);
                        w.markers.push((
                            match w.lists.last_mut() {
                                Some(Some(n)) => {
                                    *n += 1;
                                    format!("{}.", *n - 1)
                                }
                                _ => "•".to_owned(),
                            },
                            f.clone(),
                            at,
                        ))
                    }
                    "pre" => w.pre = true,
                    _ => {}
                }
                let start = w.cur.job.text.len();
                for ch in n.children() {
                    walk(w, ch, &f, size);
                }
                // (A link around blocks only covers its last one's text: links are inline in
                // practice.)
                if tag == "a"
                    && let Some(href) = attr("href")
                {
                    w.cur
                        .links
                        .push((start.min(w.cur.job.text.len())..w.cur.job.text.len(), href));
                }
                if let Some(m) = margin {
                    w.flush();
                    w.gap = w.gap.max(m);
                }
                if tag == "ul" || tag == "ol" {
                    w.lists.pop();
                }
                w.bars.truncate(bars);
                (w.indent, w.pre) = (indent, pre);
            }
            _ => {}
        }
    }
    let doc = Html::parse(html);
    doc.sanitize();
    let base = TextFormat {
        font_id: FontId::proportional(size),
        color: colour,
        ..Default::default()
    };
    let mut w = W::default();
    w.cur.append(lead, &base);
    for ch in doc.children() {
        walk(&mut w, ch, &base, size);
    }
    w.flush();
    let mut blocks = w.done.into_iter();
    let Some(mut first) = blocks.next() else {
        return Text::default();
    };
    first.gap = 0.0;
    first.then = blocks.collect();
    first
}

#[test]
fn inline_runs_blocks_together() {
    // Links keep their place through the squeeze, in a later block too.
    let l = rich(
        "<p>a  b</p><p>see <a href=\"https://example.org/\">this</a></p>",
        "",
        12.0,
        Color32::WHITE,
    )
    .inline(12.0);
    assert_eq!(
        l.links
            .iter()
            .map(|(r, u)| (&l.job.text[r.clone()], u.as_str()))
            .collect::<Vec<_>>(),
        [("this", "https://example.org/")]
    );
    let t = rich(
        "<h1>Big <b>title</b></h1><p>then<br>more</p><pre><code>a  b\n   c\n</code></pre>",
        "You: ",
        12.0,
        Color32::WHITE,
    )
    .inline(12.0);
    assert_eq!(t.job.text, "You: Big title then more a b c ");
    assert!(t.then.is_empty() && t.job.sections.iter().all(|s| s.format.font_id.size == 12.0));
    assert_eq!(
        t.job.sections.last().unwrap().byte_range.end.0,
        t.job.text.len()
    );
}

#[test]
fn rich_blocks() {
    let t = rich(
        "<p>Hello,</p>\n<blockquote>\n<p>quoted</p>\n<ol>\n<li>one</li>\n<li>two</li>\n</ol>\n</bl\
            ockquote>\n<p>bye</p>",
        "",
        14.0,
        Color32::WHITE,
    );
    let all: Vec<&Text> = std::iter::once(&t).chain(&t.then).collect();
    assert_eq!(
        all.iter().map(|b| b.job.text.as_str()).collect::<Vec<_>>(),
        ["Hello,", "quoted", "one", "two", "bye"]
    );
    assert_eq!(
        all.iter().map(|b| b.bars.len()).collect::<Vec<_>>(),
        [0, 1, 1, 1, 0]
    );
    assert_eq!(
        all.iter()
            .map(|b| b.markers.last().map(|m| m.0.as_str()))
            .collect::<Vec<_>>(),
        [None, None, Some("1."), Some("2."), None]
    );
    assert!(all[2].indent > all[1].indent && all[1].indent > all[0].indent);
    // An item that begins with a list has its mark as well as that list's.
    let t = rich(
        "<ul><li><ul><li>foo</li><li>bar</li></ul></li></ul>",
        "",
        14.0,
        Color32::WHITE,
    );
    assert_eq!((t.markers.len(), t.then[0].markers.len()), (2, 1));
    assert!(t.markers[0].2 < t.markers[1].2);
    // No space starts the line after a break.
    let t = rich(
        "<p><code>a</code><br />\n<code>b</code></p>",
        "",
        14.0,
        Color32::WHITE,
    );
    assert_eq!(t.job.text, "a\nb");
    // Code keeps its line breaks.
    assert_eq!(
        rich("<pre><code>a\n  b</code></pre>", "", 14.0, Color32::WHITE)
            .job
            .text,
        "a\n  b"
    );
}

pub(crate) fn bold_family() -> egui::FontFamily {
    egui::FontFamily::Name("bold".into())
}
pub(crate) fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold_family())
}

/// Inter, bundled (Regular as the proportional family, SemiBold (the weight Compound sets titles
/// and buttons in) as "bold"; ~690 KB of binary), and Hack (Regular, ~310 KB) as the monospace one,
/// in place of egui's own fonts: the `default_fonts` feature is off, and other scripts and emoji
/// come from the system font provider.
pub(crate) fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily};
    let mut defs = egui::FontDefinitions::empty();
    defs.font_data.insert(
        "Inter".into(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    defs.font_data.insert(
        "Inter-SemiBold".into(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-SemiBold.ttf"
        ))),
    );
    defs.families
        .insert(FontFamily::Proportional, vec!["Inter".into()]);
    defs.families
        .insert(bold_family(), vec!["Inter-SemiBold".into(), "Inter".into()]);
    defs.font_data.insert(
        "Hack".into(),
        std::sync::Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Hack-Regular.ttf"
        ))),
    );
    defs.families
        .insert(FontFamily::Monospace, vec!["Hack".into()]);
    // No configured fonts: eframe's system font provider then discovers the platform's
    // colour emoji font (memory-mapped) for every cluster routed there.
    defs.families.insert(emoji_family(), Vec::new());
    ctx.set_fonts(defs);
}

#[test]
fn keycap_is_one_emoji() {
    let mut job = LayoutJob::default();
    append(
        &mut job,
        "a9\u{FE0F}\u{20E3}b#\u{20E3}",
        &TextFormat::default(),
    );
    let emoji: Vec<&str> = job
        .sections
        .iter()
        .filter(|s| s.format.font_id.family == emoji_family())
        .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
        .collect();
    assert_eq!(emoji, ["9\u{FE0F}\u{20E3}", "#\u{20E3}"]);
}
