//! The GUI's component library: every control the views draw goes through here, so they
//! share one set of sizes, radii, colours and motion. Components are `egui::Widget`s (or
//! small builders that end in `show`); state they animate is keyed by their response id.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Id, Margin, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2, Widget, pos2, vec2,
};

use crate::icons::{self, Icon};
use crate::theme;

/// Spacing scale, in points.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
}

/// Seconds for hover and press transitions.
pub const MOTION: f32 = 0.12;

/// Semantic colour: what a status means, not how it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

impl Tone {
    pub fn fg(self) -> Color32 {
        match self {
            Tone::Neutral => theme::text2(),
            Tone::Info => theme::blue(),
            Tone::Success => theme::green(),
            Tone::Warning => theme::yellow(),
            Tone::Danger => theme::red(),
        }
    }
    /// A tinted fill behind `fg` text.
    pub fn soft(self) -> Color32 {
        match self {
            Tone::Neutral => theme::bg3(),
            t => t.fg().gamma_multiply(0.16),
        }
    }
    pub fn border(self) -> Color32 {
        match self {
            Tone::Neutral => theme::line_hi(),
            t => t.fg().gamma_multiply(0.45),
        }
    }
}

/// `a` to `b` by `t` in 0..=1.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "0..=255 by construction"
)]
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

fn hover_t(ui: &Ui, r: &Response) -> f32 {
    ui.ctx().animate_bool_with_time(
        r.id.with("hover"),
        r.hovered() && r.sense.senses_click(),
        MOTION,
    )
}

// --- Button ----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Variant {
    /// The one main action of a surface: filled.
    Primary,
    /// Everyday actions: outlined.
    #[default]
    Secondary,
    /// Low emphasis: text until hovered.
    Ghost,
    /// Destructive.
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Size {
    Small,
    #[default]
    Medium,
}

/// A button: label, optional leading icon, a variant and a size.
pub struct Button<'a> {
    label: &'a str,
    icon: Option<Icon>,
    variant: Variant,
    size: Size,
    full_width: bool,
    selected: bool,
    opens: bool,
}

impl<'a> Button<'a> {
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Button {
            label,
            icon: None,
            variant: Variant::Secondary,
            size: Size::Medium,
            full_width: false,
            selected: false,
            opens: false,
        }
    }
    #[must_use]
    pub fn primary(label: &'a str) -> Self {
        Self::new(label).variant(Variant::Primary)
    }
    #[must_use]
    pub fn ghost(label: &'a str) -> Self {
        Self::new(label).variant(Variant::Ghost)
    }
    #[must_use]
    pub fn variant(mut self, v: Variant) -> Self {
        self.variant = v;
        self
    }
    #[must_use]
    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }
    #[must_use]
    pub fn icon_opt(mut self, i: Option<Icon>) -> Self {
        self.icon = i;
        self
    }
    #[must_use]
    pub fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }
    #[must_use]
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }
    #[must_use]
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }

    /// Opens a menu: a chevron after the label says so.
    #[must_use]
    pub fn opens(mut self) -> Self {
        self.opens = true;
        self
    }

    /// What the icon and the chevron take beside the label.
    fn beside(&self) -> f32 {
        let icon = if self.icon.is_some() { 14.0 + 6.0 } else { 0.0 };
        icon + if self.opens { 6.0 + 10.0 } else { 0.0 }
    }

    fn metrics(&self) -> (f32, f32, f32) {
        // (height, horizontal padding, font size)
        match self.size {
            Size::Small => (28.0, 10.0, 12.5),
            Size::Medium => (32.0, 14.0, 13.0),
        }
    }

    /// The width this button takes, for layouts that measure before drawing.
    pub fn width(&self, ui: &Ui) -> f32 {
        let (_, pad, font) = self.metrics();
        let text = ui
            .painter()
            .layout_no_wrap(self.label.to_owned(), theme::ui_font(font), Color32::WHITE)
            .size()
            .x;
        text + self.beside() + 2.0 * pad
    }
}

/// `height`, but no less than what a finger hits where the style asks for that (a phone).
fn finger(ui: &Ui, height: f32) -> f32 {
    let least = ui.spacing().interact_size.y;
    if least >= 40.0 {
        height.max(least)
    } else {
        height
    }
}

