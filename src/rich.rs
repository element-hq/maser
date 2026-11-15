//! The composer as a rich text editor, on Element's (matrix-rich-text-editor's Rust model,
//! which holds the document and does the editing; this draws it and feeds it).
//!
//! The composer's draft is still a string that egui's text field edits (so typing, selection,
//! the clipboard, IME, mentions, pills and the emoji picker are the plain composer's own): in
//! rich mode it is the model's plain text. Each frame what has been done to it is found (as one
//! replaced stretch) and given to the model, and the field is drawn in the styles and blocks of
//! the model's HTML. What the model has a mind of its own about (Enter in a list, Backspace,
//! Delete, undo) goes to it and not to the field, whose text and cursor are then the model's.
//! So: whatever changes the model sets `Maser::draft` to its text.

use super::*;
use egui::text::{CCursor, CCursorRange};
use widestring::Utf16String;
use wysiwyg::{ActionState, ComposerAction as A, ComposerModel, LinkAction};

#[derive(Clone, Copy, PartialEq, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    link: bool,
}

/// What a line of the text is in: how deep in lists, its bullet or number (on an item's first
/// line), and whether it is quoted.
#[derive(Clone, PartialEq, Default)]
pub(crate) struct Block {
    depth: usize,
    marker: Option<String>,
    quote: bool,
}

impl Block {
    /// How far in the line starts.
    fn lead(&self) -> f32 {
        self.depth as f32 * SPACE_6X + if self.quote { SPACE_3X } else { 0.0 }
    }
}

/// The model's document as the field has it: its text, each character with its style, and the
/// block each line is in.
pub(crate) struct Doc {
    chars: Vec<(char, Style)>,
    lines: Vec<Block>,
}

impl Doc {
    /// Whether there is nothing but paragraphs in it.
    pub(crate) fn plain(&self) -> bool {
        self.lines.iter().all(|l| *l == Block::default())
    }
}

/// HTML's text as the text it is.
fn unescaped(html: &str) -> String {
    html.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&nbsp;", "\u{a0}")
        .replace("&amp;", "&")
}

/// The model's HTML as a `Doc`, whose text is what the model's indices count: a line break
/// between blocks. `len` is how long the model says that is (in UTF-16).
fn doc(html: &str, len: usize) -> Doc {
    let (mut chars, mut lines) = (Vec::new(), vec![Block::default()]);
    // The inline styles open, and the blocks (a list's with how many items it has had).
    let (mut open, mut blocks): (Vec<Style>, Vec<(&str, usize)>) = (vec![], vec![]);
    let block = |blocks: &[(&str, usize)]| Block {
        depth: blocks.iter().filter(|b| b.0 == "ul" || b.0 == "ol").count(),
        marker: None,
        quote: blocks.iter().any(|b| b.0 == "blockquote"),
    };
    // (`fresh`: a block has opened and nothing is in it yet, so one opening in it is the same
    // line.)
    let (mut rest, mut started, mut fresh) = (html, false, false);
    while !rest.is_empty() {
        let style = open.last().copied().unwrap_or_default();
        let Some(tag) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = unescaped(&rest[..end]);
            for ch in text.chars() {
                chars.push((ch, style));
                // (A code block's lines.)
                if ch == '\n' {
                    lines.push(block(&blocks));
                }
            }
            (rest, fresh) = (&rest[end..], false);
            continue;
        };
        let (tag, after) = tag.split_once('>').unwrap_or((tag, ""));
        rest = after;
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split([' ', '/']).next();
        let name = name.unwrap_or_default();
        let mut inside = style;
        match name {
            "strong" | "b" => inside.bold = true,
            "em" | "i" => inside.italic = true,
            "u" => inside.underline = true,
            "del" | "s" => inside.strike = true,
            "code" | "a" if closing => inside = Style::default(),
            "code" => inside.code = true,
            "a" => inside.link = true,
            "br" => {
                chars.push(('\n', style));
                lines.push(block(&blocks));
            }
            "p" | "li" | "pre" | "blockquote" | "ul" | "ol" if closing => {
                blocks.pop();
                fresh = false;
            }
            "p" | "li" | "pre" | "blockquote" | "ul" | "ol" => {
                if started && !fresh {
                    chars.push(('\n', style));
                    lines.push(Block::default());
                }
                (started, fresh) = (true, true);
                let mut marker = None;
                if name == "li"
                    && let Some(list) = blocks.last_mut()
                {
                    list.1 += 1;
                    marker = Some(match list.0 {
                        "ol" => format!("{}.", list.1),
                        _ => "•".to_owned(),
                    });
                }
                blocks.push((name, 0));
                if let Some(line) = lines.last_mut() {
                    *line = Block {
                        marker: marker.or(line.marker.take()),
                        ..block(&blocks)
                    };
                }
            }
            _ => continue,
        }
        // (A format's own tag opens over the styles it is in, or closes back to them.)
        if inside != style || matches!(name, "strong" | "b" | "em" | "i" | "u" | "del" | "s") {
            match closing {
                true => drop(open.pop()),
                false => open.push(inside),
            }
        }
    }
    // An empty line is given a no-break space to hold it open, which the model's indices do
    // not count; a space alone on a line is one too, and they do. `len` says how many are the
    // former.
    // ponytail: with both kinds about, the first ones are taken for the placeholders.
    let units: usize = chars.iter().map(|c| c.0.len_utf16()).sum();
    let mut spare = units.saturating_sub(len);
    let alone = |n: usize, chars: &[(char, Style)]| {
        chars[n].0 == '\u{a0}'
            && (n == 0 || chars[n - 1].0 == '\n')
            && chars.get(n + 1).is_none_or(|c| c.0 == '\n')
    };
    let mut kept = Vec::with_capacity(chars.len());
    for n in 0..chars.len() {
        if spare > 0 && alone(n, &chars) {
            spare -= 1;
        } else {
            // (A space at an edge is a no-break one, for HTML: a space, to the field.)
            let (ch, style) = chars[n];
            kept.push((if ch == '\u{a0}' { ' ' } else { ch }, style));
        }
    }
    Doc { chars: kept, lines }
}

/// What turns `old` into `new`, as one stretch replaced: `old[from..to]` by the characters given.
/// `cursor` is where in `new` the edit ended (what is after it was not touched), or 0 if not
/// known: it settles where a character typed beside its like went.
fn changed<'a>(old: &[char], new: &'a [char], cursor: usize) -> (usize, usize, &'a [char]) {
    let same = |(a, b): &(&char, &char)| a == b;
    let tail = old.iter().rev().zip(new.iter().rev()).take_while(same);
    let tail = tail.count().min(new.len().saturating_sub(cursor));
    let head = old.iter().zip(new).take_while(same).count();
    let head = head.min(old.len() - tail).min(new.len() - tail);
    (head, old.len() - tail, &new[head..new.len() - tail])
}

