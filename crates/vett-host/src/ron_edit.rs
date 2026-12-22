//! Small textual edits to RON files, so adding or removing a package keeps the person's
//! comments and layout. Callers parse the result before writing it.

/// A `[...]` or `{...}` in the text: the offsets of its brackets.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Block {
    pub open: usize,
    pub close: usize,
}

/// Bytes that are code: not inside a comment, string or char literal. Returns the offset
/// and byte of each.
fn code(text: &str) -> Vec<(usize, u8)> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                while i < b.len() {
                    if b[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                out.push((i, b'"'));
                let hashes = b[..i].iter().rev().take_while(|c| **c == b'#').count();
                let raw = i > hashes && b[i - hashes - 1] == b'r';
                i += 1;
                while i < b.len() {
                    if !raw && b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == b'"'
                        && (!raw || b[i + 1..].iter().take_while(|c| **c == b'#').count() >= hashes)
                    {
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'\'' => {
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            c => {
                out.push((i, c));
                i += 1;
            }
        }
    }
    out
}

fn matching(code: &[(usize, u8)], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (off, c) in &code[open..] {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(*off);
                }
            }
            _ => {}
        }
    }
    None
}

/// The block that is the value of field `key` of the outermost struct.
pub(crate) fn field_block(text: &str, key: &str) -> Option<Block> {
    let code = code(text);
    let mut depth = 0i32;
    for (i, (off, c)) in code.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth != 1 || !text[*off..].starts_with(key) {
            continue;
        }
        let before = text[..*off].chars().next_back();
        if before.is_some_and(|p| p.is_alphanumeric() || p == '_') {
            continue;
        }
        let mut rest = code[i + key.len()..]
            .iter()
            .enumerate()
            .filter(|(_, (_, c))| !c.is_ascii_whitespace());
        if rest.next().is_some_and(|(_, (_, c))| *c == b':')
            && let Some((n, (open, c))) = rest.next()
            && matches!(c, b'[' | b'{' | b'(')
        {
            return Some(Block {
                open: *open,
                close: matching(&code, i + key.len() + n)?,
            });
        }
    }
    None
}

/// The closing offset of the outermost struct.
fn root_close(text: &str) -> Option<usize> {
    code(text)
        .into_iter()
        .rev()
        .find(|(_, c)| *c == b')')
        .map(|(o, _)| o)
}

/// Whether the last code byte before `end` leaves a list needing a comma.
fn needs_comma(text: &str, end: usize) -> Option<usize> {
    code(&text[..end])
        .into_iter()
        .rev()
        .find(|(_, c)| !c.is_ascii_whitespace())
        .filter(|(_, c)| !matches!(c, b',' | b'[' | b'{' | b'('))
        .map(|(o, c)| {
            // A string is represented by its opening quote: the comma goes after it.
            if c == b'"' {
                end_of_string(text, o)
            } else {
                o + 1
            }
        })
}

