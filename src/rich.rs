//! A spike: the composer as a rich text editor, on Element's (matrix-rich-text-editor's Rust
//! model, which holds the document and does the editing; this draws it and feeds it).
//!
//! egui's text field still does the typing, selection, clipboard and IME, over the model's plain
//! text: each frame what it changed is found (as one replaced stretch) and given to the model,
//! and the field is drawn in the styles and blocks of the model's HTML. What the model has a
//! mind of its own about (Enter, Backspace, Delete, undo) goes to it and not to the field, whose
//! cursor is then put where the model's is.
//!
//! ponytail: a wrapped line of a list or quote is not indented under its first (egui indents a
//! section, not a paragraph), and the caret of an empty item is left of its marker; mentions and
//! emoji completion are the plain composer's and are not here. A text layout of our own would end the first, the model's
//! mention API the second.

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
struct Block {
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
struct Doc {
    chars: Vec<(char, Style)>,
    lines: Vec<Block>,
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
            let text = rest[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&nbsp;", "\u{a0}")
                .replace("&amp;", "&");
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

fn job(doc: &Doc, wrap: f32, colour: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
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
    let mut lines = doc.chars.split(|c| c.0 == '\n').enumerate().peekable();
    while let Some((n, line)) = lines.next() {
        let mut lead = doc.lines.get(n).map_or(0.0, Block::lead);
        if line.is_empty() {
            job.append("", lead, format(Style::default()));
        }
        for run in line.chunk_by(|a, b| a.1 == b.1) {
            let text: String = run.iter().map(|c| c.0).collect();
            job.append(&text, lead, format(run[0].1));
            lead = 0.0;
        }
        if lines.peek().is_some() {
            job.append("\n", 0.0, format(Style::default()));
        }
    }
    job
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

/// `text` with the Markdown for `what` (one of `BAR`'s) put around its characters `a..b`, or
/// taken off if it is there: the text, and where those characters now are.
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
        // (The cursor is left where the address goes.)
        "link" => {
            return (
                format!("{}[{}](){}", s(head), s(sel), s(tail)),
                b + 3,
                b + 3,
            );
        }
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

/// The rich composer's document, and the link being asked for (its address, its text, whether
/// the text is asked for too, and whether it is one there already).
#[derive(Default)]
pub(crate) struct Rich {
    model: ComposerModel<Utf16String>,
    link: Option<(String, String, bool, bool)>,
    /// For how many more frames the input is to be given the keyboard back: the dialog that
    /// had it keeps it from what is under it until a frame or two after it has gone.
    refocus: u8,
}

impl Rich {
    fn doc(&self) -> Doc {
        let html = self.model.get_content_as_html().to_string();
        doc(&html, self.model.state.dom.text_len())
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
                self.link = match self.model.get_link_action() {
                    LinkAction::Edit(url) => Some((url.to_string(), String::new(), false, true)),
                    LinkAction::Create => Some(Default::default()),
                    LinkAction::CreateWithText => Some((String::new(), String::new(), true, false)),
                    LinkAction::Disabled => None,
                };
                return;
            }
        };
    }

    /// Put the field's cursor where the model's is.
    fn place(&self, ctx: &egui::Context, input: egui::Id) {
        let text: Vec<char> = self.doc().chars.iter().map(|c| c.0).collect();
        let (from, to) = self.model.get_selection();
        let at = |l: wysiwyg::Location| chars_at(&text, usize::from(l));
        place(ctx, input, at(from), at(to));
    }
}

impl Maser {
    /// Between the plain (Markdown) composer and the rich one, taking what is being written
    /// along: the one's Markdown is the other's document.
    // ponytail: pills in the plain draft become their labels, and the model's Markdown is not
    // always what it parses back the same (a paragraph straight after a list joins it).
    pub(crate) fn toggle_rich(&mut self) {
        if self.layout.rich {
            self.draft = self.rich.model.get_content_as_markdown().to_string();
            self.rich = Rich::default();
        } else {
            let draft = std::mem::take(&mut self.draft);
            self.draft_pills.clear();
            let _ = self
                .rich
                .model
                .set_content_from_markdown(&draft.as_str().into());
            let end = self.rich.model.get_content_as_plain_text().len();
            self.rich.model.select(end.into(), end.into());
        }
        self.layout.rich = !self.layout.rich;
        self.focus_composer = true;
    }