/// `doc` as it will be once the field's text is `now`: what was typed takes the style of what
/// is before it. (For the frame an edit is made in, before the model has it.)
fn patched(doc: &Doc, now: &str) -> Doc {
    let new: Vec<char> = now.chars().collect();
    let old: Vec<char> = doc.chars.iter().map(|c| c.0).collect();
    let (from, to, put) = changed(&old, &new, 0);
    let style = doc.chars[..from].last().map(|c| c.1).unwrap_or_default();
    let typed: Vec<_> = put.iter().map(|c| (*c, style)).collect();
    Doc {
        chars: [&doc.chars[..from], &typed, &doc.chars[to..]].concat(),
        lines: doc.lines.clone(),
    }
}

/// How far into `text` its `chars`th character is, in the UTF-16 units the model counts in.
fn units(text: &[char], chars: usize) -> usize {
    let text = &text[..chars.min(text.len())];
    text.iter().map(|c| c.len_utf16()).sum()
}

/// The other way: which character of `text` is `units` UTF-16 units in.
fn chars_at(text: &[char], units: usize) -> usize {
    let mut at = 0;
    text.iter()
        .take_while(|c| {
            at += c.len_utf16();
            at <= units
        })
        .count()
}

/// The field's text laid out: each line by itself, as wide as its block leaves it and set in
/// by that much (so one that wraps stays under its start), with room for its pills.
fn laid(
    ui: &egui::Ui,
    doc: &Doc,
    pills: &[(String, String)],
    wrap: f32,
    colour: Color32,
) -> Arc<egui::Galley> {
    let format = |style: Style| {
        let line = Stroke::new(1.0, colour);
        let mut f = TextFormat {
            font_id: FontId::proportional(crate::timeline::BODY),
            color: colour,
            italics: style.italic,
            ..Default::default()
        };
        if style.link {
            f = link_format(&f);
            f.underline = Stroke::new(1.0, f.color);
        }
        if style.bold {
            f.font_id.family = bold_family();
        }
        if style.underline {
            f.underline = line;
        }
        if style.strike {
            f.strikethrough = line;
        }
        if style.code {
            f.font_id = FontId::monospace(crate::timeline::BODY);
            f.background = c(BG_SUBTLE);
        }
        f
    };
    let plain = format(Style::default());
    let (mut parts, mut leads) = (vec![], vec![]);
    for (n, line) in doc.chars.split(|c| c.0 == '\n').enumerate() {
        let lead = doc.lines.get(n).map_or(0.0, Block::lead);
        let mut job = LayoutJob::default();
        job.wrap.max_width = (wrap - lead).max(SPACE_16X);
        // Which pill (counted from 1) each character is of, and whether that is a custom emoji.
        let words: String = line.iter().map(|c| c.0).collect();
        let (mut pill, mut count) = (vec![(0, false); line.len()], 0);
        for (label, url) in pills {
            for (at, _) in words.match_indices(label.as_str()) {
                count += 1;
                let from = words[..at].chars().count();
                pill[from..from + label.chars().count()].fill((count, url.starts_with("mxc://")));
            }
        }
        if line.is_empty() {
            job.append("", 0.0, plain.clone());
        }
        let chars: Vec<_> = line
            .iter()
            .zip(&pill)
            .map(|(c, p)| (c.0, c.1, *p))
            .collect();
        let mut last = (0, false);
        // (A pill has room before it for its avatar and after it for its rounded end; a custom
        // emoji is its image, over its shortcode too small to see: as composer.rs has them.)
        let tail = |job: &mut LayoutJob, last: (usize, bool)| {
            if last.0 != 0 && !last.1 {
                job.append("", PILL_TAIL, plain.clone());
            }
        };
        for run in chars.chunk_by(|a, b| (a.1, a.2) == (b.1, b.2)) {
            let (_, style, (id, emote)) = run[0];
            let mut f = format(style);
            if id != last.0 {
                tail(&mut job, last);
            }
            if id != 0 && id != last.0 {
                job.append("", if emote { EMOTE } else { PILL_LEAD }, plain.clone());
            }
            if id != 0 && emote {
                f.font_id = FontId::proportional(HIDDEN);
                (f.color, f.background) = (Color32::TRANSPARENT, Color32::TRANSPARENT);
            }
            job.append(&run.iter().map(|c| c.0).collect::<String>(), 0.0, f);
            last = (id, emote);
        }
        tail(&mut job, last);
        leads.push(lead);
        parts.push(ui.fonts_mut(|f| f.layout_job(job)));
    }
    // (The whole is its lines one under the other, each then moved in.)
    let mut whole = LayoutJob::default();
    whole.wrap.max_width = wrap;
    let text: String = doc.chars.iter().map(|c| c.0).collect();
    whole.append(&text, 0.0, plain);
    let mut galley = egui::Galley::concat(Arc::new(whole), &parts, ui.ctx().pixels_per_point());
    let (mut row, mut max) = (0, egui::Pos2::ZERO);
    galley.mesh_bounds = Rect::NOTHING;
    for (part, lead) in parts.iter().zip(leads) {
        for placed in &mut galley.rows[row..row + part.rows.len()] {
            placed.pos.x += lead;
            max = max.max(placed.pos + placed.size);
            let bounds = placed.visuals.mesh_bounds.translate(placed.pos.to_vec2());
            galley.mesh_bounds |= bounds;
        }
        row += part.rows.len();
    }
    galley.rect = Rect::from_min_max(egui::Pos2::ZERO, max);
    Arc::new(galley)
}

/// What lays a text field out, as `TextEdit::layouter` takes it.
pub(crate) type Layouter<'a> =
    &'a mut dyn FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> Arc<egui::Galley>;

/// The rich composer's layouter, over the document as it was when the frame began.
pub(crate) fn layouter<'a>(
    doc: &'a Doc,
    pills: Vec<(String, String)>,
    colour: Color32,
) -> impl FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> Arc<egui::Galley> + 'a {
    let before: String = doc.chars.iter().map(|c| c.0).collect();
    move |ui, now, wrap| match now.as_str() == before {
        true => laid(ui, doc, &pills, wrap, colour),
        false => laid(ui, &patched(doc, now.as_str()), &pills, wrap, colour),
    }
}

