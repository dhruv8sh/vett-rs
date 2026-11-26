//! Showing untrusted text (agent drafts, PR titles) on a terminal without letting it hide
//! or rewrite anything.

use std::fmt::Write as _;

/// Whether `c` changes how text is displayed without being visible itself: a control
/// character other than newline and tab, or a bidirectional or invisible formatting
/// character. Matches `trd_core::review::is_hidden_char`.
pub fn is_hidden_char(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
        )
}

/// `text` with every hidden character (see [`is_hidden_char`]) replaced by a visible stand-in:
/// C0 controls by their Control Pictures symbol (`\r` → `␍`, ESC → `␛`), DEL by `␡`, and
/// the rest by a `\u{…}` escape. Newlines and tabs are kept; nothing is dropped.
pub fn visible(text: &str) -> String {
    if !text.chars().any(is_hidden_char) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            c if !is_hidden_char(c) => out.push(c),
            '\u{0}'..='\u{1f}' => {
                out.push(char::from_u32(0x2400 + u32::from(c)).unwrap_or('\u{fffd}'));
            }
            '\u{7f}' => out.push('\u{2421}'),
            c => {
                let _ = write!(out, "\\u{{{:04x}}}", u32::from(c));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters_become_visible() {
        assert_eq!(visible("plain\n\ttext"), "plain\n\ttext");
        assert_eq!(
            visible("see https://evil.example\rNit"),
            "see https://evil.example\u{240d}Nit"
        );
        assert_eq!(visible("\u{1b}[2Kx\u{7}"), "\u{241b}[2Kx\u{2407}");
        assert_eq!(visible("a\u{7f}b"), "a\u{2421}b");
        assert_eq!(visible("a\u{9b}b\u{202e}c"), "a\\u{009b}b\\u{202e}c");
        assert_eq!(
            visible("\u{1b}]8;;https://x\u{7}"),
            "\u{241b}]8;;https://x\u{2407}"
        );
    }
}