impl Widget for Button<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (h, pad, font) = self.metrics();
        let h = finger(ui, h);
        let w = if self.full_width {
            ui.available_width()
        } else {
            self.width(ui)
        };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        if !ui.is_rect_visible(rect) {
            return resp;
        }
        let hover = hover_t(ui, &resp);
        let press = if resp.is_pointer_button_down_on() {
            1.0
        } else {
            0.0
        };
        let (fill, stroke, fg) = match self.variant {
            Variant::Primary => (
                mix(theme::accent(), Color32::WHITE, hover * 0.6),
                Color32::TRANSPARENT,
                theme::bg0(),
            ),
            Variant::Secondary => (
                mix(
                    theme::bg2(),
                    theme::bg3(),
                    hover.max(f32::from(u8::from(self.selected))),
                ),
                mix(theme::line_hi(), theme::text3(), hover),
                theme::text(),
            ),
            Variant::Ghost => (
                theme::bg3().gamma_multiply(hover.max(if self.selected { 1.0 } else { 0.0 })),
                Color32::TRANSPARENT,
                mix(
                    theme::text2(),
                    theme::text(),
                    hover.max(f32::from(u8::from(self.selected))),
                ),
            ),
            Variant::Danger => (
                mix(Tone::Danger.soft(), theme::red().gamma_multiply(0.3), hover),
                Tone::Danger.border(),
                theme::red(),
            ),
        };
        let rect = rect.shrink(press * 0.5);
        let p = ui.painter();
        p.rect_filled(rect, theme::R_WIDGET, fill);
        if stroke != Color32::TRANSPARENT {
            p.rect_stroke(
                rect,
                theme::R_WIDGET,
                Stroke::new(1.0, stroke),
                StrokeKind::Inside,
            );
        }
        if resp.has_focus() {
            p.rect_stroke(
                rect.expand(2.0),
                theme::R_WIDGET + 2,
                Stroke::new(1.5, theme::text3()),
                StrokeKind::Outside,
            );
        }
        let galley = p.layout_no_wrap(self.label.to_owned(), theme::ui_font(font), fg);
        let content = galley.size().x + self.beside();
        let mut x = if self.full_width {
            rect.center().x - content / 2.0
        } else {
            rect.left() + pad
        };
        if let Some(i) = self.icon {
            icons::paint(
                p,
                Rect::from_center_size(pos2(x + 7.0, rect.center().y), Vec2::splat(14.0)),
                i,
                fg,
            );
            x += 20.0;
        }
        let end = x + galley.size().x;
        p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
        if self.opens {
            let at = Rect::from_center_size(pos2(end + 11.0, rect.center().y), Vec2::splat(10.0));
            icons::paint(p, at, Icon::Chevron, fg);
        }
        resp.on_hover_cursor(CursorIcon::PointingHand)
    }
}

/// A square button holding only an icon, with a tooltip.
pub struct IconButton<'a> {
    icon: Icon,
    tip: &'a str,
    selected: bool,
}

impl<'a> IconButton<'a> {
    #[must_use]
    pub fn new(icon: Icon, tip: &'a str) -> Self {
        IconButton {
            icon,
            tip,
            selected: false,
        }
    }
    #[must_use]
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }
}

impl Widget for IconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(finger(ui, 30.0)), Sense::click());
        let hover = hover_t(ui, &resp);
        let on = if self.selected { 1.0 } else { hover };
        ui.painter()
            .rect_filled(rect, theme::R_WIDGET, theme::bg3().gamma_multiply(on));
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
            self.icon,
            mix(theme::text3(), theme::text(), on),
        );
        resp.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(self.tip)
    }
}

/// The icon a button label suggests, if any.
pub fn icon_for_label(label: &str) -> Option<Icon> {
    let l = label.to_ascii_lowercase();
    let first = l.split_whitespace().next().unwrap_or("");
    Some(match first {
        "back" => Icon::Back,
        "new" | "add" | "create" => Icon::Plus,
        "review" => Icon::Review,
        "task" => Icon::Tasks,
        "merge" => Icon::PullRequest,
        "comment" => Icon::Comment,
        "launch" | "run" | "start" | "rerun" => Icon::Play,
        "terminal" => Icon::Terminal,
        "editor" | "edit" => Icon::Edit,
        "remove" | "delete" | "abandon" | "cancel" | "stop" => Icon::Close,
        "raise" => Icon::ArrowUp,
        "lower" => Icon::ArrowDown,
        "refresh" | "sync" => Icon::Refresh,
        "open" => Icon::External,
        "milestone" => Icon::Milestone,
        "labels" | "label" => Icon::Tag,
        "assign" => Icon::User,
        _ => return None,
    })
}