/// Bullets, numbers and the line beside a quote: beside the lines of the input they are of.
pub(crate) fn marks(ui: &egui::Ui, doc: &Doc, out: &egui::text_edit::TextEditOutput) {
    let (galley, origin) = (&out.galley, out.galley_pos.to_vec2());
    let painter = ui.painter().with_clip_rect(out.text_clip_rect);
    let starts = galley.text().chars().enumerate().filter(|c| c.1 == '\n');
    let starts: Vec<usize> = [0].into_iter().chain(starts.map(|c| c.0 + 1)).collect();
    let row = |n: usize| {
        starts
            .get(n)
            .map(|s| galley.pos_from_cursor(CCursor::new(*s)))
    };
    for (n, block) in doc.lines.iter().enumerate() {
        let Some(at) = row(n) else { break };
        if let Some(marker) = &block.marker {
            painter.text(
                pos2(block.lead() - SPACE_2X, at.center().y) + origin,
                egui::Align2::RIGHT_CENTER,
                marker,
                FontId::proportional(crate::timeline::BODY),
                c(TEXT_SECONDARY),
            );
        }
        if block.quote {
            let bottom = row(n + 1).map_or(galley.size().y, |next| next.top());
            let bar = Rect::from_min_max(pos2(0.0, at.top()), pos2(2.0, bottom));
            painter.rect_filled(bar.translate(origin), 1.0, c(TEXT_SECONDARY));
        }
    }
}

