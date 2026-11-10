//! Rich text for egui: layout jobs with links, HTML rendering, emoji and fonts.

use super::*;

/// Laid-out text plus the byte ranges of its links.
#[derive(Default)]
pub(crate) struct Text {
    pub(crate) job: LayoutJob,
    pub(crate) links: Vec<(std::ops::Range<usize>, String)>,
    /// Byte ranges drawn as pills (Matrix links to rooms, users and messages).
    pills: Vec<(std::ops::Range<usize>, Pill)>,
}

/// A pill: its text, and whose avatar sits at its left (`id` and `name` pick the fallback
/// colour and initial).
struct Pill { label: String, id: String, name: String, avatar: Option<String> }

/// Something a pill was drawn without; `Maser::ui` fetches it.
pub(crate) enum Want {
    /// An avatar (mxc URI) not yet a texture.
    Avatar(String),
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
    tex: HashMap<String, egui::TextureId>,
    asked: std::collections::HashSet<String>,
    wants: Vec<Want>,
}

thread_local! { static KNOWN: std::cell::RefCell<Known> = Default::default(); }

/// Remember what these ids are called and look like: (id, name, avatar).
pub(crate) fn name_ids(names: impl IntoIterator<Item = (String, String, Option<String>)>) {
    KNOWN.with_borrow_mut(|k| k.names.extend(names.into_iter().map(|(id, name, avatar)| (id, (name, avatar)))));
}

/// Remember who sent these events: (event, sender).
pub(crate) fn event_senders(senders: impl IntoIterator<Item = (String, String)>) {
    KNOWN.with_borrow_mut(|k| k.senders.extend(senders));
}

pub(crate) fn pill_tex(uri: String, tex: egui::TextureId) { KNOWN.with_borrow_mut(|k| { k.tex.insert(uri, tex); }); }

pub(crate) fn pill_wants() -> Vec<Want> { KNOWN.with_borrow_mut(|k| std::mem::take(&mut k.wants)) }

/// The pill for a link to a Matrix room, user or message; None for any other URL.
/// `text` is the link's own text (an HTML mention carries the display name there).
fn pill(text: &str, url: &str) -> Option<Pill> {
    use matrix_sdk::ruma::{MatrixToUri, MatrixUri, matrix_uri::MatrixId};
    if !url.starts_with("matrix:") && !url.starts_with("https://matrix.to/") { return None; }
    let id = MatrixUri::parse(url).map(|u| u.id().clone()).or_else(|_| MatrixToUri::parse(url).map(|u| u.id().clone())).ok()?;
    let own = Some(text).filter(|t| *t != url && !t.trim().is_empty());
    KNOWN.with_borrow_mut(|k| {
        // A room, user or alias under its known name, else the link's text, else the id.
        let named = |k: &Known, id: &str, own: Option<&str>| {
            let known = k.names.get(id).cloned();
            let avatar = known.as_ref().and_then(|n| n.1.clone());
            let name = known.map(|n| n.0).or(own.map(str::to_owned)).unwrap_or_else(|| id.to_owned());
            Pill { label: name.clone(), id: id.to_owned(), name, avatar }
        };
        Some(match &id {
            MatrixId::User(u) => {
                if !k.names.contains_key(u.as_str()) && k.asked.insert(u.to_string()) { k.wants.push(Want::User(u.to_string())); }
                named(k, u.as_str(), own)
            }
            MatrixId::Room(r) => named(k, r.as_str(), own),
            MatrixId::RoomAlias(a) => named(k, a.as_str(), None),
            // A message: "Message from" its sender, once we know who that is; its room until then.
            MatrixId::Event(r, e) => match k.senders.get(e.as_str()).cloned() {
                Some(s) => { let p = named(k, &s, None); Pill { label: format!("Message from {}", p.name), ..p } }
                None => {
                    if k.asked.insert(e.to_string()) { k.wants.push(Want::Sender(r.to_string(), e.to_string())); }
                    let p = named(k, r.as_str(), None);
                    Pill { label: if k.names.contains_key(r.as_str()) { format!("Message in {}", p.name) } else { "Message".to_owned() }, ..p }
                }
            },
            _ => return None,
        })
    })
}