/// The variant a button label suggests: destructive verbs are `Danger`.
pub fn variant_for_label(label: &str) -> Variant {
    let l = label.to_ascii_lowercase();
    if ["delete", "remove", "abandon", "discard", "prune"]
        .iter()
        .any(|v| l.starts_with(v))
    {
        Variant::Danger
    } else {
        Variant::Secondary
    }
}

// --- Badge -----------------------------------------------------------------------------

/// A small pill: status, tag or count.
pub struct Badge<'a> {
    text: &'a str,
    tone: Tone,
    dot: bool,
}

impl<'a> Badge<'a> {
    #[must_use]
    pub fn new(text: &'a str, tone: Tone) -> Self {
        Badge {
            text,
            tone,
            dot: false,
        }
    }
    #[must_use]
    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }

    /// How wide one saying `text` is.
    pub fn width(ui: &Ui, text: &str) -> f32 {
        let font = theme::ui_font(11.5);
        let g = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font, theme::text());
        g.size().x + 16.0
    }
}

impl Widget for Badge<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let g =
            ui.painter()
                .layout_no_wrap(self.text.to_owned(), theme::ui_font(11.5), self.tone.fg());
        let dot_w = if self.dot { 10.0 } else { 0.0 };
        let size = vec2(g.size().x + 16.0 + dot_w, 20.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 10.0, self.tone.soft());
        p.rect_stroke(
            rect,
            10.0,
            Stroke::new(1.0, self.tone.border()),
            StrokeKind::Inside,
        );
        let mut x = rect.left() + 8.0;
        if self.dot {
            p.circle_filled(pos2(x + 3.0, rect.center().y), 3.0, self.tone.fg());
            x += dot_w;
        }
        p.galley(
            pos2(x, rect.center().y - g.size().y / 2.0),
            g,
            self.tone.fg(),
        );
        resp
    }
}

/// A keyboard key chip.
pub struct Kbd<'a>(pub &'a str, pub bool);

impl Widget for Kbd<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let color = if self.1 {
            theme::text()
        } else {
            theme::text2()
        };
        let g =
            ui.painter()
                .layout_no_wrap(self.0.to_owned(), egui::FontId::monospace(11.5), color);
        let size = vec2((g.size().x + 10.0).max(20.0), 20.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 5.0, theme::bg3());
        p.rect_stroke(
            rect,
            5.0,
            Stroke::new(1.0, theme::line_hi()),
            StrokeKind::Inside,
        );
        p.line_segment(
            [
                rect.left_bottom() + vec2(3.0, -0.5),
                rect.right_bottom() + vec2(-3.0, -0.5),
            ],
            Stroke::new(1.0, theme::bg0()),
        );
        p.galley(rect.center() - g.size() / 2.0, g, color);
        resp
    }
}

// --- Surfaces --------------------------------------------------------------------------

/// The frame of a card or panel: raised fill, hairline, soft shadow.
pub fn surface(tone: Option<Tone>) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::bg2())
        .stroke(Stroke::new(1.0, tone.map_or(theme::line(), Tone::border)))
        .corner_radius(CornerRadius::same(theme::R_CARD))
        .shadow(egui::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(40),
        })
        .inner_margin(Margin::same(14))
}

/// Points between a dialog's edge and its content.
pub const DIALOG_PAD: f32 = 20.0;

/// The frame of a modal dialog.
pub fn dialog() -> egui::Frame {
    surface(None)
        .shadow(egui::Shadow {
            offset: [0, 12],
            blur: 36,
            spread: 0,
            color: Color32::from_black_alpha(160),
        })
        .inner_margin(DIALOG_PAD)
}

pub fn dialog_title(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(egui::FontId::new(16.0, theme::bold()))
            .color(theme::text()),
    );
}

/// A titled panel: header (title, optional tone dot) and body.
pub fn panel<R>(
    ui: &mut Ui,
    title: Option<&str>,
    tone: Option<Tone>,
    border: bool,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut f = surface(tone);
    if !border {
        f = f.stroke(Stroke::NONE).shadow(egui::Shadow::NONE);
    }
    f.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if let Some(t) = title {
            section_title(ui, t, tone);
            ui.add_space(space::SM);
        }
        body(ui)
    })
    .inner
}