/// Text as Markdown that reads back as that text: a backslash before whatever in it would
/// otherwise be read as a mark, and only that. `start`: it is the start of its line, where more
/// things are marks (a list's, a heading's, a quote's).
fn literal(text: &str, start: bool) -> String {
    let c: Vec<char> = text.chars().collect();
    let first = c.iter().position(|ch| !ch.is_whitespace());
    // (A pill's label is left as it is: it is what the pill is found by.)
    let (mut out, mut pill) = (String::new(), false);
    for (i, &ch) in c.iter().enumerate() {
        pill ^= ch == PILL_MARK;
        // (What is past either end is not known: it is taken for the worst.)
        let (prev, next) = (i.checked_sub(1).map(|p| c[p]), c.get(i + 1).copied());
        let spaced = |x: Option<char>| x.is_some_and(char::is_whitespace);
        let word = |x: Option<char>| x.is_some_and(char::is_alphanumeric);
        let rest = || c[i + 1..].iter().collect::<String>();
        let leading = start && first == Some(i);
        let numbered = start
            && first.is_some_and(|f| f < i && c[f..i].iter().all(char::is_ascii_digit))
            && (next.is_none() || spaced(next));
        let mark = match ch {
            // Emphasis: not a star with space both sides, nor an underscore inside a word.
            '*' => !(spaced(prev) && spaced(next)),
            '_' => !(word(prev) && word(next)),
            '`' => true,
            '~' => prev == Some('~') || next == Some('~'),
            '\\' => next.is_none_or(|n| n.is_ascii_punctuation()),
            // A link's text, an HTML tag, an entity.
            ']' => matches!(next, Some('(' | '[')),
            '<' => next.is_some_and(|n| n.is_alphabetic() || "/!?".contains(n)),
            '&' => {
                let name: String = rest().chars().take_while(|n| *n != ';').collect();
                !name.is_empty() && name.len() < 10 && name != rest() && !name.contains(' ')
            }
            // A heading, a quote, a list's bullet or number, a rule or a heading's underline.
            '#' | '>' => leading,
            '-' | '+' | '=' => leading && (next.is_none() || spaced(next) || next == Some(ch)),
            '.' | ')' => numbered,
            _ => false,
        };
        if mark && !pill {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The model's HTML with its text made literal Markdown (but code, which is literal as it
/// is): the model writes Markdown without escaping anything.
fn escaped(html: &str) -> String {
    let (mut out, mut rest, mut code, mut start) = (String::new(), html, 0, true);
    while !rest.is_empty() {
        if let Some(tag) = rest.strip_prefix('<') {
            let end = tag.find('>').map_or(rest.len(), |e| e + 2);
            let name = tag.trim_start_matches('/').split([' ', '/', '>']).next();
            match name.unwrap_or_default() {
                "code" | "pre" => code += if tag.starts_with('/') { -1 } else { 1 },
                "p" | "li" | "blockquote" | "ul" | "ol" | "br" => start = true,
                _ => {}
            }
            out += &rest[..end];
            rest = &rest[end..];
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        if code > 0 {
            out += &rest[..end];
        } else {
            let text = literal(&unescaped(&rest[..end]), start);
            let text = text.replace('&', "&amp;").replace('<', "&lt;");
            out += text.replace('>', "&gt;").as_str();
        }
        (rest, start) = (&rest[end..], false);
    }
    out
}

/// `line` with the space a format ends on put after its closing mark: Markdown has no emphasis
/// that ends on a space, and the model writes it so.
fn tightened(line: &str, mark: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    // (A mark with a backslash before it is not one.)
    let find = |s: &str| {
        let mut marks = s.match_indices(mark).map(|m| m.0);
        marks.find(|at| !s[..*at].ends_with('\\'))
    };
    while let Some(open) = find(rest) {
        let after = &rest[open + mark.len()..];
        out += &rest[..open + mark.len()];
        // (An opening mark is hard against what it marks: one that is not is just itself.)
        let close = find(after).filter(|_| !after.starts_with(char::is_whitespace));
        let Some(close) = close else {
            rest = after;
            continue;
        };
        let inner = &after[..close];
        let kept = inner.trim_end();
        out = out + kept + mark + &inner[kept.len()..];
        rest = &after[close + mark.len()..];
    }
    out + rest
}

/// The model's Markdown as Markdown that reads back as the same document (by the model too):
/// a blank line between a list or code block and what is beside it (without one, what follows
/// a list is read as more of its last item, and the model will not take a list or code block
/// straight after a paragraph at all), and no emphasis ending on a space.
fn fixed_markdown(markdown: &str) -> String {
    // (What the line before was: nothing or a blank, of a list, a fence closing, or other.)
    let (mut out, mut last, mut fenced) = (String::new(), ' ', false);
    for line in markdown.split('\n') {
        let text = line.trim_start();
        let fence = text.starts_with("```");
        if fenced {
            (fenced, last) = (!fence, if fence { 'f' } else { 'c' });
            out = out + line + "\n";
            continue;
        }
        let numbered = text
            .split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        let item = text.starts_with("* ") || text.starts_with("- ") || numbered;
        let listed = item || (last == 'l' && line.starts_with(' ') && !text.is_empty());
        let now = match () {
            _ if text.is_empty() => ' ',
            _ if listed => 'l',
            _ => 'p',
        };
        if last != ' ' && now != ' ' && (fence || last == 'f' || (now == 'l') != (last == 'l')) {
            out.push('\n');
        }
        (fenced, last) = (fence, now);
        // (Twice: a space put out of one format may be at the end of the one around it.)
        let marks = ["__", "~~", "*", "__", "~~", "*"];
        let line = marks.iter().fold(line.to_owned(), |l, m| tightened(&l, m));
        out = out + line.as_str() + "\n";
    }
    out.pop();
    out
}

/// The formats: the toolbar's icon and hint for each, and the key that (with Cmd) toggles it.
const FORMATS: [(&str, &str, A, Option<egui::Key>); 12] = [
    ("bold", "Bold", A::Bold, Some(egui::Key::B)),
    ("italic", "Italic", A::Italic, Some(egui::Key::I)),
    ("underline", "Underline", A::Underline, Some(egui::Key::U)),
    (
        "strikethrough",
        "Strikethrough",
        A::StrikeThrough,
        Some(egui::Key::D),
    ),
    ("list-bulleted", "Bulleted list", A::UnorderedList, None),
    ("list-numbered", "Numbered list", A::OrderedList, None),
    ("indent-decrease", "Unindent", A::Unindent, None),
    ("indent-increase", "Indent", A::Indent, None),
    ("quote", "Quote", A::Quote, None),
    ("inline-code", "Code", A::InlineCode, Some(egui::Key::E)),
    ("code", "Code block", A::CodeBlock, None),
    ("link", "Link", A::Link, Some(egui::Key::K)),
];

/// What the bar over a selection in the plain (Markdown) composer offers.
const BAR: [(&str, &str); 6] = [
    ("bold", "Bold"),
    ("italic", "Italic"),
    ("strikethrough", "Strikethrough"),
    ("inline-code", "Code"),
    ("quote", "Quote"),
    ("link", "Link"),
];

/// `text` with the Markdown for `what` (one of `BAR`'s, but a link) put around its characters
/// `a..b`, or taken off if it is there: the text, and where those characters now are.
fn marked_up(text: &str, a: usize, b: usize, what: &str) -> (String, usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let (b, s) = (b.min(chars.len()), |c: &[char]| {
        c.iter().collect::<String>()
    });
    let a = a.min(b);
    let (head, sel, tail) = (&chars[..a], &chars[a..b], &chars[b..]);
    let mark: Vec<char> = match what {
        "bold" => "**",
        "italic" => "_",
        "strikethrough" => "~~",
        // Every line the selection touches.
        "quote" => {
            let from = head.iter().rposition(|c| *c == '\n').map_or(0, |n| n + 1);
            let to = b + tail.iter().position(|c| *c == '\n').unwrap_or(tail.len());
            let lines = s(&chars[from..to]);
            let quoted = lines.split('\n').all(|l| l.starts_with("> "));
            let lines: Vec<String> = lines
                .split('\n')
                .map(|l| match quoted {
                    true => l[2..].to_owned(),
                    false => format!("> {l}"),
                })
                .collect();
            let lines = lines.join("\n");
            let end = from + lines.chars().count();
            return (
                [s(&chars[..from]), lines, s(&chars[to..])].concat(),
                from,
                end,
            );
        }
        _ => "`",
    }
    .chars()
    .collect();
    let m = mark.len();
    if sel.len() >= 2 * m && sel.starts_with(&mark) && sel.ends_with(&mark) {
        let inner = &sel[m..sel.len() - m];
        ([s(head), s(inner), s(tail)].concat(), a, b - 2 * m)
    } else if head.ends_with(&mark) && tail.starts_with(&mark) {
        (
            [s(&head[..a - m]), s(sel), s(&tail[m..])].concat(),
            a - m,
            b - m,
        )
    } else {
        let (mark, sel) = (s(&mark), s(sel));
        (
            format!("{}{mark}{sel}{mark}{}", s(head), s(tail)),
            a + m,
            b + m,
        )
    }
}

/// A square button of a toolbar: an icon, lit while what it is for is on.
fn tool(ui: &mut egui::Ui, icon: egui::TextureId, hint: &str, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(SPACE_7X), Sense::click());
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, hint));
    if on || (enabled && resp.hovered()) {
        let fill = if on {
            BG_ACCENT_SELECTED
        } else {
            BG_SUBTLE_SECONDARY
        };
        ui.painter().rect_filled(rect, SPACE_1X, c(fill));
    }
    let tint = match (enabled, on) {
        (false, _) => TEXT_DISABLED,
        (_, true) => ICON_ACCENT_PRIMARY,
        _ => ICON_SECONDARY,
    };
    egui::Image::from_texture((icon, Vec2::splat(SPACE_12X)))
        .tint(c(tint))
        .paint_at(
            ui,
            Rect::from_center_size(rect.center(), Vec2::splat(SPACE_5X)),
        );
    resp.on_hover_text(hint)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Put a text field's cursor (or selection) at these characters.
fn place(ctx: &egui::Context, input: egui::Id, from: usize, to: usize) {
    let mut state = TextEdit::load_state(ctx, input).unwrap_or_default();
    let range = CCursorRange::two(CCursor::new(from), CCursor::new(to));
    state.cursor.set_char_range(Some(range));
    state.store(ctx, input);
}

/// A link being asked for: its address, its text, whether the text is asked for too, whether it
/// is one there already, and (for the plain composer) the characters of the draft it is to be.
#[derive(Default)]
struct Link {
    url: String,
    text: String,
    with_text: bool,
    editing: bool,
    at: Option<(usize, usize)>,
}

/// The rich composer's document.
#[derive(Default)]
pub(crate) struct Rich {
    model: ComposerModel<Utf16String>,
    link: Option<Link>,
    /// For how many more frames the input is to be given the keyboard back: the dialog that
    /// had it keeps it from what is under it until a frame or two after it has gone.
    refocus: u8,
    /// A toolbar button pressed, for when the keys are seen to.
    act: Option<A>,
    /// The model was changed from outside the input: the input's cursor is to be the model's.
    moved: bool,
    /// What was being written in other rooms (as HTML: a plain draft is kept by the app).
    stash: HashMap<OwnedRoomId, String>,
    /// The draft is this document's text: the rich composer is the one in use here. (Each view,
    /// the room's and a thread's, has its own document, and takes the setting up when shown.)
    on: bool,
}

impl Rich {
    pub(crate) fn doc(&self) -> Doc {
        let html = self.model.get_content_as_html().to_string();
        doc(&html, self.model.state.dom.text_len())
    }

    /// The model's text, as the draft has it.
    fn text(&self) -> String {
        self.doc().chars.iter().map(|c| c.0).collect()
    }

    /// The draft is now `draft` (the cursor ending at `cursor`, if that is known): the same in
    /// the model. Whether the model made something else of it (Enter out of a list, say).
    fn reconcile(&mut self, draft: &str, cursor: Option<usize>) -> bool {
        let (old, new): (Vec<char>, Vec<char>) =
            (self.text().chars().collect(), draft.chars().collect());
        if old == new {
            return false;
        }
        self.edit(&old, &new, cursor.unwrap_or(0));
        self.text() != draft
    }

    /// The field's text went from `old` to `new`, the cursor ending at `cursor`: the same in the
    /// model.
    fn edit(&mut self, old: &[char], new: &[char], cursor: usize) {
        let (from, to, put) = changed(old, new, cursor);
        let (from, to) = (units(old, from), units(old, to));
        if put.is_empty() {
            self.model.delete_in(from, to);
            return;
        }
        self.model.select(from.into(), to.into());
        // (A line break is the model's to make: a new paragraph, item or line of code.)
        for (n, line) in put.iter().collect::<String>().split('\n').enumerate() {
            if n > 0 {
                self.model.enter();
            }
            if !line.is_empty() {
                self.model.replace_text(line.into());
            }
        }
    }

    /// Toggle a format, or do what else a toolbar button or key is for (a link is asked for).
    fn toggle(&mut self, format: &A) {
        let _ = match format {
            A::Bold => self.model.bold(),
            A::Italic => self.model.italic(),
            A::Underline => self.model.underline(),
            A::StrikeThrough => self.model.strike_through(),
            A::InlineCode => self.model.inline_code(),
            A::OrderedList => self.model.ordered_list(),
            A::UnorderedList => self.model.unordered_list(),
            A::Indent => self.model.indent(),
            A::Unindent => self.model.unindent(),
            A::CodeBlock => self.model.code_block(),
            A::Quote => self.model.quote(),
            A::Undo => self.model.undo(),
            A::Redo => self.model.redo(),
            A::Link => {
                let link = |url: String, with_text, editing| Link {
                    url,
                    with_text,
                    editing,
                    ..Default::default()
                };
                self.link = match self.model.get_link_action() {
                    LinkAction::Edit(url) => Some(link(url.to_string(), false, true)),
                    LinkAction::Create => Some(link(String::new(), false, false)),
                    LinkAction::CreateWithText => Some(link(String::new(), true, false)),
                    LinkAction::Disabled => None,
                };
                return;
            }
        };
    }

    /// Put the field's cursor where the model's is.
    fn place(&self, ctx: &egui::Context, input: egui::Id) {
        let text: Vec<char> = self.text().chars().collect();
        let (from, to) = self.model.get_selection();
        let at = |l: wysiwyg::Location| chars_at(&text, usize::from(l));
        place(ctx, input, at(from), at(to));
    }

    /// A document of this Markdown (or HTML), the cursor at its end.
    fn load(&mut self, source: &str, html: bool) {
        self.model = ComposerModel::new();
        let loaded = match html {
            true => self.model.set_content_from_html(&source.into()),
            false => self.model.set_content_from_markdown(&source.into()),
        };
        // (What the model will not read is not lost: it is the text, as it stands.)
        if loaded.is_err() {
            self.model = ComposerModel::new();
            self.edit(&[], &source.chars().collect::<Vec<_>>(), 0);
        }
        let end = self.model.state.dom.text_len();
        self.model.select(end.into(), end.into());
        self.moved = true;
    }

    fn markdown(&self) -> String {
        // (What in its text is literally a mark is escaped, in a copy the model writes out.)
        let html = escaped(&self.model.get_content_as_html().to_string());
        let mut copy = ComposerModel::<Utf16String>::new();
        let model = match copy.set_content_from_html(&html.as_str().into()) {
            Ok(_) => &copy,
            Err(_) => &self.model,
        };
        // (The space a line of HTML ends on is a no-break one, which is not what was typed.)
        fixed_markdown(
            &model
                .get_content_as_markdown()
                .to_string()
                .replace('\u{a0}', " "),
        )
    }
}

impl Maser {
    /// Whether the composer being shown (the room's, or a thread's) is the rich one.
    pub(crate) fn rich_on(&self) -> bool {
        self.rich.on
    }

    /// Between the plain (Markdown) composer and the rich one, for every composer: each takes
    /// what is being written in it along when it is next shown (`rich_adopt`).
    pub(crate) fn toggle_rich(&mut self) {
        self.layout.rich = !self.layout.rich;
        self.focus_composer = true;
    }

    /// The composer being shown takes up the setting, if it has changed: what is being written
    /// goes along, the one composer's Markdown being the other's document. (Pills are their
    /// labels in both.)
    pub(crate) fn rich_adopt(&mut self) {
        if self.rich.on == self.layout.rich {
            return;
        }
        if self.rich.on {
            self.rich.reconcile(&self.draft.clone(), None);
            self.draft = self.rich.markdown();
            self.rich.model = ComposerModel::new();
        } else {
            self.rich.load(&self.draft.clone(), false);
            self.draft = self.rich.text();
        }
        (self.rich.on, self.rich.moved) = (self.layout.rich, true);
    }

    /// Leaving a room: what was being written in it is kept as it is formatted.
    pub(crate) fn rich_leave(&mut self) {
        if !self.rich.on {
            return;
        }
        self.rich.reconcile(&self.draft.clone(), None);
        if let Some(old) = self.selected.clone()
            && !self.draft.trim().is_empty()
        {
            let html = self.rich.model.get_content_as_html().to_string();
            self.rich.stash.insert(old, html);
        }
        self.rich.model = ComposerModel::new();
    }

    /// Arriving in one, its draft (if any) taken up by the app: as it was formatted, in whichever
    /// composer is now in use.
    pub(crate) fn rich_arrive(&mut self, id: &OwnedRoomId) {
        let html = self.rich.stash.remove(id);
        if !self.rich.on && html.is_none() {
            return;
        }
        let mut rich = Rich::default();
        match &html {
            Some(html) => rich.load(html, true),
            None => rich.load(&self.draft, false),
        }
        if self.rich.on {
            (self.rich.model, self.rich.moved) = (rich.model, true);
            self.draft = self.rich.text();
        } else {
            self.draft = rich.markdown();
        }
    }

    /// The rich composer's message, taken from it: its plain body (Markdown), a NUL, and its
    /// HTML, which backend.rs's `text_content` parts. Pills are links in both.
    pub(crate) fn rich_body(&mut self) -> String {
        self.rich.reconcile(&self.draft.clone(), None);
        // (Escaped as a draft is: what was typed as a literal is one to whoever reads the body.)
        let plain = self.rich.markdown();
        let model = std::mem::take(&mut self.rich.model);
        let mut html = model.get_content_as_message_html().to_string();
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        for (label, url) in self
            .draft_pills
            .iter()
            .filter(|p| !p.1.starts_with("mxc://"))
        {
            let name = esc(label.trim_matches(PILL_MARK));
            let link = format!("<a href=\"{}\">{name}</a>", esc(url));
            html = html.replace(&esc(label), &link);
        }
        let plain = pill_expand(&plain, &self.draft_pills);
        format!("{plain}\0{}", html.replace(PILL_MARK, ""))
    }

    /// The bar of formats over the rich composer's row. `left` is where the timeline's message
    /// bodies start.
    pub(crate) fn rich_bar(&mut self, ui: &mut egui::Ui, left: f32) {
        let states = self.rich.model.action_states().clone();
        // (The icons, which are inset in their buttons, start where the text does: on every row
        // of them, where there is not the room for one, as in a thread.)
        let margin = egui::Margin {
            left: (left - SPACE_1X) as i8,
            ..Default::default()
        };
        let frame = egui::Frame::new().inner_margin(margin);
        let bar = |ui: &mut egui::Ui| ui.horizontal_wrapped(|ui| self.rich_tools(ui, &states));
        frame.show(ui, bar);
    }

    fn rich_tools(&mut self, ui: &mut egui::Ui, states: &HashMap<A, ActionState>) {
        let on = |a: &A| states.get(a) == Some(&ActionState::Reversed);
        {
            ui.spacing_mut().item_spacing = Vec2::splat(SPACE_1X);
            for (icon, hint, format, _) in &FORMATS {
                // (Depth is a list's.)
                let listed = on(&A::OrderedList) || on(&A::UnorderedList);
                if matches!(format, A::Indent | A::Unindent) && !listed {
                    continue;
                }
                let icon = self.icon(ui.ctx(), icon);
                let able = states.get(format) != Some(&ActionState::Disabled);
                // (Sized, for the row to wrap at it.)
                let button = ui.allocate_ui(Vec2::splat(SPACE_7X), |ui| {
                    if !able {
                        ui.disable();
                    }
                    tool(ui, icon, tr(hint), on(format))
                });
                if button.inner.clicked() {
                    self.rich.act = Some(format.clone());
                }
            }
        }
    }

    /// Before the rich composer's input is shown: what has been done to `draft` since it last
    /// was (typing, a mention picked, an emoji put in) goes to the model, as do the keys that
    /// are the model's and any toolbar button pressed; `draft` is then the model's text.
    pub(crate) fn rich_keys(
        &mut self,
        ui: &egui::Ui,
        input: egui::Id,
        focused: bool,
        draft: &mut String,
    ) {
        let state = TextEdit::load_state(ui.ctx(), input);
        let caret = state
            .and_then(|s| s.cursor.char_range())
            .map(|r| (r.secondary.index.0, r.primary.index.0));
        let mut moved = std::mem::take(&mut self.rich.moved);
        moved |= self.rich.reconcile(draft, caret.map(|c| c.0.max(c.1)));
        // Where the cursor (or selection) is, for the model's next edit or format. (Not where
        // the model has just gone its own way: the cursor is then put where the model's is.)
        if let Some((from, to)) = caret.filter(|_| !moved) {
            let now: Vec<char> = draft.chars().collect();
            let (from, to) = (units(&now, from), units(&now, to));
            self.rich.model.select(from.into(), to.into());
        }
        let states = self.rich.model.action_states();
        let on = |a: &A| states.get(a) == Some(&ActionState::Reversed);
        let blocked = [A::OrderedList, A::UnorderedList, A::Quote, A::CodeBlock];
        let blocked = blocked.iter().any(on);
        let (mut act, mut keys) = (self.rich.act.take(), vec![]);
        if focused {
            ui.input_mut(|i| {
                use egui::{Key, Modifiers as M};
                for (.., format, key) in &FORMATS {
                    if key.is_some_and(|k| i.consume_key(M::COMMAND, k)) {
                        act = Some(format.clone());
                    }
                }
                if i.consume_key(M::COMMAND | M::SHIFT, Key::Z) {
                    act = Some(A::Redo);
                } else if i.consume_key(M::COMMAND, Key::Z) {
                    act = Some(A::Undo);
                }
                for key in [Key::Backspace, Key::Delete] {
                    if i.consume_key(M::NONE, key) {
                        keys.push(key);
                    }
                }
                // Enter in a list, quote or code block is its next line (twice ends it), and
                // otherwise the composer's, which sends; Shift-Enter is always a new line.
                if i.consume_key(M::SHIFT, Key::Enter)
                    || (blocked && i.consume_key(M::NONE, Key::Enter))
                {
                    keys.push(Key::Enter);
                }
            });
        }
        if act.is_some() || !keys.is_empty() {
            moved = true;
            // (And for the frames after: the input gives the keyboard up on the click of a
            // button of the bar, which it sees after this.)
            ui.memory_mut(|m| m.request_focus(input));
            self.rich.refocus = 3;
        }
        if let Some(format) = &act {
            self.rich.toggle(format);
        }
        for key in keys {
            let _ = match key {
                egui::Key::Backspace => self.rich.model.backspace(),
                egui::Key::Delete => self.rich.model.delete(),
                _ => self.rich.model.enter(),
            };
        }
        if moved {
            *draft = self.rich.text();
            self.rich.place(ui.ctx(), input);
        }
    }

    /// The button beside the composer's input that turns rich text on and off: whether it was
    /// pressed.
    pub(crate) fn rich_button(&mut self, ui: &mut egui::Ui) -> bool {
        let icon = self.icon(ui.ctx(), "text-formatting");
        tool(ui, icon, tr("Rich text composer"), self.layout.rich).clicked()
    }

    /// Asking for a link's address (and its text, with nothing selected to be it), for either
    /// composer; the input has the keyboard back once it is answered.
    pub(crate) fn link_modal(&mut self, ctx: &egui::Context) {
        self.rich.refocus = self.rich.refocus.saturating_sub(1);
        if self.rich.refocus > 0 {
            self.focus_composer = true;
        }
        let Some(mut link) = self.rich.link.take() else {
            return;
        };
        let (mut save, mut remove, mut cancel) = (false, false, false);
        let resp = dialog(egui::Id::unique(("rich link", self.in_thread)), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold(tr("Link")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_2X);
            let mut field = |ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str| {
                field_label(ui, label);
                let edit = egui::TextEdit::singleline(value).hint_text(hint);
                let r = ui.add(edit.margin(INPUT).desired_width(f32::INFINITY));
                save |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                r
            };
            let first = match link.with_text {
                true => Some(field(ui, tr("Text"), &mut link.text, "")),
                false => None,
            };
            let address = field(ui, tr("Address"), &mut link.url, "https://");
            if unclaimed(ctx) {
                first.unwrap_or(address).request_focus();
            }
            buttons(ui, |ui| {
                save |= ui.add(action(tr("Save"), Act::Primary)).clicked();
                cancel = ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
                remove = link.editing
                    && ui
                        .add(action(tr("Remove"), Act::DestructiveSecondary))
                        .clicked();
            });
        });
        let url = link.url.trim().to_owned();
        let model = &mut self.rich.model;
        if save && !url.is_empty() {
            let label = if link.text.is_empty() {
                &url
            } else {
                &link.text
            };
            match (link.at, link.with_text) {
                // The plain composer's: Markdown, around what was selected.
                (Some((from, to)), _) => {
                    // (An address without a scheme is a web one, as the model takes it.)
                    let schemed = url.contains("://") || url.starts_with("mailto:");
                    let url = if schemed {
                        url
                    } else {
                        format!("https://{url}")
                    };
                    let chars: Vec<char> = self.draft.chars().collect();
                    let s = |c: &[char]| c.iter().collect::<String>();
                    let (to, from) = (to.min(chars.len()), from.min(to).min(chars.len()));
                    let made = format!("[{}]({url})", s(&chars[from..to]));
                    let end = from + made.chars().count();
                    self.draft = [s(&chars[..from]), made, s(&chars[to..])].concat();
                    place(
                        ctx,
                        egui::Id::unique(("composer input", self.in_thread)),
                        end,
                        end,
                    );
                }
                (_, true) => drop(model.set_link_with_text(
                    url.as_str().into(),
                    label.as_str().into(),
                    vec![],
                )),
                _ => drop(model.set_link(url.as_str().into(), vec![])),
            }
        } else if remove {
            model.remove_links();
        } else if !cancel && !resp.should_close() {
            self.rich.link = Some(link);
            return;
        }
        if self.rich.on {
            (self.draft, self.rich.moved) = (self.rich.text(), true);
        }
        self.rich.refocus = 3;
    }

    /// Over a selection in the plain composer: a bar of the formats Markdown has, each putting
    /// its marks around what is selected (or taking them off). `out` is the input as just shown.
    pub(crate) fn format_bar(
        &mut self,
        ui: &egui::Ui,
        input: egui::Id,
        out: &egui::text_edit::TextEditOutput,
    ) {
        // The selection, where on screen it starts, and where the bar was: pressing a button of
        // the bar takes the keyboard from the input, whose selection is then this one.
        type At = (usize, usize, egui::Pos2, Rect);
        let id = egui::Id::unique(("format bar", self.in_thread));
        let was: Option<At> = ui.data(|d| d.get_temp(id));
        let over = |w: &At| {
            ui.ctx()
                .pointer_latest_pos()
                .is_some_and(|p| w.3.contains(p))
        };
        let now = match out.cursor_range {
            Some(r) if !r.is_empty() => {
                let sel = r.as_sorted_char_range();
                let at = out.galley.pos_from_cursor(CCursor::new(sel.start.0));
                Some((
                    sel.start.0,
                    sel.end.0,
                    out.galley_pos + at.left_top().to_vec2(),
                ))
            }
            Some(_) => None,
            None => was.filter(over).map(|w| (w.0, w.1, w.2)),
        };
        let Some((from, to, at)) = now.filter(|_| self.rich.link.is_none()) else {
            ui.data_mut(|d| d.remove::<At>(id));
            return;
        };
        let mut picked = None;
        // (A format is on where pressing its button would take it off.)
        let on = BAR.map(|(what, _)| {
            what != "link" && marked_up(&self.draft, from, to, what).0.len() < self.draft.len()
        });
        let bar = egui::Area::new(id)
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(at - Vec2::new(0.0, SPACE_1X))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(SPACE_1X)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = SPACE_1X;
                            for ((icon, hint), on) in BAR.into_iter().zip(on) {
                                let tex = self.icon(ui.ctx(), icon);
                                if tool(ui, tex, tr(hint), on).clicked() {
                                    picked = Some(icon);
                                }
                            }
                        });
                    });
            });
        let (mut from, mut to) = (from, to);
        match picked {
            // (Its address is asked for.)
            Some("link") => {
                self.rich.link = Some(Link {
                    at: Some((from, to)),
                    ..Default::default()
                });
            }
            Some(what) => {
                (self.draft, from, to) = marked_up(&self.draft, from, to, what);
                place(ui.ctx(), input, from, to);
                self.focus_composer = true;
            }
            None => {}
        }
        ui.data_mut(|d| d.insert_temp::<At>(id, (from, to, at, bar.response.rect)));
    }

    /// The smoke hooks: `richtype:<text>` types at the cursor (_ a space), `richfmt:<icon>` is
    /// that toolbar button, `richkey:enter` a new line.
    pub(crate) fn rich_hook(&mut self, what: &str, arg: &str) {
        self.rich.reconcile(&self.draft.clone(), None);
        match what {
            "richtype" => drop(self.rich.model.replace_text(arg.replace('_', " ").into())),
            "richkey" => drop(self.rich.model.enter()),
            _ => {
                if let Some(format) = FORMATS.iter().find(|f| f.0 == arg) {
                    self.rich.toggle(&format.2);
                }
            }
        }
        (self.draft, self.rich.moved) = (self.rich.text(), true);
    }
}

