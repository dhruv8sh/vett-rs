//! Turns the `Cargo.toml` files of the projects into one row per crate.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use toml::{Table, Value as Toml};

/// One `Cargo.toml` found in a project.
pub(super) struct Found {
    pub(super) project: String,
    /// Absolute path of the manifest.
    pub(super) path: String,
    /// The same, relative to the project root.
    pub(super) relative: String,
    pub(super) text: String,
}

/// Whether a manifest is inside a hidden directory: tool worktrees and caches would list
/// every crate again.
pub(super) fn hidden(relative: &str) -> bool {
    relative.split('/').any(|part| part.starts_with('.'))
}

/// The `[workspace.package]` value of the nearest workspace above `of`, itself included.
fn inherited(found: &[(Found, Table)], of: &Found, key: &str) -> Option<String> {
    let dir = Path::new(&of.path).parent()?;
    found
        .iter()
        .filter(|(f, t)| f.project == of.project && t.contains_key("workspace"))
        .filter_map(|(f, t)| {
            let root = Path::new(&f.path).parent()?;
            dir.starts_with(root).then_some((root, t))
        })
        .max_by_key(|(root, _)| root.components().count())
        .and_then(|(_, t)| t.get("workspace")?.get("package")?.get(key)?.as_str())
        .map(str::to_owned)
}

/// Rows, sorted by project then crate. Manifests that are only a workspace give none; one
/// that does not parse gives a row saying so, so that it is not silently missing.
pub(super) fn rows(files: Vec<Found>) -> Vec<Value> {
    let mut broken = Vec::new();
    let mut parsed = Vec::new();
    for f in files {
        match f.text.parse::<Table>() {
            Ok(t) => parsed.push((f, t)),
            Err(_) => broken.push(f),
        }
    }
    let mut rows = BTreeMap::new();
    for (f, t) in &parsed {
        let Some(package) = t.get("package").and_then(Toml::as_table) else {
            continue;
        };
        let get = |key: &str| match package.get(key) {
            Some(Toml::String(s)) => s.clone(),
            Some(Toml::Table(t)) if t.get("workspace").and_then(Toml::as_bool) == Some(true) => {
                inherited(&parsed, f, key).unwrap_or_default()
            }
            _ => String::new(),
        };
        let name = get("name");
        // Cargo's default when a manifest leaves the version out.
        let version = if package.contains_key("version") {
            get("version")
        } else {
            "0.0.0".to_owned()
        };
        rows.insert(
            (f.project.clone(), name.clone(), f.path.clone()),
            row(f, &name, &version, &get("description"), ""),
        );
    }
    for f in &broken {
        rows.insert(
            (f.project.clone(), f.relative.clone(), f.path.clone()),
            row(f, "", "", "", "Cargo.toml does not parse"),
        );
    }
    rows.into_values().collect()
}

fn row(f: &Found, name: &str, version: &str, description: &str, problem: &str) -> Value {
    let dir = Path::new(&f.path).parent().unwrap_or(Path::new(&f.path));
    let location = f.relative.strip_suffix("Cargo.toml").unwrap_or(&f.relative);
    let location = location.trim_end_matches('/');
    let location = if location.is_empty() { "." } else { location };
    let about = if problem.is_empty() {
        description
    } else {
        problem
    };
    json!({
        "id": f.path,
        "project": f.project,
        "crate": name,
        "version": version,
        "location": location,
        "description": about,
        "broken": !problem.is_empty(),
        "path": dir.display().to_string(),
        // For a phone's cards, which show cells as they are.
        "card_name": if name.is_empty() { location } else { name },
        "card_about": if about.is_empty() { "no description" } else { about },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(project: &str, relative: &str, text: &str) -> Found {
        Found {
            project: project.into(),
            path: format!("/p/{project}/{relative}"),
            relative: relative.into(),
            text: text.into(),
        }
    }

    #[test]
    fn lists_crates_with_inherited_versions() {
        let rows = rows(vec![
            found(
                "a",
                "Cargo.toml",
                "[workspace]\n[workspace.package]\nversion = \"1.2.3\"",
            ),
            found(
                "a",
                "x/Cargo.toml",
                "[package]\nname = \"x\"\nversion.workspace = true",
            ),
            found("b", "Cargo.toml", "[package]\nname = \"solo\""),
            found("b", "bad/Cargo.toml", "[package"),
        ]);
        let got: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r["crate"].clone(),
                    r["version"].clone(),
                    r["location"].clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (json!("x"), json!("1.2.3"), json!("x")),
                (json!(""), json!(""), json!("bad")),
                (json!("solo"), json!("0.0.0"), json!(".")),
            ]
        );
    }

    #[test]
    fn hidden_directories_are_skipped() {
        assert!(hidden(".worktrees/x/Cargo.toml"));
        assert!(!hidden("crates/x/Cargo.toml"));
    }
}