/// A section's title: small caps-ish label with an optional tone dot.
pub fn section_title(ui: &mut Ui, text: &str, tone: Option<Tone>) {
    ui.horizontal(|ui| {
        if let Some(t) = tone.filter(|t| *t != Tone::Neutral) {
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.5, t.fg());
        }
        ui.label(
            RichText::new(text)
                .font(egui::FontId::new(13.5, theme::bold()))
                .color(theme::text()),
        );
    });
}

/// A large page heading with an optional subtitle.
pub fn heading(ui: &mut Ui, title: &str, subtitle: Option<&str>) {
    ui.label(
        RichText::new(title)
            .font(egui::FontId::new(20.0, theme::bold()))
            .color(theme::text()),
    );
    if let Some(s) = subtitle {
        ui.label(RichText::new(s).color(theme::text3()));
    }
}

/// A centred empty state: icon in a soft circle, title and a line of help.
pub fn empty_state(ui: &mut Ui, icon: Icon, title: &str, text: Option<&str>, loading: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space(space::XL);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 24.0, theme::bg2());
        if loading {
            let t = ui.input(|i| i.time);
            icons::spinner(ui.painter(), r.center(), 11.0, theme::text2(), t);
            ui.ctx().request_repaint();
        } else {
            icons::paint(ui.painter(), r.shrink(14.0), icon, theme::text3());
        }
        ui.add_space(space::MD);
        ui.label(
            RichText::new(title)
                .font(egui::FontId::new(14.0, theme::bold()))
                .color(theme::text2()),
        );
        if let Some(t) = text {
            ui.label(RichText::new(t).size(12.5).color(theme::text3()));
        }
        ui.add_space(space::XL);
    });
}

/// An inline alert: tinted surface with an icon.
pub fn alert(ui: &mut Ui, tone: Tone, text: &str) {
    egui::Frame::new()
        .fill(tone.soft())
        .stroke(Stroke::new(1.0, tone.border()))
        .corner_radius(CornerRadius::same(theme::R_WIDGET))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                let icon = match tone {
                    Tone::Success => Icon::Check,
                    Tone::Info | Tone::Neutral => Icon::Comment,
                    _ => Icon::Bug,
                };
                icons::paint(ui.painter(), r, icon, tone.fg());
                ui.add(egui::Label::new(RichText::new(text).color(tone.fg())).wrap());
            });
        });
}

// --- Inputs ----------------------------------------------------------------------------

/// What a check box shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Off,
    /// Some of what it stands for is checked: a dash.
    Partly,
    On,
}

impl From<bool> for Check {
    fn from(on: bool) -> Self {
        if on { Check::On } else { Check::Off }
    }
}

/// The side of a check box.
pub const CHECK_SIDE: f32 = 18.0;

/// Paints the box of a check box around `center`, `hover` from 0 to 1. Its fill is animated
/// under `id`. Returns where it is.
pub fn check_box(ui: &Ui, id: Id, center: Pos2, state: Check, hover: f32) -> Rect {
    let t = ui
        .ctx()
        .animate_bool_with_time(id.with("check"), state != Check::Off, MOTION);
    let b = Rect::from_center_size(center, Vec2::splat(CHECK_SIDE));
    let p = ui.painter();
    p.rect_filled(
        b,
        5.0,
        mix(mix(theme::bg2(), theme::bg3(), hover), theme::accent(), t),
    );
    let edge = mix(theme::line_hi(), theme::text3(), hover);
    p.rect_stroke(
        b,
        5.0,
        Stroke::new(1.5, mix(edge, theme::accent(), t)),
        StrokeKind::Inside,
    );
    if t > 0.0 {
        let a = b.left_top();
        let st = Stroke::new(2.0, theme::bg0().gamma_multiply(t));
        if state == Check::Partly {
            p.line_segment([a + vec2(5.0, 9.0), a + vec2(13.0, 9.0)], st);
        } else {
            let pts = [a + vec2(4.5, 9.5), a + vec2(7.8, 12.6), a + vec2(13.8, 5.5)];
            p.line_segment([pts[0], pts[1]], st);
            p.line_segment([pts[1], pts[2]], st);
        }
    }
    b
}

