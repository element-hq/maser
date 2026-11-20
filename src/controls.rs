//! Compound's dialogs and form controls, drawn as compound-web's stylesheets have them (Glass,
//! Button, Form/Controls/{Radio,Checkbox,Toggle,Text}, Search, Nav) from its tokens (cpd.rs).
//! Where a size here is a bare number, it is one in Compound's CSS too.

use super::*;
use egui::{StrokeKind, Ui};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// The keyboard was the last thing used (not the pointer): CSS's `:focus-visible`, which is when
/// a control that has the keyboard is ringed.
static KEYS: AtomicBool = AtomicBool::new(false);

/// Once a frame: which of the keyboard and the pointer was used last.
pub(crate) fn track_keys(ctx: &egui::Context) {
    ctx.input(|i| {
        if i.pointer.any_pressed() {
            KEYS.store(false, Relaxed);
        } else if i
            .events
            .iter()
            .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        {
            KEYS.store(true, Relaxed);
        }
    });
}

/// The widget (by its id's value) that drew its own focus ring this frame: `focus_ring` leaves it
/// alone.
static RINGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Compound's focus ring (`outline: 2px solid border-focused; outline-offset: 1px`).
fn outline(painter: &egui::Painter, rect: Rect, radius: f32) {
    painter.rect_stroke(
        rect.expand(1.0),
        radius + 1.0,
        Stroke::new(BORDER_WIDTH_2, c(BORDER_FOCUSED)),
        StrokeKind::Outside,
    );
}

/// The ring around a control here that has the keyboard: around its box (not its label too).
fn ring(ui: &Ui, r: &egui::Response, rect: Rect, radius: f32) {
    if r.has_focus() {
        RINGED.store(r.id.value(), Relaxed);
        if KEYS.load(Relaxed) {
            outline(ui.painter(), rect, radius);
        }
    }
}

/// At the end of a frame: the ring around whatever else has the keyboard (a row, an icon, a
/// button of egui's), so that where Tab has got to can always be seen. Text fields mark it
/// themselves.
pub(crate) fn focus_ring(ctx: &egui::Context) {
    let ringed = RINGED.swap(0, Relaxed);
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    // MASER_FOCUS: where the keyboard goes, as it moves (for checking the Tab order).
    if std::env::var_os("MASER_FOCUS").is_some() {
        let was = egui::Id::unique("focus was");
        if ctx.data(|d| d.get_temp::<egui::Id>(was)) != Some(id) {
            ctx.data_mut(|d| d.insert_temp(was, id));
            let rect = ctx.read_response(id).map(|r| r.rect);
            eprintln!("focus: {rect:?}");
        }
    }
    if !KEYS.load(Relaxed) || id.value() == ringed || TextEdit::load_state(ctx, id).is_some() {
        return;
    }
    if let Some(r) = ctx.read_response(id) {
        // (What can be seen of it: nothing, if it has scrolled out of view.)
        let rect = r.interact_rect;
        if rect.width() > 1.0 && rect.height() > 1.0 {
            let radius = (rect.height() / 2.0).min(RADIUS as f32);
            let round = (rect.width() - rect.height()).abs() < 1.0;
            let radius = if round { rect.height() / 2.0 } else { radius };
            outline(&ctx.layer_painter(r.layer_id), rect, radius);
        }
    }
}

/// The shadow Compound's controls lift with under the pointer (`0 1.2px 2.4px rgb(0 0 0 / 15%)`).
fn lift(ui: &Ui, rect: Rect, radius: f32) {
    let shadow = egui::Shadow {
        offset: [0, 1],
        blur: 2,
        spread: 0,
        color: Color32::from_black_alpha(38),
    };
    ui.painter().add(shadow.as_shape(rect, radius));
}

/// Body text at Compound's regular line height.
fn body(text: &str, size: f32, color: Tok) -> RichText {
    RichText::new(text)
        .size(size)
        .color(c(color))
        .line_height(Some(size * FONT_LINE_HEIGHT_REGULAR))
}

thread_local! { static MARKED: std::cell::RefCell<Vec<String>> = Default::default(); }

/// The (lower case) words that labels drawn from here on mark where they have them: what a
/// search is for. None, to stop.
pub(crate) fn mark(words: &[String]) {
    MARKED.with(|m| *m.borrow_mut() = words.to_vec());
}

