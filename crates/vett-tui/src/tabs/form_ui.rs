use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::ViewId;
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered};

use super::form::{SaveTabForm, TabScope};
use super::presets::query_presets;
use super::resolve::to_view;

fn save_tab_buttons(
    form: &SaveTabForm,
    query_has_presets: bool,
) -> (Line<'static>, Vec<(u16, u16, KeyCode)>) {
    let mut buttons = vec![
        Button::new(
            "enter",
            form.submit.clone(),
            KeyCode::Enter,
            Style::new().green(),
        ),
        Button::new("tab", "next", KeyCode::Tab, Style::new()),
    ];
    if form.focus == 2 {
        buttons.push(Button::new(
            "space",
            "option",
            KeyCode::Char(' '),
            Style::new().cyan(),
        ));
        buttons.push(Button::new(
            "p",
            "pick repos",
            KeyCode::Char('p'),
            Style::new().cyan(),
        ));
    } else if form.focus == 3 && query_has_presets {
        buttons.push(Button::new(
            "ctrl+p",
            "pick filters",
            KeyCode::Char('p'),
            Style::new().cyan(),
        ));
    }
    if form.editing_id.is_some() {
        buttons.push(Button::new(
            "ctrl+d",
            "delete",
            KeyCode::Char('d'),
            Style::new().red(),
        ));
    }
    buttons.push(Button::new(
        "esc",
        "cancel",
        KeyCode::Esc,
        Style::new().red(),
    ));
    buttons_line(&buttons)
}

pub fn render_save_tab_form(
    form: &SaveTabForm,
    active_view: ViewId,
    frame: &mut Frame,
) -> ModalHit {
    let labels = [
        form.title.label.as_str(),
        form.position.label.as_str(),
        "Scope",
        form.query.label.as_str(),
        form.shortcut.label.as_str(),
    ];
    let label_w = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let width = frame.area().width.saturating_sub(8).clamp(44, 88);
    let query_has_presets = !query_presets(form.base_view.map_or(active_view, to_view)).is_empty();
    let built = build_save_tab_lines(form, &labels, label_w, width, query_has_presets);
    let height = u16::try_from(built.lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let (hint, places) = save_tab_buttons(form, query_has_presets);
    let title = match (&form.editing_id, form.title.value().trim()) {
        (Some(_), name) if !name.is_empty() => format!(" Edit custom tab '{name}' "),
        (Some(id), _) => format!(" Edit custom tab '{id}' "),
        (None, _) => " Save custom tab ".to_string(),
    };
    let block = Block::bordered()
        .title(title)
        .title_bottom(hint)
        .border_style(Style::new().yellow());
    let inner = block.inner(area);
    frame.render_widget(Paragraph::new(built.lines).block(block), area);
    if let Some((cx, cy)) = built.cursor_pos {
        let p = Position::new(
            u16::try_from(inner.x as usize + cx).unwrap_or(u16::MAX),
            inner.y.saturating_add(cy),
        );
        if inner.contains(p) {
            frame.set_cursor_position(p);
        }
    }
    let options = built
        .row_hits
        .into_iter()
        .map(|(y, idx)| {
            (
                Rect::new(inner.x, inner.y.saturating_add(y), inner.width, 1),
                idx,
            )
        })
        .collect();
    ModalHit {
        area,
        options,
        buttons: button_rects(area, &places),
    }
}

struct SaveTabLines {
    lines: Vec<Line<'static>>,
    row_hits: Vec<(u16, usize)>,
    cursor_pos: Option<(usize, u16)>,
}

fn build_save_tab_lines(
    form: &SaveTabForm,
    labels: &[&str; 5],
    label_w: usize,
    width: u16,
    query_has_presets: bool,
) -> SaveTabLines {
    let text_w = usize::from(width.saturating_sub(2))
        .saturating_sub(label_w + 2)
        .max(1);
    let mut lines = Vec::new();
    let mut row_hits = Vec::new();
    let mut cursor_pos = None;
    for (field_idx, label) in labels.iter().enumerate() {
        let row_y = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let focused = field_idx == form.focus;
        let lbl = format!("{label:<label_w$}  ");
        let lbl_span = if focused {
            Span::styled(lbl, Style::new().bold().cyan())
        } else {
            Span::from(lbl)
        };
        if field_idx == 2 {
            let mut spans = vec![lbl_span];
            spans.extend(scope_option_spans(form.scope, focused));
            lines.push(Line::from(spans));
            lines.push(Line::from(vec![
                Span::from(" ".repeat(label_w + 2)),
                Span::from(form.scope_detail()).dim().italic(),
            ]));
        } else if let Some(f) = form.text_field(field_idx) {
            let skip = f.cursor().saturating_sub(text_w.saturating_sub(1));
            let shown: String = f.value().chars().skip(skip).take(text_w).collect();
            let text = if f.value().is_empty() {
                Span::from(f.hint.clone()).dim()
            } else {
                Span::from(shown)
            };
            lines.push(Line::from(vec![lbl_span, text]));
            if focused {
                cursor_pos = Some((label_w + 2 + (f.cursor() - skip), row_y));
            }
            if field_idx == 3 && query_has_presets {
                lines.push(Line::from(vec![
                    Span::from(" ".repeat(label_w + 2)),
                    Span::from("ctrl+p: pick filter conditions").dim().italic(),
                ]));
            }
        }
        row_hits.push((row_y, field_idx));
    }
    if let Some(e) = &form.error {
        lines.push(Line::from(e.clone()).red());
    }
    SaveTabLines {
        lines,
        row_hits,
        cursor_pos,
    }
}

fn scope_option_spans(selected: TabScope, focused: bool) -> Vec<Span<'static>> {
    let items = [
        (TabScope::General, "general"),
        (TabScope::Focused, "focused"),
        (TabScope::Repos, "pick repos…"),
    ];
    let mut out = Vec::new();
    for (i, (mode, label)) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(Span::from("  "));
        }
        let active = mode == selected;
        let mark = if active { "(●) " } else { "( ) " };
        let style = if active && focused {
            Style::new().bold().green()
        } else if active {
            Style::new().bold()
        } else {
            Style::new().dim()
        };
        out.push(Span::styled(format!("{mark}{label}"), style));
    }
    out
}