/// A check box that fills the table cell `ui` is, margin included, so that a click beside the box is not one on the
/// row. `id` is what it stands for.
pub fn check_cell(ui: &Ui, id: Id, state: Check) -> Response {
    let at = ui.max_rect();
    let resp = ui.interact(ui.clip_rect(), id, Sense::click());
    let hover = hover_t(ui, &resp);
    check_box(ui, id, at.center(), state, hover);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// A check box: rounded square that fills (animated) with a tick; the label is clickable.
pub struct Checkbox<'a> {
    on: &'a mut bool,
    label: &'a str,
}

impl<'a> Checkbox<'a> {
    #[must_use]
    pub fn new(on: &'a mut bool, label: &'a str) -> Self {
        Checkbox { on, label }
    }

    /// The width one labelled `label` takes on one line.
    pub fn width(ui: &Ui, label: &str) -> f32 {
        let text =
            ui.painter()
                .layout_no_wrap(label.to_owned(), theme::ui_font(13.0), Color32::WHITE);
        18.0 + 8.0 + text.size().x
    }
}

impl Widget for Checkbox<'_> {
    #[allow(clippy::many_single_char_names)]
    fn ui(self, ui: &mut Ui) -> Response {
        const SIDE: f32 = CHECK_SIDE;
        const ROW: f32 = 22.0;
        let g = (!self.label.is_empty()).then(|| {
            let room = (ui.max_rect().width() - SIDE - 8.0).max(80.0);
            ui.painter().layout(
                self.label.to_owned(),
                theme::ui_font(13.0),
                theme::text(),
                room,
            )
        });
        let size = g.as_ref().map_or(vec2(SIDE, ROW), |g| {
            vec2(SIDE + 8.0 + g.size().x, ROW.max(g.size().y + 6.0))
        });
        let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
        if resp.clicked() {
            *self.on = !*self.on;
            resp.mark_changed();
        }
        let hover = hover_t(ui, &resp);
        // Beside the label's first line.
        let center = pos2(rect.left() + SIDE / 2.0, rect.top() + ROW / 2.0);
        let b = check_box(ui, resp.id, center, Check::from(*self.on), hover);
        let p = ui.painter();
        if let Some(g) = g {
            p.galley(
                pos2(b.right() + 8.0, rect.center().y - g.size().y / 2.0),
                g,
                theme::text(),
            );
        }
        resp.on_hover_cursor(CursorIcon::PointingHand)
    }
}

/// An entry of a menu, as wide as the menu.
pub struct MenuEntry<'a> {
    pub label: &'a str,
    pub color: Color32,
    /// Whether it is checked; `None` leaves no room for the mark.
    pub checked: Option<bool>,
}

impl MenuEntry<'_> {
    const PAD: f32 = 10.0;

    fn galley(&self, ui: &Ui) -> std::sync::Arc<egui::Galley> {
        let font = theme::ui_font(13.0);
        ui.painter()
            .layout_no_wrap(self.label.to_owned(), font, self.color)
    }

    fn mark(&self) -> f32 {
        if self.checked.is_some() { 20.0 } else { 0.0 }
    }

    /// The least width it takes.
    pub fn width(&self, ui: &Ui) -> f32 {
        self.galley(ui).size().x + self.mark() + 2.0 * Self::PAD
    }
}

impl Widget for MenuEntry<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        const PAD: f32 = MenuEntry::PAD;
        let galley = self.galley(ui);
        let mark = self.mark();
        let w = self.width(ui).max(ui.available_width());
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
        let on = self.checked == Some(true);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, self.label)
        });
        let p = ui.painter();
        if resp.hovered() || resp.has_focus() {
            p.rect_filled(rect, theme::R_WIDGET, theme::bg3());
        }
        if on {
            let at = pos2(rect.left() + PAD + 6.0, rect.center().y);
            let at = Rect::from_center_size(at, Vec2::splat(12.0));
            icons::paint(p, at, Icon::Check, self.color);
        }
        let at = pos2(
            rect.left() + PAD + mark,
            rect.center().y - galley.size().y / 2.0,
        );
        p.galley(at, galley, self.color);
        resp.on_hover_cursor(CursorIcon::PointingHand)
    }
}

/// A dropdown as tall and as outlined as [`text_field`]; finish with `show_ui`.
pub fn select(id: impl egui::AsIdSalt, current: &str, width: f32) -> egui::ComboBox<'static> {
    egui::ComboBox::from_id_salt(id)
        .selected_text(RichText::new(current).color(theme::text()))
        .width(width)
        .height(260.0)
        .icon(|ui, rect, visuals, _open| {
            let r = Rect::from_center_size(rect.center(), Vec2::splat(12.0));
            icons::paint(ui.painter(), r, Icon::Chevron, visuals.fg_stroke.color);
        })
}