/// Body text as `body` has it, with any of the words being searched for marked.
pub(crate) fn marked(text: &str, size: f32, color: Tok) -> LayoutJob {
    let format = |hit| TextFormat {
        font_id: FontId::proportional(size),
        color: c(color),
        line_height: Some(size * FONT_LINE_HEIGHT_REGULAR),
        background: if hit {
            c(BG_BADGE_ACCENT)
        } else {
            Color32::TRANSPARENT
        },
        ..Default::default()
    };
    let (lower, mut hit) = (text.to_lowercase(), vec![false; text.len()]);
    // ponytail: text whose lower case is another length (rare) is not marked; map the indices
    // back if a language needs it.
    if lower.len() == text.len() {
        MARKED.with(|m| {
            for word in m.borrow().iter() {
                for (at, _) in lower.match_indices(word.as_str()) {
                    hit[at..at + word.len()].fill(true);
                }
            }
        });
    }
    let (mut job, mut from) = (LayoutJob::default(), 0);
    while from < text.len() {
        let to = (from..text.len()).find(|i| hit[*i] != hit[from]);
        let to = to.unwrap_or(text.len());
        job.append(
            text.get(from..to).unwrap_or_default(),
            0.0,
            format(hit[from]),
        );
        from = to;
    }
    job
}

/// Dialog widths: confirmations, forms, and things to read.
pub(crate) const NARROW: f32 = 320.0;
pub(crate) const MEDIUM: f32 = 440.0;
pub(crate) const WIDE: f32 = 560.0;
/// The padding inside a form's text field (Text.module.css).
pub(crate) const INPUT: egui::Margin = egui::Margin::symmetric(SPACE_4X as i8, SPACE_3X as i8);

/// A modal dialog on Compound's Glass: a translucent rim (which blurs what is behind it) around
/// the dialog's own surface.
pub(crate) struct Glass {
    id: egui::Id,
    area: Option<egui::Area>,
}

pub(crate) fn dialog(id: egui::Id, _ctx: &egui::Context) -> Glass {
    Glass { id, area: None }
}

impl Glass {
    pub(crate) fn area(mut self, area: egui::Area) -> Self {
        self.area = Some(area);
        self
    }

    pub(crate) fn show<T>(
        self,
        ctx: &egui::Context,
        content: impl FnOnce(&mut Ui) -> T,
    ) -> egui::ModalResponse<T> {
        // Glass.module.css: a 9x radius, 3x of rim (alpha-gray-400, with a hairline of the same
        // inside its edge) and a 6x radius on the child.
        let rim = c(ALPHA_GRAY_400);
        let mut modal = egui::Modal::new(self.id).frame(
            egui::Frame::new()
                .fill(rim)
                .stroke(Stroke::new(BORDER_WIDTH_1, rim))
                .corner_radius(SPACE_9X)
                .inner_margin(SPACE_3X - BORDER_WIDTH_1),
        );
        if let Some(area) = self.area {
            modal = modal.area(area);
        }
        modal.show(ctx, |ui| {
            // What is behind the glass, blurred: under the rim's own fill (the frame's, painted
            // where it began, which is after this).
            let behind = ui.painter().add(egui::Shape::Noop);
            let inner = egui::Frame::new()
                .fill(c(BG_CANVAS))
                .corner_radius(SPACE_6X)
                .inner_margin(SPACE_6X)
                .show(ui, |ui| {
                    form_style(ui);
                    content(ui)
                });
            let glass = inner.response.rect.expand(SPACE_3X);
            ui.painter()
                .set(behind, crate::blur::backdrop(glass, SPACE_9X));
            inner.inner
        })
    }
}

/// A dialog's text is Compound's body-md, and its fields are Text.module.css's: a hairline on the
/// canvas, darker under the pointer, and the focus colour two wide with the keyboard.
fn form_style(ui: &mut Ui) {
    let s = ui.style_mut();
    use egui::TextStyle as T;
    for (style, size) in [
        (T::Body, FONT_SIZE_BODY_MD),
        (T::Button, FONT_SIZE_BODY_MD),
        (T::Small, FONT_SIZE_BODY_SM),
    ] {
        s.text_styles.insert(style, FontId::proportional(size));
    }
    let v = &mut s.visuals;
    v.extreme_bg_color = c(BG_CANVAS);
    v.widgets.inactive.bg_stroke = Stroke::new(BORDER_WIDTH_1, c(BORDER_INTERACTIVE_PRIMARY));
    v.widgets.hovered.bg_stroke = Stroke::new(BORDER_WIDTH_1, c(BORDER_INTERACTIVE_HOVERED));
    v.selection.stroke = Stroke::new(BORDER_WIDTH_2, c(BORDER_FOCUSED));
}

