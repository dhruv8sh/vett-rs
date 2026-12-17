//! The multi-digit tab chord (`1` then `0` = tab 10) and its debounce.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, TAB_CHORD_DELAY};
use crate::effect::Effect;

pub(crate) fn clear_tab_digit_hint(app: &mut App) {
    if app
        .status
        .as_ref()
        .is_some_and(|s| !s.error && s.text.starts_with("tab "))
    {
        app.status = None;
    }
}

pub(crate) fn select_tab_number(app: &mut App, n: usize) {
    clear_tab_digit_hint(app);
    let tabs = app.tabs();
    if let Some(ch) = u32::try_from(n).ok().and_then(|d| char::from_digit(d, 10))
        && let Some(idx) = tabs.iter().position(|t| t.shortcut == Some(ch))
    {
        app.select_tab_index(idx);
        return;
    }
    if let Some(idx) = n.checked_sub(1)
        && idx < tabs.len()
    {
        app.select_tab_index(idx);
    }
}

pub(crate) fn press_tab_digit(app: &mut App, c: char) {
    let tabs_len = app.tabs().len();
    let Some(d) = c.to_digit(10).and_then(|v| usize::try_from(v).ok()) else {
        return;
    };
    if d >= 1 && tabs_len >= d.saturating_mul(10) {
        app.tab_digit = Some((c.to_string(), app.now));
        app.info(format!("tab {c}_ (next digit, enter, or wait)"));
    } else {
        select_tab_number(app, d);
    }
}

pub(crate) fn flush_expired_tab_digit(app: &mut App) {
    if let Some((buf, started)) = app.tab_digit.as_ref()
        && app.now.saturating_duration_since(*started) >= TAB_CHORD_DELAY
    {
        let buf = buf.clone();
        app.tab_digit = None;
        if let Ok(n) = buf.parse::<usize>() {
            select_tab_number(app, n);
        } else {
            clear_tab_digit_hint(app);
        }
    }
}

pub(crate) fn handle_pending_tab_digit(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let (mut buf, _) = app.tab_digit.take()?;
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            clear_tab_digit_hint(app);
            Some(Vec::new())
        }
        KeyCode::Enter => {
            if let Ok(n) = buf.parse::<usize>() {
                select_tab_number(app, n);
            } else {
                clear_tab_digit_hint(app);
            }
            Some(Vec::new())
        }
        KeyCode::Backspace => {
            buf.pop();
            if buf.is_empty() {
                clear_tab_digit_hint(app);
            } else {
                app.info(format!("tab {buf}_"));
                app.tab_digit = Some((buf, app.now));
            }
            Some(Vec::new())
        }
        KeyCode::Char(c @ '0'..='9') if plain => {
            buf.push(c);
            let tabs_len = app.tabs().len();
            if let Ok(n) = buf.parse::<usize>() {
                if n >= 1 && tabs_len >= n.saturating_mul(10) {
                    app.tab_digit = Some((buf.clone(), app.now));
                    app.info(format!("tab {buf}_"));
                    return Some(Vec::new());
                }
                if n >= 1 && n <= tabs_len {
                    select_tab_number(app, n);
                    return Some(Vec::new());
                }
            }
            buf.pop();
            if let Ok(prev) = buf.parse::<usize>() {
                select_tab_number(app, prev);
            }
            press_tab_digit(app, c);
            Some(Vec::new())
        }
        _ => {
            if let Ok(n) = buf.parse::<usize>() {
                select_tab_number(app, n);
            } else {
                clear_tab_digit_hint(app);
            }
            None
        }
    }
}
