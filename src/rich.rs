//! A spike: the composer as a rich text editor, on Element's (matrix-rich-text-editor's Rust
//! model, which holds the document and does the editing; this draws it and feeds it).
//!
//! egui's text field still does the typing, selection, clipboard and IME, over the model's plain
//! text: each frame what it changed is found (as one replaced stretch) and given to the model,
//! and the field is drawn in the styles of the model's HTML.
//!
//! ponytail: inline formats only (bold, italic, underline, strikethrough, code). Lists, quotes,
//! code blocks and links need blocks drawn and their markers kept out of the text's indices;
//! mentions and emoji completion are the plain composer's and are not here yet; what is sent is
//! the model's Markdown through the usual path (so underline is lost): send its HTML to keep all.

use super::*;
use widestring::Utf16String;
use wysiwyg::{ActionState, ComposerAction, ComposerModel};

#[derive(Clone, Copy, PartialEq, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
}

/// Text, each character with its style.
type Styled = Vec<(char, Style)>;

/// The model's HTML as styled text (a line break between paragraphs).
fn styled(html: &str) -> Styled {
    let (mut out, mut open, mut rest, mut paragraphs) = (Styled::new(), vec![], html, 0);
    while !rest.is_empty() {
        let style = open.last().copied().unwrap_or_default();
        let Some(tag) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            // (The model keeps a space at an edge as a no-break one, for HTML: a space here.)
            let text = rest[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&nbsp;", " ")
                .replace('\u{a0}', " ")
                .replace("&amp;", "&");
            out.extend(text.chars().map(|c| (c, style)));
            rest = &rest[end..];
            continue;
        };
        let (tag, after) = tag.split_once('>').unwrap_or((tag, ""));
        rest = after;
        let name = tag.trim_start_matches('/').split([' ', '/']).next();
        let mut inside = style;
        match name.unwrap_or_default() {
            "strong" | "b" => inside.bold = true,
            "em" | "i" => inside.italic = true,
            "u" => inside.underline = true,
            "del" | "s" => inside.strike = true,
            "code" => inside.code = true,
            "br" => out.push(('\n', style)),
            "p" if !tag.starts_with('/') => {
                if paragraphs > 0 {
                    out.push(('\n', style));
                }
                paragraphs += 1;
            }
            _ => {}
        }
        // (A format's own tag, which opens over the styles it is in, or closes back to them.)
        let format = matches!(
            name.unwrap_or_default(),
            "strong" | "b" | "em" | "i" | "u" | "del" | "s" | "code"
        );
        if format && tag.starts_with('/') {
            open.pop();
        } else if format {
            open.push(inside);
        }
    }
    out
}

/// `chars` as it will be once the field's text is `now`: what was typed takes the style of what
/// is before it. (For the frame an edit is made in, before the model has it.)
fn patched(chars: &Styled, now: &str) -> Styled {
    let new: Vec<char> = now.chars().collect();
    let (from, to, put) = changed(&chars.iter().map(|c| c.0).collect::<Vec<_>>(), &new);
    let style = chars[..from].last().map(|c| c.1).unwrap_or_default();
    let typed = put.iter().map(|c| (*c, style));
    [&chars[..from], &typed.collect::<Vec<_>>(), &chars[to..]].concat()
}

/// What turns `old` into `new`, as one stretch replaced: `old[from..to]` by the characters given.
fn changed<'a>(old: &[char], new: &'a [char]) -> (usize, usize, &'a [char]) {
    let same = |(a, b): &(&char, &char)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let (old_rest, new_rest) = (&old[head..], &new[head..]);
    let tail = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(same)
        .count();
    (head, old.len() - tail, &new_rest[..new_rest.len() - tail])
}

/// How far into `text` its `chars`th character is, in the UTF-16 units the model counts in.
fn units(text: &[char], chars: usize) -> usize {
    text[..chars.min(text.len())]
        .iter()
        .map(|c| c.len_utf16())
        .sum()
}

fn job(chars: &Styled, wrap: f32, colour: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for run in chars.chunk_by(|a, b| a.1 == b.1) {
        let style = run[0].1;
        let line = Stroke::new(1.0, colour);
        let mut f = TextFormat {
            font_id: FontId::proportional(crate::timeline::BODY),
            color: colour,
            italics: style.italic,
            ..Default::default()
        };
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
        job.append(&run.iter().map(|c| c.0).collect::<String>(), 0.0, f);
    }
    job
}

/// The formats: the toolbar's label and hint for each, and the key that (with Cmd) toggles it.
const FORMATS: [(&str, &str, ComposerAction, egui::Key); 5] = [
    ("B", "Bold", ComposerAction::Bold, egui::Key::B),
    ("I", "Italic", ComposerAction::Italic, egui::Key::I),
    ("U", "Underline", ComposerAction::Underline, egui::Key::U),
    (
        "S",
        "Strikethrough",
        ComposerAction::StrikeThrough,
        egui::Key::D,
    ),
    ("<>", "Code", ComposerAction::InlineCode, egui::Key::E),
];

/// The rich composer's document.
#[derive(Default)]
pub(crate) struct Rich(ComposerModel<Utf16String>);

impl Rich {
    fn text(&self) -> Styled {
        styled(&self.0.get_content_as_html().to_string())
    }