#[test]
fn pill_labels() {
    name_ids([("!r:hs".to_owned(), "Lounge".to_owned(), None), ("@a:hs".to_owned(), "Alice".to_owned(), None)]);
    let label = |text, url| pill(text, url).map(|p| p.label);
    assert_eq!(label("x", "https://matrix.to/#/@a:hs").as_deref(), Some("Alice"));
    assert_eq!(label("Bob", "https://matrix.to/#/@b:hs").as_deref(), Some("Bob"));
    assert_eq!(label("matrix:u/b:hs", "matrix:u/b:hs").as_deref(), Some("@b:hs"));
    assert_eq!(label("x", "matrix:roomid/r:hs").as_deref(), Some("Lounge"));
    assert_eq!(label("x", "matrix:roomid/r:hs/e/ev").as_deref(), Some("Message in Lounge"));
    event_senders([("$ev".to_owned(), "@a:hs".to_owned())]);
    assert_eq!(label("x", "matrix:roomid/r:hs/e/ev").as_deref(), Some("Message from Alice"));
    assert_eq!(label("x", "https://matrix.to/#/%23room:hs").as_deref(), Some("#room:hs"));
    assert_eq!(label("x", "https://example.org/"), None);
    // An HTML mention is a pill too, under the link's text.
    let t = rich("hi <a href=\"https://matrix.to/#/@c:hs\">Carol</a>!", "", 14.0, Color32::WHITE);
    assert_eq!(t.pills.iter().map(|p| p.1.label.as_str()).collect::<Vec<_>>(), ["Carol"]);
}

/// Text with no links or pills, for previews and quotes.
pub(crate) fn plain_job(text: &str, size: f32, colour: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    append(&mut job, text, &TextFormat { font_id: FontId::proportional(size), color: colour, ..Default::default() });
    job
}

/// Room ahead of a pill's label: 2 px, the 16 px avatar, 4 px.
const PILL_LEAD: f32 = 22.0;

impl Text {
    pub(crate) fn plain(text: &str, size: f32, colour: Color32) -> Text {
        let mut t = Text::default();
        t.append(text, &TextFormat { font_id: FontId::proportional(size), color: colour, ..Default::default() });
        t
    }

    /// Fixed line height (CSS `line-height`), so rows keep their pitch whatever font a glyph falls back to.
    pub(crate) fn leading(mut self, h: f32) -> Text {
        for s in &mut self.job.sections { s.format.line_height = Some(h); }
        self
    }

    /// Append, linkifying bare http(s) URLs.
    pub(crate) fn append(&mut self, text: &str, f: &TextFormat) {
        let mut rest = text;
        while let Some(i) = ["http://", "https://", "matrix:r/", "matrix:roomid/", "matrix:u/"].iter().filter_map(|s| rest.find(s)).min() {
            let end = i + rest[i..].find(char::is_whitespace).unwrap_or(rest.len() - i);
            let end = i + rest[i..end].trim_end_matches(['.', ',', ';', ':', ')', '!', '?', '>', '"', '\'']).len();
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
            // `show`): room for the avatar ahead of the label, a no-break space after it.
            Some(p) => {
                let f = TextFormat { color: c(TEXT_PRIMARY), ..f.clone() };
                self.job.append("", PILL_LEAD, f.clone()); // its own section: a plain append may merge into the last
                append(&mut self.job, &format!("{}\u{a0}", p.label), &f);
                self.pills.push((start..self.job.text.len(), p));
            }
            None => append(&mut self.job, text, &link_format(f)),
        }
        self.links.push((start..self.job.text.len(), url.to_owned()));
    }

    /// A quiet trailing marker that is a link, such as " (edited)" to the edit history.
    pub(crate) fn note(mut self, text: &str, url: &str) -> Text {
        let f = TextFormat { font_id: FontId::proportional(12.0), color: c(TEXT_SECONDARY), line_height: self.job.sections.last().and_then(|s| s.format.line_height), ..Default::default() };
        append(&mut self.job, " ", &f);
        let start = self.job.text.len();
        append(&mut self.job, text, &f);
        self.links.push((start..self.job.text.len(), url.to_owned()));
        self
    }

