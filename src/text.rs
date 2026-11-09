//! Rich text for egui: layout jobs with links, HTML rendering, emoji and fonts.

use super::*;

/// Laid-out text plus the byte ranges of its links.
#[derive(Default)]
pub(crate) struct Text { pub(crate) job: LayoutJob, pub(crate) links: Vec<(std::ops::Range<usize>, String)> }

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
        while let Some(i) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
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
        append(&mut self.job, text, &link_format(f));
        self.links.push((start..self.job.text.len(), url.to_owned()));
    }

    /// Show as a label; clicks on a link open it (returns true), hovering shows a hand.
    pub(crate) fn show(mut self, ui: &mut egui::Ui, truncate: bool, sense: Sense) -> (egui::Response, bool) {
        self.job.wrap.max_width = ui.available_width();
        if truncate { self.job.wrap.max_rows = 1; self.job.wrap.break_anywhere = true; }
        let galley = ui.fonts_mut(|f| f.layout_job(self.job));
        let resp = ui.add(Label::new(galley.clone()).sense(sense | Sense::click()));
        let link = resp.hover_pos().filter(|_| !self.links.is_empty()).and_then(|pos| {
            let ch = galley.cursor_from_pos(pos - resp.rect.min).index;
            let byte = galley.text().char_indices().nth(ch.into()).map_or(galley.text().len(), |(b, _)| b);
            self.links.iter().find(|(r, _)| r.contains(&byte)).map(|(_, u)| u.clone())
        });
        if let Some(url) = link {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
            if resp.clicked() { ui.ctx().open_url(egui::OpenUrl::new_tab(url)); return (resp, true); }
        }
        (resp, false)
    }
}

pub(crate) fn link_format(f: &TextFormat) -> TextFormat {
    TextFormat { color: c(0x60a5fa), underline: Stroke::new(1.0, c(0x60a5fa)), ..f.clone() }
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
