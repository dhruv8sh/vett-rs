//! Where nextest writes its `JUnit` reports, by a project's `.config/nextest.toml`.

use std::path::{Path, PathBuf};

use toml::{Table, Value};

/// One report a workspace is configured to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) profile: String,
    /// Relative to the workspace root, unless the configuration says otherwise.
    pub(super) path: PathBuf,
}

/// Nextest's own `store.dir`. It does not follow Cargo's target directory.
const STORE: &str = "target/nextest";

fn junit_path<'a>(profiles: &'a Table, name: &str) -> Option<&'a str> {
    let junit = profiles.get(name)?.get("junit")?;
    junit.get("path")?.as_str().filter(|p| !p.is_empty())
}

/// The `junit.path` a profile has: its own, else that of the profiles it inherits from,
/// else that of `default`.
fn effective<'a>(profiles: &'a Table, name: &'a str) -> Option<&'a str> {
    let mut at = name;
    // A cycle, which nextest refuses, ends with the profiles.
    for _ in 0..=profiles.len() {
        if let Some(path) = junit_path(profiles, at) {
            return Some(path);
        }
        match profiles.get(at).and_then(|p| p.get("inherits")) {
            Some(Value::String(parent)) => at = parent,
            _ => break,
        }
    }
    junit_path(profiles, "default")
}

/// The reports `text` (a `nextest.toml`) turns on: one per profile, as a run writes that of
/// its own profile only.
pub(super) fn reports(text: &str) -> Result<Vec<Report>, toml::de::Error> {
    let config: Table = text.parse()?;
    let store = config
        .get("store")
        .and_then(|s| s.get("dir"))
        .and_then(Value::as_str)
        .unwrap_or(STORE);
    let Some(profiles) = config.get("profile").and_then(Value::as_table) else {
        return Ok(Vec::new());
    };
    Ok(profiles
        .keys()
        .filter_map(|name| {
            Some(Report {
                profile: name.clone(),
                path: Path::new(store).join(name).join(effective(profiles, name)?),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<(String, String)> {
        reports(text)
            .unwrap()
            .into_iter()
            .map(|r| (r.profile, r.path.display().to_string()))
            .collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_owned(), b.to_owned())
    }

    #[test]
    fn only_profiles_with_a_path_have_a_report() {
        assert_eq!(paths(""), []);
        assert_eq!(paths("[profile.default]\nretries = 2"), []);
        assert_eq!(
            paths("[profile.ci.junit]\npath = \"junit.xml\"\n[profile.dev]\nretries = 1"),
            [pair("ci", "target/nextest/ci/junit.xml")]
        );
        assert!(reports("[profile").is_err());
    }

    #[test]
    fn profiles_inherit_the_path_and_the_store_can_move() {
        let text = r#"
            store.dir = "out"
            [profile.default.junit]
            path = "junit.xml"
            [profile.ci]
            retries = 2
            [profile.base.junit]
            path = "sub/base.xml"
            [profile.child]
            inherits = "base"
            [profile.loop]
            inherits = "loop"
        "#;
        assert_eq!(
            paths(text),
            [
                pair("base", "out/base/sub/base.xml"),
                pair("child", "out/child/sub/base.xml"),
                pair("ci", "out/ci/junit.xml"),
                pair("default", "out/default/junit.xml"),
                pair("loop", "out/loop/junit.xml"),
            ]
        );
    }
}