    /// Show as a label; clicks on a link open it (returns true), hovering shows a hand.
    pub(crate) fn show(mut self, ui: &mut egui::Ui, truncate: bool, sense: Sense) -> (egui::Response, bool) {
        self.job.wrap.max_width = ui.available_width();
        if truncate { self.job.wrap.max_rows = 1; self.job.wrap.break_anywhere = true; }
        let galley = ui.fonts_mut(|f| f.layout_job(self.job));
        let pill_bg = ui.painter().add(egui::Shape::Noop);
        let resp = ui.add(Label::new(galley.clone()).sense(sense | Sense::click()));
        if !self.pills.is_empty() {
            // ponytail: a pill that wraps across rows gets no background (its text still links).
            let at = |byte: usize| galley.pos_from_cursor(egui::text::CCursor::new(galley.text()[..byte].chars().count()));
            let shapes = self.pills.iter().filter_map(|(r, p)| {
                let off = resp.rect.min.to_vec2();
                let (a, b) = (at(r.start).translate(off), at(r.end).translate(off));
                let tex = KNOWN.with_borrow_mut(|k| p.avatar.as_ref().and_then(|u| k.tex.get(u).copied().or_else(|| { k.wants.push(Want::Avatar(u.clone())); None })));
                paint_avatar(ui.painter(), Rect::from_center_size(pos2(a.left() - PILL_LEAD + 10.0, a.center().y), Vec2::splat(16.0)), tex, &p.id, &p.name);
                (a.top() == b.top()).then(|| egui::Shape::rect_filled(Rect::from_min_max(pos2(a.left() - PILL_LEAD, a.top()), b.right_bottom()).shrink2(Vec2::new(0.0, 1.0)), 10.0, c(BORDER)))
            }).collect();
            ui.painter().set(pill_bg, egui::Shape::Vec(shapes));
        }
        let link = resp.hover_pos().filter(|_| !self.links.is_empty()).and_then(|pos| {
            let ch = galley.cursor_from_pos(pos - resp.rect.min).index;
            let byte = galley.text().char_indices().nth(ch.into()).map_or(galley.text().len(), |(b, _)| b);
            self.links.iter().find(|(r, _)| r.contains(&byte)).map(|(_, u)| u.clone())
        });
        if let Some(url) = link {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
            if resp.clicked() {
                // Ours and Matrix permalinks go to `Maser::follow` (next frame); the rest to the browser.
                if is_internal_link(&url) { ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("follow"), url)); } else { ui.ctx().open_url(egui::OpenUrl::new_tab(url)); }
                return (resp, true);
            }
        }
        (resp, false)
    }
}

pub(crate) fn link_format(f: &TextFormat) -> TextFormat {
    TextFormat { color: c(0x60a5fa), underline: Stroke::new(1.0, c(0x60a5fa)), ..f.clone() }
}

/// Two versions of a message as one text: words only in the old one struck through in red,
/// words only in the new one in green.
pub(crate) fn diff_job(old: &str, new: &str, size: f32) -> LayoutJob {
    let base = TextFormat { font_id: FontId::proportional(size), color: c(TEXT_PRIMARY), ..Default::default() };
    let mut job = LayoutJob::default();
    for (op, word) in diff_words(old, new) {
        let f = match op {
            0 => base.clone(),
            1 => TextFormat { color: c(0x4bd8a6), background: c(0x0c3b2d), ..base.clone() },
            _ => TextFormat { color: c(0xfd7b78), strikethrough: Stroke::new(1.0, c(0xfd7b78)), ..base.clone() },
        };
        append(&mut job, word, &f);
        append(&mut job, " ", &base);
    }
    job
}

/// Longest common subsequence over whitespace-separated words: (0 kept, 1 added, -1 removed).
fn diff_words<'a>(old: &'a str, new: &'a str) -> Vec<(i8, &'a str)> {
    let (x, y): (Vec<&str>, Vec<&str>) = (old.split_whitespace().collect(), new.split_whitespace().collect());
    // ponytail: an O(n*m) table, fine for chat messages; past 4M cells show a plain replacement
    // (Myers' diff if anyone edits novels).
    if x.len() * y.len() > 4_000_000 { return x.iter().map(|w| (-1, *w)).chain(y.iter().map(|w| (1, *w))).collect(); }
    let mut l = vec![vec![0u32; y.len() + 1]; x.len() + 1];
    for i in (0..x.len()).rev() { for j in (0..y.len()).rev() {
        l[i][j] = if x[i] == y[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) };
    } }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < x.len() && j < y.len() {
        if x[i] == y[j] { out.push((0, x[i])); i += 1; j += 1; }
        else if l[i + 1][j] >= l[i][j + 1] { out.push((-1, x[i])); i += 1; }
        else { out.push((1, y[j])); j += 1; }
    }
    out.extend(x[i..].iter().map(|w| (-1, *w)));
    out.extend(y[j..].iter().map(|w| (1, *w)));
    out
}

#[test]
fn diff_words_marks_changes() {
    assert_eq!(diff_words("a b c", "a x c"), [(0, "a"), (-1, "b"), (1, "x"), (0, "c")]);
    assert_eq!(diff_words("", "new words"), [(1, "new"), (1, "words")]);
    assert_eq!(diff_words("same text", "same text"), [(0, "same"), (0, "text")]);
    assert_eq!(diff_words("drop the end", "drop"), [(0, "drop"), (-1, "the"), (-1, "end")]);
}