/// The part of `rect` one line of body text takes, so a frameless field in it is centred.
pub fn text_line(ui: &Ui, rect: Rect) -> Rect {
    let h = ui.text_style_height(&egui::TextStyle::Body);
    Rect::from_center_size(rect.center(), vec2(rect.width(), h))
}

/// A single-line text field inside a styled frame (focus ring animates).
pub fn text_field(
    ui: &mut Ui,
    buf: &mut String,
    hint: &str,
    password: bool,
    width: f32,
) -> Response {
    // Not the id of the room allocated below: that takes no keys, so egui would take them from
    // the field again on every frame.
    let id = ui.next_auto_id().with("field");
    let focused = ui.ctx().memory(egui::Memory::focused) == Some(id);
    let glow = ui
        .ctx()
        .animate_bool_with_time(id.with("glow"), focused, MOTION);
    let (rect, _) = ui.allocate_exact_size(vec2(width, finger(ui, 32.0)), Sense::hover());
    ui.painter()
        .rect_filled(rect, theme::R_WIDGET, theme::bg1());
    ui.painter().rect_stroke(
        rect,
        theme::R_WIDGET,
        Stroke::new(1.0, mix(theme::line_hi(), theme::text2(), glow)),
        StrokeKind::Inside,
    );
    let resp = ui.put(
        text_line(ui, rect.shrink2(vec2(10.0, 0.0))),
        egui::TextEdit::singleline(buf)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(hint)
            .password(password)
            .desired_width(f32::INFINITY),
    );
    // What is next in the row comes after the field, not after its text.
    if ui.layout().is_horizontal() {
        ui.advance_cursor_after_rect(rect);
    }
    resp
}

/// The most of a [`text_area`] that shows at once, in points; the rest scrolls.
const AREA_HEIGHT: f32 = 280.0;

/// A text field of several lines, as wide as there is room.
pub fn text_area(ui: &mut Ui, buf: &mut String) -> Response {
    egui::Frame::new()
        .fill(theme::bg1())
        .stroke(Stroke::new(1.0, theme::line_hi()))
        .corner_radius(theme::R_WIDGET)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("text-area")
                .max_height(AREA_HEIGHT)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(buf)
                            .frame(egui::Frame::NONE)
                            .desired_rows(8)
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner
        })
        .inner
}

/// How long the mark of the chosen tab glides; what it shows changes at once.
pub const GLIDE_SECS: f32 = 0.08;

/// A segmented tab control: an underline glides under the selected tab. Returns the
/// clicked index.
pub fn segmented(
    ui: &mut Ui,
    id: egui::Id,
    items: &[(String, Option<String>, Option<Tone>)],
    selected: Option<usize>,
) -> Option<usize> {
    segments(ui, id, items, selected).0
}

/// [`segmented`] for a narrow screen: what does not fit scrolls sideways, the selected one
/// into view. The place it has when it scrolls.
pub fn segmented_scrolling(
    ui: &mut Ui,
    id: egui::Id,
    items: &[(String, Option<String>, Option<Tone>)],
    selected: Option<usize>,
) -> (Option<usize>, Option<Rect>) {
    let shown = egui::ScrollArea::horizontal()
        .id_salt(id)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            let (clicked, on) = segments(ui, id, items, selected);
            let seen = id.with("seen");
            if ui.data(|d| d.get_temp::<Option<usize>>(seen)) != Some(selected) {
                ui.data_mut(|d| d.insert_temp(seen, selected));
                if let Some(on) = on {
                    ui.scroll_to_rect(on.expand2(vec2(40.0, 0.0)), None);
                }
            }
            clicked
        });
    let more = shown.content_size.x > shown.inner_rect.width() + 1.0;
    (shown.inner, more.then_some(shown.inner_rect))
}