    /// The field's text went from `before` to `now`: the same in the model.
    pub(crate) fn edit(&mut self, before: &str, now: &str) {
        let (old, new): (Vec<char>, Vec<char>) = (before.chars().collect(), now.chars().collect());
        let (from, to, put) = changed(&old, &new);
        let (from, to) = (units(&old, from), units(&old, to));
        if put.is_empty() {
            self.0.delete_in(from, to);
            return;
        }
        self.0.select(from.into(), to.into());
        // (A line break is the model's to make: a new paragraph.)
        for (n, line) in put.iter().collect::<String>().split('\n').enumerate() {
            if n > 0 {
                self.0.enter();
            }
            if !line.is_empty() {
                self.0.replace_text(line.into());
            }
        }
    }

    pub(crate) fn toggle(&mut self, format: &ComposerAction) {
        match format {
            ComposerAction::Bold => self.0.bold(),
            ComposerAction::Italic => self.0.italic(),
            ComposerAction::Underline => self.0.underline(),
            ComposerAction::StrikeThrough => self.0.strike_through(),
            _ => self.0.inline_code(),
        };
    }
}

impl Maser {
    /// The composer's row as a rich text editor, where the setting asks for one (false where
    /// not): a bar of formats over the input. `left` is where the timeline's message bodies
    /// start.
    pub(crate) fn rich_row(&mut self, ui: &mut egui::Ui, left: f32) -> bool {
        if !self.layout.rich {
            return false;
        }
        let input = egui::Id::unique("rich input");
        let focused = ui.memory(|m| m.has_focus(input));
        let mut toggled = None;
        if focused {
            ui.input_mut(|i| {
                for (.., format, key) in &FORMATS {
                    if i.consume_key(egui::Modifiers::COMMAND, *key) {
                        toggled = Some(format.clone());
                    }
                }
            });
        }
        // Enter sends; Shift-Enter is a new paragraph.
        let enter = focused
            && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(i.modifiers, egui::Key::Enter));
        ui.horizontal(|ui| {
            ui.add_space(left - SPACE_2X - ui.spacing().item_spacing.x);
            for (label, hint, format, _) in &FORMATS {
                let on = self.rich.0.action_states().get(format) == Some(&ActionState::Reversed);
                let label = RichText::new(*label).size(FONT_SIZE_BODY_SM);
                let button = egui::Button::new(label)
                    .selected(on)
                    .frame(on)
                    .min_size(Vec2::splat(SPACE_6X));
                if ui.add(button).on_hover_text(tr(hint)).clicked() {
                    toggled = Some(format.clone());
                }
            }
        });
        if let Some(format) = &toggled {
            self.rich.toggle(format);
            ui.memory_mut(|m| m.request_focus(input));
        }
        let chars = self.rich.text();
        let before: String = chars.iter().map(|c| c.0).collect();
        let mut text = before.clone();
        let colour = ui.visuals().text_color();
        let mut layouter = |ui: &egui::Ui, now: &dyn egui::TextBuffer, wrap: f32| {
            let job = job(&patched(&chars, now.as_str()), wrap, colour);
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let mut send = enter;
        let cursor = ui
            .horizontal(|ui| {
                ui.add_space(left - SPACE_2X - ui.spacing().item_spacing.x);
                let out = TextEdit::multiline(&mut text)
                    .id(input)
                    .desired_rows(1)
                    .desired_width(ui.available_width() - SPACE_12X)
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
                ui.add_enabled_ui(!before.trim().is_empty(), |ui| {
                    send |= self.icon_button(ui, "send").clicked();
                });
                out.cursor_range
            })
            .inner;
        if text != before {
            self.rich.edit(&before, &text);
        }
        // Where the cursor (or selection) is, for the model's next edit or format.
        if let Some(range) = cursor {
            let now: Vec<char> = text.chars().collect();
            let (a, b) = (range.primary.index.0, range.secondary.index.0);
            let (from, to) = (units(&now, a.min(b)), units(&now, a.max(b)));
            self.rich.0.select(from.into(), to.into());
        }
        if send && !text.trim().is_empty() {
            self.draft = self.rich.0.get_content_as_message_markdown().to_string();
            self.rich = Rich::default();
            self.send_draft();
        }
        true
    }

    /// Type `text` at the cursor, as the keyboard would: for tests.
    pub(crate) fn rich_type(&mut self, text: &str) {
        self.rich.0.replace_text(text.into());
    }
}

#[test]
fn edits_and_formats_reach_the_model() {
    let mut rich = Rich::default();
    let text = |r: &Rich| r.text().iter().map(|c| c.0).collect::<String>();
    rich.edit("", "plain ");
    rich.toggle(&ComposerAction::Bold);
    rich.edit("plain ", "plain bold");
    rich.toggle(&ComposerAction::Bold);
    rich.edit("plain bold", "plain bold\n🎉 & <done>");
    assert_eq!(text(&rich), "plain bold\n🎉 & <done>");
    let html = rich.0.get_content_as_html().to_string();
    assert!(html.contains("plain <strong>bold</strong>"), "{html}");
    // Bold over "plain": by selection, as the field reports it.
    rich.0.select(0.into(), 5.into());
    rich.toggle(&ComposerAction::Italic);
    let styles = rich.text();
    assert!(styles[0].1.italic && !styles[6].1.italic && styles[6].1.bold);
    // Taking out the emoji (two UTF-16 units) leaves the rest.
    rich.edit("plain bold\n🎉 & <done>", "plain bold\n & <done>");
    assert_eq!(text(&rich), "plain bold\n & <done>");
    // (The model's own plain text ends each paragraph with a line break, and keeps its spaces.)
    let plain = rich.0.get_content_as_plain_text().to_string();
    assert_eq!(text(&rich), plain.trim_end().replace('\u{a0}', " "));
}
