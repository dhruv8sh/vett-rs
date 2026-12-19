//! File reads, listings and atomic writes inside project roots. Pure functions over
//! [`Roots`], so tests need no daemon.

use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use vett_engine::{ErrKind, LuauType, PrimError};

use super::confine::{Roots, io_error};

/// What `fs.read` returns when `max_bytes` is absent.
pub const DEFAULT_READ: u64 = 1024 * 1024;
/// The most `fs.read` returns, whatever `max_bytes` says; also the most `fs.write` writes.
pub const MAX_READ: u64 = 8 * 1024 * 1024;
/// The most entries `fs.list` returns.
pub const MAX_LIST: usize = 10_000;

/// A file's contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct FileDto {
    /// The canonical path.
    pub path: String,
    /// The file's size.
    pub bytes: u64,
    /// The bytes read as UTF-8; `nil` when they are not text (invalid UTF-8 or NUL bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether only the first `max_bytes` were read.
    pub truncated: bool,
}

pub fn read(roots: &Roots, path: &str, max_bytes: Option<u64>) -> Result<FileDto, PrimError> {
    let real = roots.existing(path)?;
    let cap = max_bytes.unwrap_or(DEFAULT_READ).min(MAX_READ);
    let shown = real.display().to_string();
    let f = std::fs::File::open(&real).map_err(|e| io_error(&shown, &e))?;
    let meta = f.metadata().map_err(|e| io_error(&shown, &e))?;
    if !meta.is_file() {
        return Err(PrimError::invalid_args(format!("`{shown}` is not a file")));
    }
    let mut buf = Vec::new();
    f.take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| io_error(&shown, &e))?;
    let truncated = buf.len() as u64 > cap;
    buf.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    Ok(FileDto {
        path: shown,
        bytes: meta.len().max(buf.len() as u64),
        text: as_text(buf, truncated),
        truncated,
    })
}

/// UTF-8 text, or `None` for binary. A cut multi-byte character at the end of a truncated
/// read is dropped rather than making the whole read binary.
fn as_text(buf: Vec<u8>, truncated: bool) -> Option<String> {
    if buf.contains(&0) {
        return None;
    }
    match String::from_utf8(buf) {
        Ok(s) => Some(s),
        Err(e) => {
            let u = e.utf8_error();
            if truncated && u.error_len().is_none() {
                let mut b = e.into_bytes();
                b.truncate(u.valid_up_to());
                String::from_utf8(b).ok()
            } else {
                None
            }
        }
    }
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct EntryDto {
    pub name: String,
    /// `file`, `dir` or `symlink` (not followed); `other` for sockets, fifos, devices.
    pub kind: String,
    /// Bytes for files (and the link itself for symlinks); 0 for directories.
    pub size: u64,
}

/// A directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct ListingDto {
    pub path: String,
    /// Sorted by name.
    pub entries: Vec<EntryDto>,
    /// Whether more than the first 10000 entries exist.
    pub truncated: bool,
}

pub fn list(roots: &Roots, path: &str) -> Result<ListingDto, PrimError> {
    let real = roots.existing(path)?;
    let shown = real.display().to_string();
    let rd = std::fs::read_dir(&real).map_err(|e| io_error(&shown, &e))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for e in rd {
        let e = e.map_err(|e| io_error(&shown, &e))?;
        if entries.len() >= MAX_LIST {
            truncated = true;
            break;
        }
        let Ok(meta) = e.path().symlink_metadata() else {
            continue;
        };
        let ft = meta.file_type();
        let kind = if ft.is_symlink() {
            "symlink"
        } else if ft.is_dir() {
            "dir"
        } else if ft.is_file() {
            "file"
        } else {
            "other"
        };
        entries.push(EntryDto {
            name: e.file_name().to_string_lossy().into_owned(),
            kind: kind.to_string(),
            size: if ft.is_dir() { 0 } else { meta.len() },
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ListingDto {
        path: shown,
        entries,
        truncated,
    })
}

/// What `fs.write` would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct WritePreviewDto {
    pub path: String,
    pub exists: bool,
    pub old_bytes: u64,
    pub new_bytes: u64,
}

/// What `fs.write` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct WrittenDto {
    pub path: String,
    pub bytes: u64,
    pub created: bool,
}