/// A dialog's actions: along the bottom, from the right, the one the dialog is for outermost
/// (so add that first).
pub(crate) fn buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(SPACE_6X);
    // (A row as tall as its buttons: `with_layout` would take all the height the dialog has ever
    // had, and so keep it once what was above the buttons has gone.)
    let row = Vec2::new(ui.available_width(), SPACE_9X);
    ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = SPACE_3X;
        add(ui)
    })
    .inner
}

/// What a button does: the thing the dialog is for, anything else, or something that cannot be
/// undone.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Act {
    Primary,
    Secondary,
    Destructive,
    /// Cannot be undone, but is not what its place is for: red on the canvas, not filled.
    DestructiveSecondary,
}

/// A Compound button (Button.module.css at its `md` size: a 36 px pill, semibold):
/// `ui.add(action("Save", Act::Primary))`. Buttons inline in panels and menus are plain
/// `ui.button`s, which the style keeps smaller.
pub(crate) struct Action(String, Act, bool, Option<Vec2>);

pub(crate) fn action(text: impl Into<String>, kind: Act) -> Action {
    Action(text.into(), kind, false, None)
}

impl Action {
    /// At Compound's `sm` size (32 px), for a button in a row of other things.
    pub(crate) fn small(mut self) -> Self {
        self.2 = true;
        self
    }

    /// Of this size, whatever its text takes (two of a width, side by side).
    pub(crate) fn sized(mut self, size: Vec2) -> Self {
        self.3 = Some(size);
        self
    }
}

impl egui::Widget for Action {
    fn ui(self, ui: &mut Ui) -> egui::Response {
        let Action(text, kind, small, sized) = self;
        let on = ui.is_enabled();
        let ink = match (on, kind) {
            (false, _) => TEXT_DISABLED,
            (_, Act::Secondary) => TEXT_PRIMARY,
            (_, Act::DestructiveSecondary) => TEXT_CRITICAL_PRIMARY,
            _ => TEXT_ON_SOLID_PRIMARY,
        };
        let galley = egui::WidgetText::from(bold(&text).size(FONT_SIZE_BODY_MD).color(c(ink)))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Button,
            );
        let size = sized.unwrap_or(match small {
            true => Vec2::new(galley.size().x + 2.0 * SPACE_4X, SPACE_8X),
            false => Vec2::new(galley.size().x + 2.0 * SPACE_5X, SPACE_9X),
        });
        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, &text));
        let (over, down) = (r.hovered(), r.is_pointer_button_down_on());
        let (fill, edge) = match (kind, on) {
            (Act::Secondary | Act::DestructiveSecondary, false) => {
                (BG_SUBTLE_SECONDARY, Some(BORDER_INTERACTIVE_SECONDARY))
            }
            (Act::DestructiveSecondary, _) if over || down => {
                (BG_CRITICAL_SUBTLE_HOVERED, Some(BORDER_CRITICAL_HOVERED))
            }
            (Act::DestructiveSecondary, _) => (BG_CANVAS_DEFAULT, Some(BORDER_CRITICAL_SUBTLE)),
            (Act::Secondary, _) if down => (BG_SUBTLE_PRIMARY, Some(BORDER_INTERACTIVE_HOVERED)),
            (Act::Secondary, _) if over => (BG_SUBTLE_SECONDARY, Some(BORDER_INTERACTIVE_HOVERED)),
            (Act::Secondary, _) => (BG_CANVAS_DEFAULT, Some(BORDER_INTERACTIVE_SECONDARY)),
            (_, false) => (BG_SUBTLE_PRIMARY, None),
            (Act::Primary, _) if down => (BG_ACTION_PRIMARY_PRESSED, None),
            (Act::Primary, _) if over => (BG_ACTION_PRIMARY_HOVERED, None),
            (Act::Primary, _) => (BG_ACTION_PRIMARY_REST, None),
            (Act::Destructive, _) if down => (RED_1100, None),
            (Act::Destructive, _) if over => (BG_CRITICAL_HOVERED, None),
            (Act::Destructive, _) => (BG_CRITICAL_PRIMARY, None),
        };
        let radius = rect.height() / 2.0;
        ui.painter().rect_filled(rect, radius, c(fill));
        if let Some(edge) = edge {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(BORDER_WIDTH_1, c(edge)),
                StrokeKind::Inside,
            );
        }
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            Color32::PLACEHOLDER,
        );
        ring(ui, &r, rect, radius);
        r
    }
}