#[test]
fn edits_and_formats_reach_the_model() {
    let mut rich = Rich::default();
    let text = |r: &Rich| r.text();
    let mut edit = |r: &mut Rich, new: &str, cursor: usize| {
        let old: Vec<char> = text(r).chars().collect();
        r.edit(&old, &new.chars().collect::<Vec<_>>(), cursor);
    };
    edit(&mut rich, "plain ", 6);
    rich.toggle(&A::Bold);
    edit(&mut rich, "plain bold", 10);
    rich.toggle(&A::Bold);
    edit(&mut rich, "plain bold\n🎉 & <done>", 21);
    assert_eq!(text(&rich), "plain bold\n🎉 & <done>");
    let html = rich.model.get_content_as_html().to_string();
    assert!(html.contains("plain <strong>bold</strong>"), "{html}");
    // Italic over "plain": by selection, as the field reports it.
    rich.model.select(0.into(), 5.into());
    rich.toggle(&A::Italic);
    let styles = rich.doc().chars;
    assert!(styles[0].1.italic && !styles[6].1.italic && styles[6].1.bold);
    // Taking out the emoji (two UTF-16 units) leaves the rest.
    edit(&mut rich, "plain bold\n & <done>", 11);
    assert_eq!(text(&rich), "plain bold\n & <done>");
    // A character typed beside its like went where the cursor says.
    let (old, new) = (['a', 'a'], ['a', 'a', 'a']);
    assert_eq!(changed(&old, &new, 1), (0, 0, &new[..1]));
    assert_eq!(changed(&old, &new, 3), (2, 2, &new[..1]));
    // An empty line is one, and a space alone on a line a space.
    edit(&mut rich, "plain bold\n\n \n & <done>", 13);
    assert_eq!(text(&rich), "plain bold\n\n \n & <done>");
}

