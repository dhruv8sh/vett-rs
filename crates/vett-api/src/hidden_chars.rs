// The one table of hidden characters, kept as identical copies in vett-core (as
// `review::is_hidden_char`) and vett-api (as `text::is_hidden_char`; vett-api cannot depend on
// vett-core, and each crate must package on its own). A vett-daemon test checks that both
// agree on every code point: edit both copies together.
// Plain Rust only: no `use`, no dependencies.

/// Whether `c` changes how text is displayed, or hides text, without being visible itself:
/// a control character other than newline and tab (Cc: carriage return, escape, bell, C1
/// controls, delete), any format character (Cf: bidi controls, zero-width characters, soft
/// hyphen, tag characters, interlinear annotations), line and paragraph separators,
/// variation selectors, and the invisible Hangul fillers and combining grapheme joiner.
pub fn is_hidden_char(c: char) -> bool {
    if c.is_control() {
        return c != '\n' && c != '\t';
    }
    matches!(
        u32::from(c),
        // Cf (Unicode 16), plus neighbouring unassigned code points in the same runs.
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            // Tag characters (all of the Tags block).
            | 0xE0000..=0xE007F
            // Line and paragraph separators (Zl, Zp).
            | 0x2028..=0x2029
            // Variation selectors, including the Mongolian free variation selectors.
            | 0x180B..=0x180F
            | 0xFE00..=0xFE0F
            | 0xE0100..=0xE01EF
            // Invisible but not Cf: combining grapheme joiner, Hangul fillers.
            | 0x034F
            | 0x115F..=0x1160
            | 0x3164
            | 0xFFA0
    )
}

/// Whether `c`, between `prev` and `next`, is hidden where it stands: as [`is_hidden_char`],
/// except that one presentation selector (U+FE0E text, U+FE0F emoji) directly after a
/// visible non-ASCII character, or after a keycap base (`0`–`9`, `#`, `*`) that U+20E3
/// follows, belongs to that character (`♻️`, `⚠️`, `1️⃣`). A selector at the start, after
/// whitespace, after another hidden character (so a second one in a row), or after plain
/// ASCII stays hidden, as do all other variation selectors: runs of them smuggle text.
pub fn is_hidden_at(prev: Option<char>, c: char, next: Option<char>) -> bool {
    if matches!(c, '\u{FE0E}' | '\u{FE0F}')
        && let Some(p) = prev
    {
        let base = if p.is_ascii() {
            matches!(p, '0'..='9' | '#' | '*') && next == Some('\u{20E3}')
        } else {
            !p.is_whitespace() && !is_hidden_char(p)
        };
        if base {
            return false;
        }
    }
    is_hidden_char(c)
}

/// Each character of `text` with whether it is hidden where it stands (see [`is_hidden_at`]).
pub fn hidden_marks(text: &str) -> impl Iterator<Item = (char, bool)> + '_ {
    let mut prev = None;
    let mut rest = text.chars().peekable();
    std::iter::from_fn(move || {
        let c = rest.next()?;
        let hidden = is_hidden_at(prev, c, rest.peek().copied());
        prev = Some(c);
        Some((c, hidden))
    })
}

/// The first character of `text` that is hidden where it stands, with its 1-based line.
pub fn first_hidden(text: &str) -> Option<(char, usize)> {
    let mut line = 1;
    for (c, hidden) in hidden_marks(text) {
        if hidden {
            return Some((c, line));
        }
        if c == '\n' {
            line += 1;
        }
    }
    None
}