/// Only emoji (and whitespace): shown at double size.
/// ponytail: code-point blocks, not the Unicode emoji table, so keycaps (1️⃣) miss and a few
/// text dingbats (✓) hit; switch to the `emojis` crate (already in the lock file) if it matters.
pub(crate) fn emoji_only(s: &str) -> bool {
    let mut any = false;
    s.chars().filter(|c| !c.is_whitespace()).all(|c| {
        let e = matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x231A..=0x231B | 0x23E9..=0x23FA | 0x2B05..=0x2B55 | 0xE0020..=0xE007F);
        any |= e;
        e || matches!(c, '\u{200D}' | '\u{FE0F}')
    }) && any
}

#[test]
fn emoji_only_lines() {
    for s in ["👍", "🎉 🎉", "❤️", "👨‍👩‍👧", "🇬🇧", "👋🏽"] { assert!(emoji_only(s), "{s}"); }
    for s in ["", " ", "ok 👍", "123", "\u{FE0F}"] { assert!(!emoji_only(s), "{s}"); }
}

pub(crate) fn emoji_family() -> egui::FontFamily { egui::FontFamily::Name("emoji".into()) }

/// `job.append`, but emoji-presentation sequences (`X\u{FE0F}`) go to the "emoji" family so the
/// colour font wins over Inter's text glyph for ❤️ ☺️ ✈️. egui picks the first font with a glyph
/// and ignores the variation selector; the emoji font can't simply go first because Apple Color
/// Emoji also claims space, digits, # and *.
pub(crate) fn append(job: &mut LayoutJob, text: &str, f: &TextFormat) {
    let mut rest = text;
    while let Some(i) = rest.find('\u{FE0F}') {
        let start = rest[..i].char_indices().next_back().map_or(i, |(j, _)| j);
        let end = i + '\u{FE0F}'.len_utf8();
        if start > 0 { job.append(&rest[..start], 0.0, f.clone()); }
        job.append(&rest[start..end], 0.0, TextFormat { font_id: FontId::new(f.font_id.size, emoji_family()), ..f.clone() });
        rest = &rest[end..];
    }
    if !rest.is_empty() { job.append(rest, 0.0, f.clone()); }
}