#[test]
fn blocks_are_lines_of_the_text() {
    let mut rich = Rich::default();
    let html = "<ol><li><p>one</p><ol><li>two</li></ol></li></ol><blockquote><p>said</p>\
                </blockquote><pre><code>a\nb</code></pre><p><a href=\"https://x.org\">link</a></p>";
    rich.model.set_content_from_html(&html.into()).unwrap();
    let doc = rich.doc();
    let text: String = doc.chars.iter().map(|c| c.0).collect();
    assert_eq!(text, "one\ntwo\nsaid\na\nb\nlink");
    let lines = doc.lines.iter();
    let lines = lines.map(|l| (l.depth, l.marker.as_deref(), l.quote));
    let lines: Vec<_> = lines.collect();
    assert_eq!(
        lines,
        [
            (1, Some("1."), false),
            (2, Some("1."), false),
            (0, None, true),
            (0, None, false),
            (0, None, false),
            (0, None, false)
        ]
    );
    assert!(doc.chars[13].1.code && doc.chars[15].1.code && doc.chars[17].1.link);
    // (The model counts in UTF-16.)
    assert_eq!(chars_at(&['a', '🎉', 'b'], 3), 2);
}

#[test]
fn markdown_marks_toggle() {
    assert_eq!(marked_up("a b c", 2, 3, "bold"), ("a **b** c".into(), 4, 5));
    assert_eq!(marked_up("a **b** c", 4, 5, "bold"), ("a b c".into(), 2, 3));
    assert_eq!(marked_up("a **b** c", 2, 7, "bold"), ("a b c".into(), 2, 3));
    let quoted = ("x\n> one\n> two\ny".to_owned(), 2, 13);
    assert_eq!(marked_up("x\none\ntwo\ny", 3, 7, "quote"), quoted);
    assert_eq!(
        marked_up(&quoted.0, 5, 9, "quote"),
        ("x\none\ntwo\ny".into(), 2, 9)
    );
}