/// The fill, border and mark of a radio button or checkbox (their stylesheets agree).
fn box_colours(on: bool, over: bool, enabled: bool) -> (Option<Tok>, Tok, Option<Tok>) {
    match (enabled, on, over) {
        (false, true, _) => (
            Some(BG_ACTION_PRIMARY_DISABLED),
            BG_ACTION_PRIMARY_DISABLED,
            Some(ICON_ON_SOLID_PRIMARY),
        ),
        (false, false, _) => (Some(BG_CANVAS_DISABLED), BORDER_DISABLED, None),
        (_, true, true) => (
            Some(BG_ACCENT_HOVERED),
            BG_ACCENT_HOVERED,
            Some(ICON_ON_SOLID_PRIMARY),
        ),
        (_, true, false) => (
            Some(BG_ACCENT_REST),
            BG_ACCENT_REST,
            Some(ICON_ON_SOLID_PRIMARY),
        ),
        (_, false, true) => (None, BG_ACCENT_HOVERED, Some(ICON_QUATERNARY)),
        (_, false, false) => (None, BORDER_INTERACTIVE_PRIMARY, None),
    }
}

/// Compound's inline field: a control of `size`, 3x, then its label (and under that, any help),
/// all of it the control to the pointer. `paint` draws the control in its rect, given whether the
/// pointer is over the field.
fn inline(
    ui: &mut Ui,
    role: egui::Role,
    on: bool,
    label: &str,
    help: &str,
    size: Vec2,
    paint: impl FnOnce(&Ui, Rect, bool),
) -> egui::Response {
    let enabled = ui.is_enabled();
    let wrap = (ui.available_width() - size.x - SPACE_3X).max(SPACE_20X);
    let ink = if enabled { TEXT_PRIMARY } else { TEXT_DISABLED };
    let galley = |text: &str, size: f32, tok: Tok| {
        egui::WidgetText::from(marked(text, size, tok)).into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            wrap,
            egui::TextStyle::Body,
        )
    };
    let name = galley(label, FONT_SIZE_BODY_MD, ink);
    let help = (!help.is_empty()).then(|| {
        let tok = if enabled {
            TEXT_SECONDARY
        } else {
            TEXT_DISABLED
        };
        galley(help, FONT_SIZE_BODY_SM, tok)
    });
    let line = FONT_SIZE_BODY_MD * FONT_LINE_HEIGHT_REGULAR;
    let text = Vec2::new(
        name.size().x.max(help.as_ref().map_or(0.0, |h| h.size().x)),
        name.size().y.max(line) + help.as_ref().map_or(0.0, |h| SPACE_1X + h.size().y),
    );
    let (rect, r) = ui.allocate_exact_size(
        Vec2::new(size.x + SPACE_3X + text.x, text.y.max(size.y)),
        Sense::click(),
    );
    r.widget_info(|| egui::WidgetInfo::selected(role, enabled, on, label));
    // (The control is as tall as the label's first line, and in the middle of it.)
    let at = Rect::from_min_size(
        pos2(rect.left(), rect.top() + ((line - size.y) / 2.0).round()),
        size,
    );
    paint(ui, at, r.hovered() && enabled);
    ring(ui, &r, at, size.y / 2.0);
    let x = at.right() + SPACE_3X;
    let below = rect.top() + name.size().y.max(line) + SPACE_1X;
    ui.painter()
        .galley(pos2(x, rect.top()), name, Color32::PLACEHOLDER);
    if let Some(help) = help {
        ui.painter()
            .galley(pos2(x, below), help, Color32::PLACEHOLDER);
    }
    r
}

