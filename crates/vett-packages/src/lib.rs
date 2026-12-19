//! vett's first-party Luau packages, from this crate's `lua/` directory, compiled into
//! the binary. Each directory under `lua/` is one package (`lua/<name>/init.luau`).
//!
//! First-party packages use exactly the API user packages do. They do not load from the
//! binary: [`sync`] writes them into the user's package directory (`<config>/lua`), where
//! the root file (`init.luau`) decides which load.

use include_dir::{Dir, include_dir};
use vett_lua::EmbeddedFiles;

mod sync;

pub use sync::{Action, MANAGED_FILE, Status, SyncError, SyncOptions, status, sync};

static LUA: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/lua");

/// The package directories under `lua/`: those with an `init.luau` (an emptied directory
/// left behind is not a package).
pub(crate) fn packages() -> impl Iterator<Item = &'static include_dir::Dir<'static>> {
    LUA.dirs()
        .filter(|d| d.get_file(d.path().join("init.luau")).is_some())
}

/// Every first-party package.
///
/// # Panics
/// If a file under `lua/` is not UTF-8 or has a path that is not a module path; the
/// `every_file_embeds` test keeps that from shipping.
pub fn first_party() -> Vec<EmbeddedFiles> {
    packages()
        .map(|pkg| {
            let name = pkg.path().to_string_lossy().into_owned();
            let mut files = EmbeddedFiles::new(name.clone());
            let mut stack = vec![pkg];
            while let Some(d) = stack.pop() {
                stack.extend(d.dirs());
                for f in d.files() {
                    let rel = f
                        .path()
                        .strip_prefix(pkg.path())
                        .expect("inside its package");
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    let src = f
                        .contents_utf8()
                        .unwrap_or_else(|| panic!("lua/{name}/{rel} is not UTF-8"));
                    files = files
                        .with(&rel, src)
                        .unwrap_or_else(|e| panic!("lua/{name}/{rel}: {e}"));
                }
            }
            files
        })
        .collect()
}

/// Names of the first-party packages, sorted.
pub fn names() -> Vec<String> {
    let mut v: Vec<String> = packages()
        .map(|d| d.path().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_file_embeds() {
        let pkgs = super::first_party();
        assert_eq!(pkgs.len(), super::names().len());
    }

    /// The widgets live once, in the `ui` package (`require("@ui")`); no package carries
    /// its own copy.
    #[test]
    fn widgets_are_shared_not_copied() {
        assert!(super::LUA.get_file("ui/lib.luau").is_some());
        for d in super::LUA.dirs() {
            let name = d.path().to_string_lossy();
            assert!(
                d.get_file(d.path().join("ui.luau")).is_none(),
                "lua/{name}/ui.luau: use require(\"@ui\") instead of a copy"
            );
        }
    }
}