#[test]
fn drafts_go_between_markdown_and_rich_text() {
    let mut rich = Rich::default();
    let markdown = "some **bold** text\n\n* one\n  * two\n\nafter\n\n> said";
    rich.load(markdown, false);
    assert_eq!(rich.text(), "some bold text\none\ntwo\nafter\nsaid");
    // (A paragraph after a list stays after it.)
    let back = rich.markdown();
    let mut again = Rich::default();
    again.load(&back, false);
    let html = again.model.get_content_as_html().to_string();
    assert_eq!(html, rich.model.get_content_as_html().to_string(), "{back}");
    assert!(
        html.ends_with("</ul><p>after</p><blockquote><p>said</p></blockquote>"),
        "{html}"
    );
    // A list or code block straight after a paragraph, and formats ending on a space.
    let mut rich = Rich::default();
    rich.reconcile("so ", Some(3));
    rich.toggle(&A::Bold);
    rich.reconcile("so bold ", Some(8));
    rich.toggle(&A::Italic);
    rich.reconcile("so bold both ", Some(13));
    rich.model.enter();
    (
        rich.toggle(&A::Bold),
        rich.toggle(&A::Italic),
        rich.toggle(&A::UnorderedList),
    );
    rich.model.replace_text("item".into());
    (rich.model.enter(), rich.model.enter());
    rich.toggle(&A::CodeBlock);
    rich.model.replace_text("x * y".into());
    let back = rich.markdown();
    let mut again = Rich::default();
    again.load(&back, false);
    assert_eq!(again.text(), "so bold both\nitem\nx * y", "{back}");
    let html = again.model.get_content_as_html().to_string();
    assert!(
        html.contains("<strong>bold <em>both</em></strong>") && html.contains("<li>item</li>"),
        "{html}"
    );
    // What is literally a mark stays the text it is, with no more backslashes than it needs.
    let lines = [
        "# not a heading, 2 * 3 is *not* _italic_ but snake_case is itself",
        "1. not a list [nor](a link) <b>or</b> &amp; `code` ~~struck~~ C:\\dir \\* 3.14",
        "- nor this",
    ];
    let mut rich = Rich::default();
    rich.reconcile(&lines.join("\n"), None);
    let back = rich.markdown();
    assert_eq!(
        literal("\u{2060}@a_b_\u{2060} _c_", true),
        "\u{2060}@a_b_\u{2060} \\_c\\_"
    );
    assert!(
        back.contains("2 * 3 is \\*not\\* \\_italic\\_ but snake_case"),
        "{back}"
    );
    let mut again = Rich::default();
    again.load(&back, false);
    assert_eq!(again.text(), lines.join("\n"), "{back}");
    let html = again.model.get_content_as_html().to_string();
    assert!(
        !html.contains("<em>") && !html.contains("<li>") && !html.contains("<a "),
        "{html}"
    );
    // What is done to the draft is done to the document.
    let mut rich = Rich::default();
    rich.load(markdown, false);
    assert!(!rich.reconcile("some bold text!\none\ntwo\nafter\nsaid", Some(15)));
    assert!(
        rich.model
            .get_content_as_html()
            .to_string()
            .contains("text!</p>")
    );
}