/// A Compound radio button: `value` becomes `this` when it is chosen.
pub(crate) fn radio<T: PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    this: T,
    label: &str,
) -> egui::Response {
    let on = *value == this;
    let enabled = ui.is_enabled();
    let r = inline(
        ui,
        egui::Role::RadioButton,
        on,
        label,
        "",
        Vec2::splat(20.0),
        |ui, at, over| {
            let (fill, edge, dot) = box_colours(on, over, enabled);
            if over && !on {
                lift(ui, at, 10.0);
            }
            let p = ui.painter();
            if let Some(fill) = fill {
                p.circle_filled(at.center(), 10.0, c(fill));
            }
            p.circle_stroke(at.center(), 9.5, Stroke::new(BORDER_WIDTH_1, c(edge)));
            if let Some(dot) = dot {
                p.circle_filled(at.center(), 3.0, c(dot));
            }
        },
    );
    if r.clicked() && !on {
        *value = this;
    }
    r
}

/// A Compound checkbox's box (20 px), ticked or not.
pub(crate) fn tick_box(ui: &Ui, at: Rect, on: bool, over: bool, enabled: bool) {
    let (fill, edge, mark) = box_colours(on, over, enabled);
    if over && !on {
        lift(ui, at, 4.0);
    }
    let p = ui.painter();
    if let Some(fill) = fill {
        p.rect_filled(at, 4.0, c(fill));
    }
    p.rect_stroke(
        at,
        4.0,
        Stroke::new(BORDER_WIDTH_1, c(edge)),
        StrokeKind::Inside,
    );
    if let Some(mark) = mark {
        // (Compound's check icon, as it sits in a 20 px box.)
        let o = at.min.to_vec2();
        let tick = [pos2(5.5, 10.4), pos2(8.6, 13.5), pos2(14.6, 7.0)];
        p.line(
            tick.iter().map(|p| *p + o).collect(),
            Stroke::new(1.7, c(mark)),
        );
    }
}

/// A Compound checkbox.
pub(crate) fn checkbox(ui: &mut Ui, value: &mut bool, label: &str) -> egui::Response {
    let (on, enabled) = (*value, ui.is_enabled());
    let r = inline(
        ui,
        egui::Role::CheckBox,
        on,
        label,
        "",
        Vec2::splat(20.0),
        |ui, at, over| tick_box(ui, at, on, over, enabled),
    );
    if r.clicked() {
        *value = !on;
    }
    r
}

/// A Compound settings toggle: the switch, what it is for, and (if not empty) a line of help.
pub(crate) fn toggle(ui: &mut Ui, value: &mut bool, label: &str, help: &str) -> egui::Response {
    let (on, enabled) = (*value, ui.is_enabled());
    let size = Vec2::new(36.0, 20.0);
    let r = inline(
        ui,
        egui::Role::Switch,
        on,
        label,
        help,
        size,
        |ui, at, over| {
            let (fill, dot) = match (enabled, on) {
                (false, true) => (BG_ACTION_PRIMARY_DISABLED, ICON_ON_SOLID_PRIMARY),
                (false, false) => (BG_CANVAS_DISABLED, BG_ACTION_PRIMARY_DISABLED),
                (_, true) if over => (BG_ACCENT_HOVERED, ICON_ON_SOLID_PRIMARY),
                (_, true) => (BG_ACCENT_REST, ICON_ON_SOLID_PRIMARY),
                (_, false) => (BG_CANVAS_DEFAULT, ICON_SECONDARY),
            };
            let edge = match (enabled, on) {
                (false, false) => BORDER_DISABLED,
                (true, false) if over => BORDER_INTERACTIVE_HOVERED,
                (true, false) => BORDER_INTERACTIVE_PRIMARY,
                _ => fill,
            };
            if over && !on {
                lift(ui, at, 10.0);
            }
            let p = ui.painter();
            p.rect_filled(at, 10.0, c(fill));
            p.rect_stroke(
                at,
                10.0,
                Stroke::new(BORDER_WIDTH_1, c(edge)),
                StrokeKind::Inside,
            );
            // (The knob crosses in 0.2 s.)
            let id = ui.scope_id().with(("knob", label));
            let t = ui.ctx().animate_bool_with_time(id, on, 0.2);
            p.circle_filled(
                pos2(at.left() + 10.0 + 16.0 * t, at.center().y),
                8.0,
                c(dot),
            );
        },
    );
    if r.clicked() {
        *value = !on;
    }
    r
}

/// A field's label over it, as Compound's `Field` has them (body-md, 1x apart).
pub(crate) fn field_label(ui: &mut Ui, text: &str) {
    ui.label(marked(text, FONT_SIZE_BODY_MD, TEXT_PRIMARY));
}