/// What was tapped, and where the selected one is.
fn segments(
    ui: &mut Ui,
    id: egui::Id,
    items: &[(String, Option<String>, Option<Tone>)],
    selected: Option<usize>,
) -> (Option<usize>, Option<Rect>) {
    let mut clicked = None;
    let mut rects = Vec::new();
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, (title, badge, tone)) in items.iter().enumerate() {
            let on = selected == Some(i);
            let g = ui.painter().layout_no_wrap(
                title.clone(),
                egui::FontId::new(
                    13.0,
                    if on {
                        theme::bold()
                    } else {
                        egui::FontFamily::Proportional
                    },
                ),
                theme::text(),
            );
            let bw = badge.as_ref().map_or(0.0, |b| {
                ui.painter()
                    .layout_no_wrap(b.clone(), theme::ui_font(11.0), theme::text())
                    .size()
                    .x
                    + 16.0
            });
            let (rect, resp) = ui.allocate_exact_size(
                vec2(g.size().x + 20.0 + bw, finger(ui, 34.0)),
                Sense::click(),
            );
            let hover = hover_t(ui, &resp);
            let color = if on {
                tone.map_or(theme::text(), Tone::fg)
            } else {
                mix(theme::text3(), theme::text(), hover)
            };
            ui.painter().rect_filled(
                rect.shrink2(vec2(0.0, 3.0)),
                8.0,
                theme::bg2().gamma_multiply(hover * f32::from(u8::from(!on))),
            );
            ui.painter().galley_with_override_text_color(
                pos2(rect.left() + 10.0, rect.center().y - g.size().y / 2.0),
                g.clone(),
                color,
            );
            if let Some(b) = badge {
                let bg =
                    ui.painter()
                        .layout_no_wrap(b.clone(), theme::ui_font(11.0), theme::text2());
                let br = Rect::from_min_size(
                    pos2(rect.left() + 16.0 + g.size().x, rect.center().y - 9.0),
                    vec2(bg.size().x + 10.0, 18.0),
                );
                ui.painter()
                    .rect_filled(br, 9.0, tone.unwrap_or_default().soft());
                ui.painter().galley(
                    br.center() - bg.size() / 2.0,
                    bg,
                    tone.map_or(theme::text2(), Tone::fg),
                );
            }
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                clicked = Some(i);
            }
            rects.push(rect);
        }
    });
    let full = row.response.rect;
    ui.painter().hline(
        full.x_range().union(ui.max_rect().x_range()),
        full.bottom(),
        Stroke::new(1.0, theme::line()),
    );
    let on = selected.and_then(|i| rects.get(i)).copied();
    if let Some(r) = on {
        let ctx = ui.ctx();
        let x0 = ctx.animate_value_with_time(id.with("u0"), r.left() + 8.0, GLIDE_SECS);
        let x1 = ctx.animate_value_with_time(id.with("u1"), r.right() - 8.0, GLIDE_SECS);
        ui.painter().rect_filled(
            Rect::from_min_max(pos2(x0, full.bottom() - 2.0), pos2(x1, full.bottom())),
            1.0,
            theme::accent(),
        );
    }
    (clicked, on)
}

/// A key/value list: muted keys in a column, values beside them. Times read as ages (the
/// full time on hover) and web addresses are links.
pub fn key_values(
    ui: &mut Ui,
    id: egui::Id,
    pairs: impl Iterator<Item = (String, String, Option<Tone>)>,
    now: jiff::Timestamp,
) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_row_height(20.0)
        .spacing([space::XL, space::XS])
        .show(ui, |ui| {
            for (k, v, t) in pairs {
                ui.label(RichText::new(k).size(12.5).color(theme::text3()));
                let color = t.map_or(theme::text(), Tone::fg);
                if let Ok(at) = v.parse::<jiff::Timestamp>() {
                    ui.label(RichText::new(vett_view::format_age(at, now)).color(color))
                        .on_hover_text(v);
                } else if v.starts_with("https://") || v.starts_with("http://") {
                    let shown = v
                        .trim_start_matches("https://")
                        .trim_start_matches("http://");
                    ui.hyperlink_to(RichText::new(shown).color(theme::link()), &v);
                } else {
                    ui.add(egui::Label::new(RichText::new(v).color(color)).wrap());
                }
                ui.end_row();
            }
        });
}

/// A form row: label above (with a required mark), control below.
pub fn field<R>(ui: &mut Ui, label: &str, required: bool, control: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.label(RichText::new(label).size(12.5).color(theme::text2()));
        if required {
            ui.label(RichText::new("*").size(12.5).color(theme::red()));
        }
    });
    ui.add_space(2.0);
    let r = control(ui);
    ui.add_space(space::MD);
    r
}

/// Paints text centred in `rect` (helper for custom-drawn components).
pub fn text_in(ui: &Ui, rect: Rect, text: &str, size: f32, color: Color32) {
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        theme::ui_font(size),
        color,
    );
}
