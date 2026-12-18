//! Colour for human output: only on a terminal, and never when `NO_COLOR` is set (to a
//! non-empty value, per no-color.org). Symbols carry the meaning; colour only adds to it.

use std::io::IsTerminal;

use vett_api::ReviewDto;

/// Whether stdout gets colour.
pub fn color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

/// The symbol of a review verdict and its colour: `✔` approve (green), `✘` request changes
/// (red), `●` legacy comment (yellow; shown, never produced).
pub fn verdict_symbol(verdict: &str) -> Option<(&'static str, comfy_table::Color)> {
    use comfy_table::Color;
    Some(match verdict {
        "approve" => ("✔", Color::Green),
        "request_changes" => ("✘", Color::Red),
        "comment" => ("●", Color::Yellow),
        _ => return None,
    })
}

/// The verdict symbol of a drafted or posted run with a draft.
pub fn run_verdict(run: &ReviewDto) -> Option<(&'static str, comfy_table::Color)> {
    if !matches!(run.state.as_str(), "drafted" | "posted") {
        return None;
    }
    verdict_symbol(&run.draft.as_ref()?.verdict)
}

/// `symbol`, in its colour when `color`.
pub fn paint(symbol: &str, fg: comfy_table::Color, color: bool) -> String {
    if !color {
        return symbol.to_string();
    }
    let code = match fg {
        comfy_table::Color::Green => 32,
        comfy_table::Color::Red => 31,
        comfy_table::Color::Yellow => 33,
        comfy_table::Color::DarkGrey => 90,
        _ => return symbol.to_string(),
    };
    format!("\u{1b}[{code}m{symbol}\u{1b}[0m")
}

/// `text`, bold when `color`.
pub fn bold(text: &str, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    format!("\u{1b}[1m{text}\u{1b}[0m")
}