/// A line of help under a field or a group of settings (body-sm, secondary).
pub(crate) fn help(ui: &mut Ui, text: &str) {
    ui.label(marked(text, FONT_SIZE_BODY_SM, TEXT_SECONDARY));
}

/// Compound's search field (Search.module.css): a 36 px pill with the search icon, its border
/// the text's colour while it has the keyboard.
pub(crate) fn search(
    ui: &mut Ui,
    id: egui::Id,
    icon: egui::TextureId,
    text: &mut String,
    hint: &str,
) -> egui::Response {
    let focused = ui.memory(|m| m.has_focus(id));
    let mut frame = egui::Frame::new()
        .corner_radius(SPACE_9X / 2.0)
        .inner_margin(egui::Margin::symmetric(
            (SPACE_3X - BORDER_WIDTH_1) as i8,
            0,
        ))
        .stroke(Stroke::new(BORDER_WIDTH_1, Color32::TRANSPARENT))
        .begin(ui);
    let r = {
        let ui = &mut frame.content_ui;
        ui.set_height(SPACE_9X - 2.0 * BORDER_WIDTH_1);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_2X;
            let over = ui.rect_contains_pointer(ui.max_rect());
            let tint = if over { ICON_PRIMARY } else { ICON_SECONDARY };
            ui.add(egui::Image::new((icon, Vec2::splat(SPACE_5X))).tint(c(tint)));
            ui.add(
                TextEdit::singleline(text)
                    .id(id)
                    // (In the middle of the pill: a text field's text is at its top.)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 5)))
                    .hint_text(RichText::new(hint).color(c(TEXT_SECONDARY)))
                    .desired_width(f32::INFINITY),
            )
        })
        .inner
    };
    let over = ui.rect_contains_pointer(frame.content_ui.min_rect());
    frame.frame.stroke.color = c(match (focused, over) {
        (true, _) => TEXT_PRIMARY,
        (_, true) => BORDER_INTERACTIVE_HOVERED,
        _ => BORDER_INTERACTIVE_SECONDARY,
    });
    frame.end(ui);
    r
}

/// Compound's nav bar (Nav.module.css): tabs along a hairline, the current one (if any)
/// underlined. True when the choice changed.
pub(crate) fn tabs(ui: &mut Ui, names: &[&str], current: &mut Option<usize>) -> bool {
    let was = *current;
    let bar = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_3X;
            for (n, name) in names.iter().enumerate() {
                let here = was == Some(n);
                let galley = |ui: &Ui, tok: Tok| {
                    egui::WidgetText::from(body(name, FONT_SIZE_BODY_MD, tok)).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        egui::TextStyle::Body,
                    )
                };
                let size = galley(ui, TEXT_PRIMARY).size() + 2.0 * Vec2::new(SPACE_2X, SPACE_1X);
                let (tab, r) =
                    ui.allocate_exact_size(size + Vec2::new(0.0, 2.0 * SPACE_4X), Sense::click());
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, here, *name));
                let item = Rect::from_center_size(tab.center(), size);
                let (over, down) = (r.hovered(), r.is_pointer_button_down_on());
                if over || down {
                    let fill = if down {
                        BG_SUBTLE_PRIMARY
                    } else {
                        BG_SUBTLE_SECONDARY
                    };
                    ui.painter().rect_filled(item, size.y / 2.0, c(fill));
                }
                let ink = if here || over {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                };
                ui.painter().galley(
                    item.min + Vec2::new(SPACE_2X, SPACE_1X),
                    galley(ui, ink),
                    Color32::PLACEHOLDER,
                );
                ring(ui, &r, item, size.y / 2.0);
                if here {
                    let line = Rect::from_min_max(
                        pos2(tab.left(), tab.bottom() - BORDER_WIDTH_4),
                        tab.right_bottom(),
                    );
                    let radius = egui::CornerRadius {
                        nw: BORDER_WIDTH_4 as u8,
                        ne: BORDER_WIDTH_4 as u8,
                        sw: 0,
                        se: 0,
                    };
                    ui.painter()
                        .rect_filled(line, radius, c(BG_ACTION_PRIMARY_REST));
                }
                if r.clicked() {
                    *current = Some(n);
                }
            }
        })
        .response
        .rect;
    // The bar's own rule, across the width.
    let y = bar.bottom() + BORDER_WIDTH_1 / 2.0;
    ui.painter().hline(
        ui.max_rect().x_range(),
        y,
        Stroke::new(BORDER_WIDTH_1, c(GRAY_400)),
    );
    ui.add_space(BORDER_WIDTH_1);
    *current != was
}

