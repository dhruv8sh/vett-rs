//! The GUI's component library: every control the views draw goes through here, so they
//! share one set of sizes, radii, colours and motion. Components are `egui::Widget`s (or
//! small builders that end in `show`); state they animate is keyed by their response id.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Margin, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2, Widget, pos2, vec2,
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
        let icon = if self.icon.is_some() { 14.0 + 6.0 } else { 0.0 };
        text + icon + 2.0 * pad
    }
}

impl Widget for Button<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (h, pad, font) = self.metrics();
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
        let content = galley.size().x + if self.icon.is_some() { 20.0 } else { 0.0 };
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
        p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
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
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
        let hover = hover_t(ui, &resp);
        let on = if self.selected { 1.0 } else { hover };
        ui.painter()
            .rect_filled(rect, theme::R_WIDGET, theme::bg3().gamma_multiply(on));
        icons::paint(
            ui.painter(),
            rect.shrink(8.0),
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

/// A metric card: label, big value, caption; a tone colours the value.
/// At least `min_height` inside its margins; returns the height its content needs.
pub fn stat(
    ui: &mut Ui,
    title: &str,
    value: Option<&str>,
    caption: Option<&str>,
    tone: Option<Tone>,
    min_height: f32,
    extra: impl FnOnce(&mut Ui),
) -> f32 {
    let r = surface(None).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(title)
                .size(10.5)
                .color(theme::text3())
                .extra_letter_spacing(0.6),
        );
        if let Some(v) = value {
            ui.add_space(2.0);
            ui.label(
                RichText::new(v)
                    .font(egui::FontId::new(26.0, theme::bold()))
                    .color(tone.map_or(theme::text(), Tone::fg)),
            );
        }
        if let Some(c) = caption {
            ui.label(RichText::new(c).size(12.0).color(theme::text2()));
        }
        extra(ui);
        let natural = ui.min_rect().height();
        if natural < min_height {
            ui.allocate_space(vec2(
                0.0,
                min_height - natural - ui.spacing().item_spacing.y,
            ));
        }
        natural
    });
    r.inner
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
                icons::paint(ui.painter(), r, Icon::Bug, tone.fg());
                ui.add(egui::Label::new(RichText::new(text).color(tone.fg())).wrap());
            });
        });
}

// --- Inputs ----------------------------------------------------------------------------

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
}

impl Widget for Checkbox<'_> {
    #[allow(clippy::many_single_char_names)]
    fn ui(self, ui: &mut Ui) -> Response {
        const SIDE: f32 = 18.0;
        let g = (!self.label.is_empty()).then(|| {
            ui.painter()
                .layout_no_wrap(self.label.to_owned(), theme::ui_font(13.0), theme::text())
        });
        let tw = g.as_ref().map_or(0.0, |g| g.size().x + 8.0);
        let (rect, mut resp) =
            ui.allocate_exact_size(vec2(SIDE + tw, SIDE.max(22.0)), Sense::click());
        if resp.clicked() {
            *self.on = !*self.on;
            resp.mark_changed();
        }
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("check"), *self.on, MOTION);
        let hover = hover_t(ui, &resp);
        let b = Rect::from_center_size(
            pos2(rect.left() + SIDE / 2.0, rect.center().y),
            Vec2::splat(SIDE),
        );
        let p = ui.painter();
        p.rect_filled(
            b,
            5.0,
            mix(mix(theme::bg2(), theme::bg3(), hover), theme::accent(), t),
        );
        p.rect_stroke(
            b,
            5.0,
            Stroke::new(
                1.5,
                mix(
                    mix(theme::line_hi(), theme::text3(), hover),
                    theme::accent(),
                    t,
                ),
            ),
            StrokeKind::Inside,
        );
        if t > 0.0 {
            let a = b.left_top();
            let pts = [a + vec2(4.5, 9.5), a + vec2(7.8, 12.6), a + vec2(13.8, 5.5)];
            let st = Stroke::new(2.0, theme::bg0().gamma_multiply(t));
            p.line_segment([pts[0], pts[1]], st);
            p.line_segment([pts[1], pts[2]], st);
        }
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
    let id = ui.next_auto_id();
    let focused = ui.ctx().memory(egui::Memory::focused) == Some(id);
    let glow = ui
        .ctx()
        .animate_bool_with_time(id.with("glow"), focused, MOTION);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, theme::R_WIDGET, theme::bg1());
    ui.painter().rect_stroke(
        rect,
        theme::R_WIDGET,
        Stroke::new(1.0, mix(theme::line_hi(), theme::text2(), glow)),
        StrokeKind::Inside,
    );
    ui.put(
        text_line(ui, rect.shrink2(vec2(10.0, 0.0))),
        egui::TextEdit::singleline(buf)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(hint)
            .password(password)
            .desired_width(f32::INFINITY),
    )
}

/// A thin, rounded progress bar; the fill eases to its value.
pub fn progress(ui: &mut Ui, value: f32, label: Option<&str>, tone: Tone) {
    let w = ui.available_width();
    if let Some(l) = label {
        ui.horizontal(|ui| {
            ui.label(RichText::new(l).size(12.0).color(theme::text2()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:.0}%", value * 100.0))
                        .size(12.0)
                        .color(theme::text3()),
                );
            });
        });
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    let v = ui
        .ctx()
        .animate_value_with_time(resp.id.with("p"), value.clamp(0.0, 1.0), 0.3);
    ui.painter().rect_filled(rect, 3.0, theme::bg3());
    let fill = Rect::from_min_size(rect.min, vec2(rect.width() * v, rect.height()));
    let color = if tone == Tone::Neutral {
        theme::accent()
    } else {
        tone.fg()
    };
    ui.painter().rect_filled(fill, 3.0, color);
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
            let (rect, resp) =
                ui.allocate_exact_size(vec2(g.size().x + 20.0 + bw, 34.0), Sense::click());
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
    if let Some(r) = selected.and_then(|i| rects.get(i)) {
        let ctx = ui.ctx();
        let x0 = ctx.animate_value_with_time(id.with("u0"), r.left() + 8.0, GLIDE_SECS);
        let x1 = ctx.animate_value_with_time(id.with("u1"), r.right() - 8.0, GLIDE_SECS);
        ui.painter().rect_filled(
            Rect::from_min_max(pos2(x0, full.bottom() - 2.0), pos2(x1, full.bottom())),
            1.0,
            theme::accent(),
        );
    }
    clicked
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