/// Checks a write and says what it would change. Touches nothing.
pub fn write_preview(
    roots: &Roots,
    path: &str,
    text: &str,
    create: bool,
) -> Result<WritePreviewDto, PrimError> {
    if text.len() as u64 > MAX_READ {
        return Err(PrimError::invalid_args(format!(
            "the text is {} bytes; at most {MAX_READ} may be written",
            text.len()
        )));
    }
    let real = roots.for_write(path)?;
    let shown = real.display().to_string();
    let (exists, old_bytes) = match real.metadata() {
        Ok(m) if m.is_file() => (true, m.len()),
        Ok(_) => {
            return Err(PrimError::invalid_args(format!("`{shown}` is not a file")));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, 0),
        Err(e) => return Err(io_error(&shown, &e)),
    };
    if !exists && !create {
        return Err(PrimError::not_found(format!(
            "`{shown}` does not exist (pass `create = true` to create it)"
        )));
    }
    Ok(WritePreviewDto {
        path: shown,
        exists,
        old_bytes,
        new_bytes: text.len() as u64,
    })
}

/// Writes `text` atomically: a temporary file in the same directory, synced, then renamed
/// over the target. An existing file keeps its permissions.
pub fn write(roots: &Roots, path: &str, text: &str, create: bool) -> Result<WrittenDto, PrimError> {
    let p = write_preview(roots, path, text, create)?;
    let target = Path::new(&p.path);
    let dir = target
        .parent()
        .ok_or_else(|| PrimError::internal("a resolved path has no parent"))?;
    let name = target
        .file_name()
        .ok_or_else(|| PrimError::internal("a resolved path has no file name"))?
        .to_string_lossy();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = dir.join(format!(".{name}.vett-{}-{nanos}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        if p.exists {
            f.set_permissions(std::fs::metadata(target)?.permissions())?;
        }
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, target)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                PrimError::new(ErrKind::Denied, format!("`{}`: permission denied", p.path))
            }
            _ => PrimError::external(format!("`{}`: {e}", p.path)).retryable(false),
        });
    }
    Ok(WrittenDto {
        path: p.path,
        bytes: p.new_bytes,
        created: !p.exists,
    })
}

#[cfg(test)]
mod tests {
    use super::super::confine::tests::setup;
    use super::*;

    #[test]
    fn reads_text_and_reports_size() {
        let (_t, r) = setup();
        let f = read(&r, "src/lib.rs", None).unwrap();
        assert_eq!(f.text.as_deref(), Some("fn main() {}"));
        assert_eq!(f.bytes, 12);
        assert!(!f.truncated);
    }

    #[test]
    fn reads_are_capped() {
        let (t, r) = setup();
        std::fs::write(t.path().join("proj/big"), vec![b'x'; 100]).unwrap();
        let f = read(&r, "big", Some(10)).unwrap();
        assert_eq!(f.text.as_deref(), Some("xxxxxxxxxx"));
        assert_eq!((f.bytes, f.truncated), (100, true));
        let f = read(&r, "big", Some(100)).unwrap();
        assert!(!f.truncated);
        // The hard cap applies whatever is asked.
        let huge = vec![b'y'; usize::try_from(MAX_READ).unwrap() + 5];
        std::fs::write(t.path().join("proj/huge"), huge).unwrap();
        let f = read(&r, "huge", Some(u64::MAX)).unwrap();
        assert!(f.truncated);
        assert_eq!(f.text.unwrap().len() as u64, MAX_READ);
        // The default cap is 1 MiB.
        let f = read(&r, "huge", None).unwrap();
        assert_eq!(f.text.unwrap().len() as u64, DEFAULT_READ);
    }