/// The smoke hook's `gallery` step: the controls above as compound-web's "Form / Kitchen Sink"
/// story has them, to hold a screenshot against its playwright snapshot
/// (compound-web/playwright/visual.test.ts-snapshots/Form-Kitchen-Sink-*.png).
pub(crate) fn gallery(ctx: &egui::Context) {
    let id = egui::Id::unique("gallery");
    let Some(mut state) = ctx.data(|d| d.get_temp::<(String, bool, u8, bool)>(id)) else {
        return;
    };
    dialog(id, ctx).show(ctx, |ui| {
        ui.set_width(MEDIUM);
        ui.spacing_mut().item_spacing.y = SPACE_1X;
        let (name, remember, option, on) = &mut state;
        field_label(ui, "Username");
        ui.add(
            TextEdit::singleline(name)
                .margin(INPUT)
                .desired_width(f32::INFINITY),
        );
        help(ui, "Help message.");
        for disabled in [false, true] {
            ui.add_enabled_ui(!disabled, |ui| {
                ui.add_space(SPACE_4X);
                checkbox(ui, remember, "Remember me");
                ui.add_space(SPACE_4X);
                radio(ui, option, 1, "Option 1");
                ui.add_space(SPACE_4X);
                radio(ui, option, 2, "Option 2");
                ui.add_space(SPACE_4X);
                toggle(ui, on, "Toggle", "Help message.");
            });
        }
        buttons(ui, |ui| {
            ui.add(action("Submit", Act::Primary));
            ui.add(action(tr("Cancel"), Act::Secondary));
            ui.add(action("Delete", Act::Destructive));
            ui.add_enabled(false, action("Disabled", Act::Primary));
        });
    });
    ctx.data_mut(|d| d.insert_temp(id, state));
}

/// The menu key (Shift+F10, as on Windows and Linux): what a secondary click does, for whatever
/// has the keyboard.
pub(crate) fn menu_key(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10))
}

/// Where F6 lands in a part of the window (`part`): a widget of it drawn this frame. The first
/// to ask, unless a later one is `better`.
pub(crate) fn stop(ctx: &egui::Context, part: &'static str, id: egui::Id, better: bool) {
    let (key, frame) = (egui::Id::unique(("stop", part)), ctx.cumulative_frame_nr());
    let fresh = ctx
        .data(|d| d.get_temp::<(u64, egui::Id)>(key))
        .is_none_or(|(f, _)| f != frame);
    if fresh || better {
        ctx.data_mut(|d| d.insert_temp(key, (frame, id)));
    }
}

/// The widget `stop` was last given for `part`.
pub(crate) fn stop_of(ctx: &egui::Context, part: &'static str) -> Option<egui::Id> {
    let key = egui::Id::unique(("stop", part));
    ctx.data(|d| d.get_temp::<(u64, egui::Id)>(key))
        .map(|(_, id)| id)
}

/// Compound's menu (FloatingMenu.module.css, MenuItem.module.css): a 12 px card with a 1 px
/// border, and items that are rows across it (padding 2x by 4x, semibold body-md, primary text)
/// which fill on hover. For `Popup::style`.
pub(crate) fn menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.spacing.menu_margin = egui::Margin::symmetric(0, SPACE_3X as i8);
    style.spacing.menu_width = 200.0;
    style.spacing.button_padding = Vec2::new(SPACE_4X, SPACE_2X);
    style.spacing.item_spacing.y = SPACE_1X;
    let button = FontId::new(FONT_SIZE_BODY_MD, bold_family());
    style.text_styles.insert(egui::TextStyle::Button, button);
    let v = &mut style.visuals;
    v.menu_corner_radius = SPACE_3X.into();
    v.window_stroke = Stroke::new(BORDER_WIDTH_1, c(BORDER_INTERACTIVE_SECONDARY));
    for (w, fill) in [
        (&mut v.widgets.inactive, None),
        (&mut v.widgets.hovered, Some(BG_ACTION_SECONDARY_HOVERED)),
        (&mut v.widgets.active, Some(BG_ACTION_SECONDARY_PRESSED)),
        (&mut v.widgets.open, Some(BG_ACTION_SECONDARY_HOVERED)),
    ] {
        w.corner_radius = 0.0.into();
        w.expansion = 0.0;
        w.fg_stroke.color = c(TEXT_PRIMARY);
        if let Some(fill) = fill {
            w.weak_bg_fill = c(fill);
        }
    }
}