    /// The composer's row as a rich text editor, where that is what is wanted (false where not):
    /// a bar of formats over the input. `left` is where the timeline's message bodies start.
    pub(crate) fn rich_row(&mut self, ui: &mut egui::Ui, left: f32) -> bool {
        if !self.layout.rich {
            return false;
        }
        let input = egui::Id::unique("rich input");
        let focused = ui.memory(|m| m.has_focus(input));
        let states = self.rich.model.action_states().clone();
        let on = |a: &A| states.get(a) == Some(&ActionState::Reversed);
        let listed = on(&A::OrderedList) || on(&A::UnorderedList);
        // What the model is to do: a format's key or button, and the keys that are its own.
        let (mut act, mut keys, mut send) = (None, vec![], false);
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
                // Enter sends, but in a list, quote or code block is its next line (twice ends
                // it); Shift-Enter is always a new line.
                if i.consume_key(M::SHIFT, Key::Enter) {
                    keys.push(Key::Enter);
                } else if i.consume_key(M::NONE, Key::Enter) {
                    match listed || on(&A::Quote) || on(&A::CodeBlock) {
                        true => keys.push(Key::Enter),
                        false => send = true,
                    }
                }
            });
        }
        let pad = left - ui.spacing().item_spacing.x;
        ui.horizontal(|ui| {
            // (The icons, which are inset in their buttons, start where the text does.)
            ui.add_space(pad + SPACE_1X);
            ui.spacing_mut().item_spacing.x = SPACE_1X;
            for (icon, hint, format, _) in &FORMATS {
                // (Depth is a list's.)
                if matches!(format, A::Indent | A::Unindent) && !listed {
                    continue;
                }
                let icon = self.icon(ui.ctx(), icon);
                let able = states.get(format) != Some(&ActionState::Disabled);
                let button = ui.add_enabled_ui(able, |ui| tool(ui, icon, tr(hint), on(format)));
                if button.inner.clicked() {
                    act = Some(format.clone());
                }
            }
        });
        // (After any of these the field's cursor is put where the model's has gone.)
        let mut moved = !keys.is_empty() || self.rich.refocus > 0;
        self.rich.refocus = match self.link_modal(ui.ctx()) {
            true => 3,
            false => self.rich.refocus.saturating_sub(1),
        };
        if let Some(format) = &act {
            self.rich.toggle(format);
            moved |= self.rich.link.is_none();
        }
        for key in keys {
            let _ = match key {
                egui::Key::Backspace => self.rich.model.backspace(),
                egui::Key::Delete => self.rich.model.delete(),
                _ => self.rich.model.enter(),
            };
        }
        if moved {
            self.rich.place(ui.ctx(), input);
            ui.memory_mut(|m| m.request_focus(input));
        }
        let doc = self.rich.doc();
        let old: Vec<char> = doc.chars.iter().map(|c| c.0).collect();
        let before: String = old.iter().collect();
        let mut text = before.clone();
        let colour = ui.visuals().text_color();
        let mut layouter = |ui: &egui::Ui, now: &dyn egui::TextBuffer, wrap: f32| {
            let job = match now.as_str() == before {
                true => job(&doc, wrap, colour),
                false => job(&patched(&doc, now.as_str()), wrap, colour),
            };
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let mut toggle = false;
        let out = ui
            .horizontal(|ui| {
                ui.add_space(pad);
                let buttons = SPACE_7X + SPACE_8X + 3.0 * ui.spacing().item_spacing.x;
                let out = TextEdit::multiline(&mut text)
                    .id(input)
                    .desired_rows(1)
                    .desired_width(ui.available_width() - buttons)
                    .hint_text(tr("Message…"))
                    .frame(egui::Frame::NONE.inner_margin(FIELD))
                    .min_size(Vec2::new(0.0, SPACE_8X))
                    .vertical_align(Align::Center)
                    .interactive(self.selected.is_some())
                    .layouter(&mut layouter)
                    .show(ui);
                if std::mem::take(&mut self.focus_composer) {
                    out.response.request_focus();
                }
                toggle = self.rich_button(ui);
                ui.add_enabled_ui(!before.trim().is_empty(), |ui| {
                    send |= self.icon_button(ui, "send").clicked();
                });
                out
            })
            .inner;
        let now: Vec<char> = text.chars().collect();
        // Bullets, numbers and the line beside a quote: beside the lines they are of.
        let (galley, origin) = (&out.galley, out.galley_pos.to_vec2());
        let starts = now.iter().enumerate().filter(|c| *c.1 == '\n');
        let starts: Vec<usize> = [0].into_iter().chain(starts.map(|c| c.0 + 1)).collect();
        let row = |n: usize| {
            starts
                .get(n)
                .map(|s| galley.pos_from_cursor(CCursor::new(*s)))
        };
        for (n, block) in doc.lines.iter().enumerate() {
            let Some(at) = row(n) else { break };
            if let Some(marker) = &block.marker {
                ui.painter().text(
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
                ui.painter()
                    .rect_filled(bar.translate(origin), 1.0, c(TEXT_SECONDARY));
            }
        }
        let caret = out
            .cursor_range
            .map(|r| (r.secondary.index.0, r.primary.index.0));
        if text != before {
            let at = caret.map_or(now.len(), |c| c.0.max(c.1));
            self.rich.edit(&old, &now, at);
            // (The model may have made something else of it: Enter out of a list.)
            self.rich.place(ui.ctx(), input);
            ui.ctx().request_repaint();
        } else if let Some((from, to)) = caret {
            // Where the cursor (or selection) is, for the model's next edit or format.
            let (from, to) = (units(&now, from), units(&now, to));
            self.rich.model.select(from.into(), to.into());
        }
        if toggle {
            self.toggle_rich();
        } else if send && !text.trim().is_empty() {
            // (Its HTML is what is sent, after the Markdown that is its plain body: backend.rs's
            // `text_content` parts them.)
            let model = &self.rich.model;
            let (plain, html) = (
                model.get_content_as_message_markdown(),
                model.get_content_as_message_html(),
            );
            self.draft = format!("{plain}\0{html}");
            self.rich = Rich::default();
            self.send_draft();
        }
        true
    }

    /// The button beside the composer's input that turns rich text on and off: whether it was
    /// pressed.
    pub(crate) fn rich_button(&mut self, ui: &mut egui::Ui) -> bool {
        let icon = self.icon(ui.ctx(), "text-formatting");
        tool(ui, icon, tr("Rich text composer"), self.layout.rich).clicked()
    }

    /// Asking for a link's address (and its text, with nothing selected to be it): true once
    /// the model has been changed.
    fn link_modal(&mut self, ctx: &egui::Context) -> bool {
        let Some((mut url, mut text, with_text, editing)) = self.rich.link.take() else {
            return false;
        };
        let (mut save, mut remove, mut cancel) = (false, false, false);
        let resp = dialog(egui::Id::unique("rich link"), ctx).show(ctx, |ui| {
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
            let first = match with_text {
                true => Some(field(ui, tr("Text"), &mut text, "")),
                false => None,
            };
            let address = field(ui, tr("Address"), &mut url, "https://");
            if unclaimed(ctx) {
                first.unwrap_or(address).request_focus();
            }
            buttons(ui, |ui| {
                save |= ui.add(action(tr("Save"), Act::Primary)).clicked();
                cancel = ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
                remove = editing
                    && ui
                        .add(action(tr("Remove"), Act::DestructiveSecondary))
                        .clicked();
            });
        });
        let model = &mut self.rich.model;
        if save && !url.trim().is_empty() {
            let (url, label) = (url.trim(), if text.is_empty() { &url } else { &text });
            let _ = match with_text {
                true => model.set_link_with_text(url.into(), label.as_str().into(), vec![]),
                false => model.set_link(url.into(), vec![]),
            };
        } else if remove {
            model.remove_links();
        } else if !cancel && !resp.should_close() {
            self.rich.link = Some((url, text, with_text, editing));
            return false;
        }
        true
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
        let id = egui::Id::unique("format bar");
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
        let Some((from, to, at)) = now else {
            ui.data_mut(|d| d.remove::<At>(id));
            return;
        };
        let mut picked = None;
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
                            for (icon, hint) in BAR {
                                let tex = self.icon(ui.ctx(), icon);
                                if tool(ui, tex, tr(hint), false).clicked() {
                                    picked = Some(icon);
                                }
                            }
                        });
                    });
            });
        let (mut from, mut to) = (from, to);
        if let Some(what) = picked {
            (self.draft, from, to) = marked_up(&self.draft, from, to, what);
            place(ui.ctx(), input, from, to);
            self.focus_composer = true;
        }
        ui.data_mut(|d| d.insert_temp::<At>(id, (from, to, at, bar.response.rect)));
    }

    /// The smoke hooks: `richtype:<text>` types at the cursor (_ a space), `richfmt:<icon>` is
    /// that toolbar button, `richkey:enter` a new line.
    pub(crate) fn rich_hook(&mut self, what: &str, arg: &str) {
        match what {
            "richtype" => drop(self.rich.model.replace_text(arg.replace('_', " ").into())),
            "richkey" => drop(self.rich.model.enter()),
            _ => {
                if let Some(format) = FORMATS.iter().find(|f| f.0 == arg) {
                    self.rich.toggle(&format.2);
                }
            }
        }
    }
}

#[test]
fn edits_and_formats_reach_the_model() {
    let mut rich = Rich::default();
    let text = |r: &Rich| r.doc().chars.iter().map(|c| c.0).collect::<String>();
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
    assert_eq!(marked_up("a b", 2, 3, "link"), ("a [b]()".into(), 6, 6));
    let quoted = ("x\n> one\n> two\ny".to_owned(), 2, 13);
    assert_eq!(marked_up("x\none\ntwo\ny", 3, 7, "quote"), quoted);
    assert_eq!(
        marked_up(&quoted.0, 5, 9, "quote"),
        ("x\none\ntwo\ny".into(), 2, 9)
    );
}