    #[test]
    fn binary_has_no_text() {
        let (t, r) = setup();
        std::fs::write(t.path().join("proj/bin"), [0u8, 159, 146, 150]).unwrap();
        let f = read(&r, "bin", None).unwrap();
        assert_eq!((f.text, f.bytes), (None, 4));
        std::fs::write(t.path().join("proj/bad"), [b'a', 0xff, b'b']).unwrap();
        assert_eq!(read(&r, "bad", None).unwrap().text, None);
    }

    #[test]
    fn a_cut_character_does_not_make_text_binary() {
        let (t, r) = setup();
        std::fs::write(t.path().join("proj/u"), "aé").unwrap(); // 'é' is 2 bytes
        let f = read(&r, "u", Some(2)).unwrap();
        assert_eq!((f.text.as_deref(), f.truncated), (Some("a"), true));
    }

    #[test]
    fn reading_dirs_and_outside_fails() {
        let (_t, r) = setup();
        assert_eq!(
            read(&r, "src", None).unwrap_err().kind,
            ErrKind::InvalidArgs
        );
        assert_eq!(
            read(&r, "../outside/secret", None).unwrap_err().kind,
            ErrKind::Denied
        );
    }

    #[test]
    fn lists_with_kinds() {
        let (t, r) = setup();
        std::os::unix::fs::symlink(t.path().join("outside"), t.path().join("proj/ln")).unwrap();
        let l = list(&r, ".").unwrap();
        let got: Vec<_> = l
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind.as_str()))
            .collect();
        assert_eq!(got, [("ln", "symlink"), ("src", "dir")]);
        let l = list(&r, "src").unwrap();
        assert_eq!(l.entries[0].size, 12);
        assert_eq!(list(&r, "ln").unwrap_err().kind, ErrKind::Denied);
    }

    #[test]
    fn preview_touches_nothing() {
        let (t, r) = setup();
        let before = std::fs::read_dir(t.path().join("proj/src"))
            .unwrap()
            .count();
        let p = write_preview(&r, "src/lib.rs", "new text!", false).unwrap();
        assert_eq!((p.exists, p.old_bytes, p.new_bytes), (true, 12, 9));
        let p = write_preview(&r, "src/new.rs", "x", true).unwrap();
        assert!(!p.exists);
        assert_eq!(
            std::fs::read_to_string(t.path().join("proj/src/lib.rs")).unwrap(),
            "fn main() {}"
        );
        assert_eq!(
            std::fs::read_dir(t.path().join("proj/src"))
                .unwrap()
                .count(),
            before
        );
    }

    #[test]
    fn writes_atomically_and_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (t, r) = setup();
        let file = t.path().join("proj/src/lib.rs");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        let w = write(&r, "src/lib.rs", "pub fn x() {}", false).unwrap();
        assert_eq!((w.bytes, w.created), (13, false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "pub fn x() {}");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
        // No temporary file is left behind.
        let names: Vec<_> = std::fs::read_dir(t.path().join("proj/src"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["lib.rs"]);
    }

    #[test]
    fn create_is_explicit() {
        let (t, r) = setup();
        assert_eq!(
            write(&r, "src/new.rs", "x", false).unwrap_err().kind,
            ErrKind::NotFound
        );
        assert!(!t.path().join("proj/src/new.rs").exists());
        assert!(write(&r, "src/new.rs", "x", true).unwrap().created);
        assert_eq!(
            std::fs::read_to_string(t.path().join("proj/src/new.rs")).unwrap(),
            "x"
        );
    }

    #[test]
    fn writes_outside_or_through_escaping_links_are_denied() {
        let (t, r) = setup();
        std::os::unix::fs::symlink(t.path().join("outside/secret"), t.path().join("proj/ln"))
            .unwrap();
        assert_eq!(
            write(&r, "ln", "x", false).unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(
            write(&r, "../outside/secret", "x", false).unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("outside/secret")).unwrap(),
            "s3cret"
        );
        assert_eq!(
            write(&r, "src", "x", true).unwrap_err().kind,
            ErrKind::InvalidArgs
        );
    }
}