/// A menu is being opened from the keyboard by `opener`: the keyboard goes to the menu's first
/// item (`menu_focus`), and back to the opener when the menu is gone (`menu_closed`).
pub(crate) fn menu_from(ctx: &egui::Context, opener: egui::Id) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("menu from"), (opener, true)));
}

/// Called just before a menu's first item is added: it takes the keyboard, if the menu was
/// opened with it.
pub(crate) fn menu_focus(ui: &Ui) {
    let key = egui::Id::unique("menu from");
    if let Some((opener, true)) = ui.data(|d| d.get_temp::<(egui::Id, bool)>(key)) {
        ui.data_mut(|d| d.insert_temp(key, (opener, false)));
        ui.memory_mut(|m| m.request_focus(ui.next_auto_id()));
    }
}

/// A menu has closed: the keyboard goes back to what opened it.
pub(crate) fn menu_closed(ctx: &egui::Context) {
    let key = egui::Id::unique("menu from");
    if let Some((opener, _)) = ctx.data(|d| d.get_temp::<(egui::Id, bool)>(key)) {
        ctx.data_mut(|d| d.remove::<(egui::Id, bool)>(key));
        ctx.memory_mut(|m| m.request_focus(opener));
    }
}

/// The keyboard shortcuts, as the shortcuts dialog lists them (the command key is Ctrl off a
/// Mac).
const SHORTCUTS: [(&str, &str); 14] = [
    ("Cmd+K", "Switch to a room by name"),
    ("Alt+Up / Down", "The room above or below in the list"),
    ("Alt+Shift+Up / Down", "The previous or next unread room"),
    (
        "Cmd+[ / ]",
        "Back or forward through the rooms you have viewed",
    ),
    (
        "F6 / Shift+F6",
        "Move between the composer, the room list and the messages",
    ),
    ("Tab / Shift+Tab", "The next or previous control"),
    (
        "Arrows",
        "The control in that direction (the next room, the next message)",
    ),
    ("Enter / Space", "Use the control that has the keyboard"),
    (
        "Enter on a message",
        "Its menu: react, reply, edit, copy and the rest",
    ),
    (
        "Shift+F10",
        "The menu of the room or message that has the keyboard",
    ),
    ("Page Up / Down, Home, End", "Scroll the messages"),
    ("Up in an empty composer", "Edit your last message"),
    (
        "Escape",
        "Close the dialog, menu or panel; cancel a reply or an edit",
    ),
    ("Cmd+, and Cmd+/", "Settings, and this list"),
];

/// Cmd+/ shows the shortcuts (or puts them away).
pub(crate) fn shortcuts_toggle(ctx: &egui::Context) {
    let id = egui::Id::unique("shortcuts");
    let shown = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(id, !shown));
}

/// The dialog listing the keyboard shortcuts.
pub(crate) fn shortcuts(ctx: &egui::Context) {
    let id = egui::Id::unique("shortcuts");
    if !ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
        return;
    }
    let cmd = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    let resp = dialog(id, ctx).show(ctx, |ui| {
        ui.set_width(WIDE);
        ui.label(bold(tr("Keyboard shortcuts")).size(FONT_SIZE_HEADING_SM));
        ui.add_space(SPACE_4X);
        egui::Grid::new("shortcuts")
            .num_columns(2)
            .spacing(Vec2::new(SPACE_6X, SPACE_2X))
            .show(ui, |ui| {
                for (keys, what) in SHORTCUTS {
                    ui.label(bold(tr(keys).replace("Cmd+", cmd)));
                    ui.label(RichText::new(tr(what)).color(c(TEXT_SECONDARY)));
                    ui.end_row();
                }
            });
        buttons(ui, |ui| {
            confirmed(ui.add(action(tr("Close"), Act::Secondary)))
        })
    });
    if resp.inner || resp.should_close() {
        ctx.data_mut(|d| d.insert_temp(id, false));
    }
}
