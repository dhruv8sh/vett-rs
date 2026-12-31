//! Answers to what a program asks its terminal. Shells such as fish wait for them.

/// Red, green and blue.
pub type Rgb = [u8; 3];

/// Answers the queries in `chunk`: primary and secondary device attributes, status and cursor
/// position reports, `XTVERSION`, mode queries (as unknown) and the text and background
/// colours. `pending` keeps a sequence split across reads; `cursor` is (row, column) from 0,
/// after `chunk`.
pub fn replies(
    pending: &mut Vec<u8>,
    chunk: &[u8],
    cursor: (u16, u16),
    colors: (Rgb, Rgb),
) -> Vec<u8> {
    let mut data = std::mem::take(pending);
    data.extend_from_slice(chunk);
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if data[i] != 0x1b {
            i += 1;
            continue;
        }
        match data.get(i + 1) {
            None => {
                *pending = data[i..].to_vec();
                break;
            }
            Some(b'[') => {
                let Some(end) = data[i + 2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                    if data.len() - i < 64 {
                        *pending = data[i..].to_vec();
                    }
                    break;
                };
                let last = i + 2 + end;
                csi(&data[i + 2..last], data[last], cursor, &mut out);
                i = last + 1;
            }
            Some(b']') => {
                let body = &data[i + 2..];
                let bell = body.iter().position(|b| *b == 0x07);
                let st = body.windows(2).position(|w| w == b"\x1b\\");
                let Some(end) = bell.into_iter().chain(st).min() else {
                    if body.len() < 64 {
                        *pending = data[i..].to_vec();
                    }
                    break;
                };
                osc(&body[..end], colors, &mut out);
                i += 3 + end;
            }
            Some(_) => i += 2,
        }
    }
    out
}

fn csi(params: &[u8], last: u8, (row, col): (u16, u16), out: &mut Vec<u8>) {
    match (params, last) {
        (b"" | b"0", b'c') => out.extend_from_slice(b"\x1b[?62;22c"),
        (b">" | b">0", b'c') => out.extend_from_slice(b"\x1b[>1;10;0c"),
        (b"5", b'n') => out.extend_from_slice(b"\x1b[0n"),
        (b"6", b'n') => out.extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes()),
        (b">" | b">0", b'q') => out.extend_from_slice(b"\x1bP>|vett\x1b\\"),
        (p, b'p') if p.starts_with(b"?") && p.ends_with(b"$") => {
            out.extend_from_slice(b"\x1b[");
            out.extend_from_slice(&p[..p.len() - 1]);
            out.extend_from_slice(b";0$y");
        }
        _ => {}
    }
}

fn osc(body: &[u8], (text, background): (Rgb, Rgb), out: &mut Vec<u8>) {
    let (n, c) = match body {
        b"10;?" => (10, text),
        b"11;?" => (11, background),
        _ => return,
    };
    let twice = |v: u8| format!("{v:02x}{v:02x}");
    let rgb = c.map(twice).join("/");
    out.extend_from_slice(format!("\x1b]{n};rgb:{rgb}\x1b\\").as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_answered_even_when_split() {
        let mut p = Vec::new();
        let mut ask = |chunk: &[u8], cursor| {
            let colors = ([255; 3], [0; 3]);
            String::from_utf8(replies(&mut p, chunk, cursor, colors)).unwrap()
        };
        assert_eq!(ask(b"hi\x1b[c", (0, 0)), "\x1b[?62;22c");
        assert_eq!(ask(b"\x1b[6n", (2, 4)), "\x1b[3;5R");
        assert_eq!(ask(b"x\x1b[", (0, 0)), "");
        assert_eq!(ask(b">0q", (0, 0)), "\x1bP>|vett\x1b\\");
        assert_eq!(ask(b"\x1b[?2026$p", (0, 0)), "\x1b[?2026;0$y");
        let black = "\x1b]11;rgb:0000/0000/0000\x1b\\";
        assert_eq!(ask(b"\x1b]11;?\x07", (0, 0)), black);
        assert_eq!(ask(b"\x1b[31mred\x1b[0m", (0, 0)), "");
    }
}