fn end_of_string(text: &str, open: usize) -> usize {
    let b = text.as_bytes();
    let mut i = open + 1;
    while i < b.len() && b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

/// `text` with `entry` on its own line at the end of the block closing at `close`.
fn insert_before(text: &str, close: usize, entry: &str) -> String {
    let mut out = text.to_owned();
    let line = out[..close].rfind('\n').map_or(0, |n| n + 1);
    let indent: String = out[line..close]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    if out[line..close].trim().is_empty() {
        out.insert_str(line, &format!("{indent}    {entry},\n"));
    } else {
        out.insert_str(close, &format!("\n{indent}    {entry},\n{indent}"));
    }
    if let Some(at) = needs_comma(text, close) {
        out.insert(at, ',');
    }
    out
}

/// Appends `entry` to the list or map field `key`, creating it (with `brackets`) when the
/// struct has none.
pub(crate) fn append(text: &str, key: &str, brackets: (char, char), entry: &str) -> Option<String> {
    if let Some(block) = field_block(text, key) {
        return Some(insert_before(text, block.close, entry));
    }
    let close = root_close(text)?;
    let field = format!(
        "{key}: {}\n        {entry},\n    {}",
        brackets.0, brackets.1
    );
    Some(insert_before(text, close, &field))
}

/// Appends `entries` (whole lines, each ending in a comma) to a file that is one map.
pub(crate) fn append_root(text: &str, entries: &str) -> Option<String> {
    let close = code(text)
        .into_iter()
        .rev()
        .find(|(_, c)| *c == b'}')
        .map(|(o, _)| o)?;
    let line = text[..close].rfind('\n').map_or(0, |n| n + 1);
    let at = if text[line..close].trim().is_empty() {
        line
    } else {
        close
    };
    let mut out = text.to_owned();
    out.insert_str(at, entries);
    if let Some(comma) = needs_comma(text, close) {
        out.insert(comma, ',');
    }
    Some(out)
}

/// Removes the elements of list field `key` for which `drop` returns true (given the
/// element's text, comments before it excluded).
pub(crate) fn remove(text: &str, key: &str, drop: impl Fn(&str) -> bool) -> Option<String> {
    let block = field_block(text, key)?;
    let code = code(text);
    let mut depth = 0i32;
    let mut start = None;
    let mut spans = Vec::new();
    let mut last = block.open;
    for (off, c) in code
        .iter()
        .filter(|(o, _)| *o > block.open && *o <= block.close)
    {
        let end_of_list = *off == block.close;
        if depth == 0 && (*c == b',' || end_of_list) {
            if let Some(s) = start.take() {
                let end = if end_of_list { last + 1 } else { *off + 1 };
                spans.push((s, end));
            }
            continue;
        }
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if !c.is_ascii_whitespace() {
            start.get_or_insert(*off);
            last = *off;
        }
    }
    let mut out = text.to_owned();
    for (s, e) in spans.into_iter().rev() {
        if !drop(text[s..e].trim_end_matches(',').trim()) {
            continue;
        }
        let line = out[..s].rfind('\n').map_or(0, |n| n + 1);
        let alone = out[line..s].trim().is_empty()
            && out[e..]
                .split('\n')
                .next()
                .is_some_and(|r| r.trim().is_empty());
        if alone {
            let next = out[e..].find('\n').map_or(out.len(), |n| e + n + 1);
            out.replace_range(line..next, "");
        } else {
            out.replace_range(s..e, "");
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"// packages: [ not this one ]
(
    keymaps: "key)ma[ps.ron", // ]
    /* packages: [ */
    packages: [
        // the reviews tab
        (name: "reviews", enabled: true, projects: ["a,b"]),
        (name: "tasks")
    ],
)
"#;

    #[test]
    fn appends_after_the_last_element_keeping_comments() {
        let out = append(DOC, "packages", ('[', ']'), r#"(name: "new")"#).unwrap();
        assert!(
            out.contains("(name: \"tasks\"),\n        (name: \"new\"),\n    ],"),
            "{out}"
        );
        assert!(out.contains("// the reviews tab"));
    }

    #[test]
    fn creates_a_missing_field() {
        let out = append("(a: 1)", "packages", ('[', ']'), "2").unwrap();
        assert!(out.starts_with("(a: 1,"), "{out}");
        assert!(out.contains("packages: [") && out.contains('2'), "{out}");
        ron::from_str::<ron::Value>(&out).unwrap();
    }

    #[test]
    fn removes_one_element() {
        let out = remove(DOC, "packages", |e| e.contains("\"reviews\"")).unwrap();
        assert!(!out.contains("name: \"reviews\""), "{out}");
        assert!(out.contains("name: \"tasks\""));
        let out = remove(DOC, "packages", |e| e.contains("\"tasks\"")).unwrap();
        assert!(!out.contains("tasks") && out.contains("reviews"), "{out}");
        ron::from_str::<ron::Value>(&out).unwrap();
    }
}