/// A Matrix HTML body as one egui text layout: ruma-html parses and sanitises it (spec
/// allowlist, reply fallback stripped); inline tags map to text formats, block tags to
/// line breaks. ponytail: no clickable links or images; egui's fonts have no bold face,
/// so <b> is rendered brighter. `lead` is plain text put before it on the first line (an
/// emote's "* sender ").
pub(crate) fn rich(html: &str, lead: &str, size: f32, colour: Color32) -> Text {
    use matrix_sdk::ruma::html::{Html, NodeData, NodeRef};
    struct W { t: Text, at_line_start: bool, prefix: String }
    impl W {
        fn text(&mut self, t: &str, f: &TextFormat) {
            for (n, line) in t.split('\n').enumerate() {
                if n > 0 { self.newline(); }
                if line.is_empty() { continue; }
                if self.at_line_start && !self.prefix.is_empty() { self.t.job.append(&self.prefix, 0.0, f.clone()); }
                self.at_line_start = false;
                self.t.append(line, f);
            }
        }
        fn newline(&mut self) {
            if !self.at_line_start { self.t.job.append("\n", 0.0, TextFormat::default()); self.at_line_start = true; }
        }
    }
    fn walk(w: &mut W, n: NodeRef, f: &TextFormat, size: f32) {
        match n.data() {
            NodeData::Text(t) => { let t = t.borrow(); w.text(&t.replace('\n', " "), f) }
            NodeData::Element(el) => {
                let attr = |k: &str| el.attrs.borrow().iter().find(|a| &*a.name.local == k).map(|a| a.value.to_string());
                // A mention or other Matrix link: a pill, named by the link's text until we know better.
                if &*el.name.local == "a" && let Some(href) = attr("href").filter(|h| h.starts_with("matrix:") || h.starts_with("https://matrix.to/")) {
                    fn inner(n: NodeRef, out: &mut String) { if let NodeData::Text(t) = n.data() { out.push_str(&t.borrow()); } for ch in n.children() { inner(ch, out); } }
                    let mut text = String::new();
                    inner(n, &mut text);
                    if w.at_line_start && !w.prefix.is_empty() { w.t.job.append(&w.prefix, 0.0, f.clone()); }
                    w.at_line_start = false;
                    w.t.link(&text, &href, f);
                    return;
                }
                let mut f = f.clone();
                let tag = el.name.local.to_string();
                let block = matches!(tag.as_str(), "p" | "div" | "blockquote" | "ul" | "ol" | "li" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "table" | "tr");
                match tag.as_str() {
                    "b" | "strong" => f.font_id.family = bold_family(),
                    "i" | "em" => f.italics = true,
                    "u" => f.underline = Stroke::new(1.0, f.color),
                    "s" | "del" => f.strikethrough = Stroke::new(1.0, f.color),
                    "code" | "pre" => { f.font_id = FontId::monospace(size); f.background = Color32::from_gray(30); }
                    "a" => f = link_format(&f),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => f.font_id = FontId::proportional(size * 1.3),
                    "br" => { w.t.job.append("\n", 0.0, TextFormat::default()); w.at_line_start = true; return; }
                    "img" => { w.text(&format!("[{}]", attr("alt").or_else(|| attr("title")).unwrap_or_else(|| "image".into())), &f); return; }
                    _ => {}
                }
                if let Some(col) = attr("data-mx-color").and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok()) { f.color = c(col); }
                if block { w.newline(); }
                let saved = w.prefix.clone();
                match tag.as_str() { "li" => w.prefix.push_str("• "), "blockquote" => w.prefix.push_str("│ "), _ => {} }
                if tag == "li" { w.text("", &f); w.t.job.append("• ", 0.0, f.clone()); w.at_line_start = false; w.prefix = saved.clone(); }
                let start = w.t.job.text.len();
                for ch in n.children() { walk(w, ch, &f, size); }
                if tag == "a" && let Some(href) = attr("href") { w.t.links.push((start..w.t.job.text.len(), href)); }
                w.prefix = saved;
                if block { w.newline(); }
            }
            _ => {}
        }
    }
    let doc = Html::parse(html);
    doc.sanitize();
    let base = TextFormat { font_id: FontId::proportional(size), color: colour, ..Default::default() };
    // at_line_start stays true so a leading <p> doesn't break the line after `lead`.
    let mut w = W { t: Text::default(), at_line_start: true, prefix: String::new() };
    w.t.append(lead, &base);
    for ch in doc.children() { walk(&mut w, ch, &base, size); }
    w.t
}

pub(crate) fn bold_family() -> egui::FontFamily { egui::FontFamily::Name("bold".into()) }
pub(crate) fn bold(text: impl Into<String>) -> RichText { RichText::new(text).family(bold_family()) }

/// Inter from the installed fonts (Regular into the proportional family, Bold as "bold").
/// ponytail: no embedding (Regular + Bold is ~690 KB of binary); falls back to egui's Ubuntu
/// Light, with "bold" then aliasing the proportional chain.
pub(crate) fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily, FontData};
    let home = std::env::home_dir().unwrap_or_default().to_string_lossy().into_owned();
    let dirs = [format!("{home}/Library/Fonts"), "/Library/Fonts".into(), format!("{home}/.local/share/fonts"), "/usr/share/fonts/truetype/inter".into(), "/usr/share/fonts/TTF".into(),
        format!("{home}/AppData/Local/Microsoft/Windows/Fonts"), "C:/Windows/Fonts".into()];
    let find = |names: &[&str]| dirs.iter().flat_map(|d| names.iter().map(move |n| format!("{d}/{n}"))).find_map(|p| std::fs::read(p).ok());
    let mut defs = egui::FontDefinitions::default();
    let bold = find(&["Inter_700Bold.ttf", "Inter-Bold.ttf", "Inter-Bold.otf"]);
    let mut bold_chain = defs.families[&egui::FontFamily::Proportional].clone();
    if let Some(data) = find(&["Inter_400Regular.ttf", "Inter-Regular.ttf", "Inter-Regular.otf"]) {
        defs.font_data.insert("Inter".into(), std::sync::Arc::new(FontData::from_owned(data)));
        defs.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "Inter".into());
        bold_chain.insert(0, "Inter".into());
    }
    defs.families.insert(bold_family(), bold_chain);
    // No configured fonts: eframe's system font provider then discovers the platform colour
    // emoji font (memory-mapped) for every cluster routed here.
    defs.families.insert(emoji_family(), Vec::new());
    ctx.set_fonts(defs);
    if let Some(data) = bold {
        ctx.add_font(FontInsert::new("Inter-Bold", FontData::from_owned(data), vec![InsertFontFamily { family: bold_family(), priority: FontPriority::Highest }]));
    }
}
