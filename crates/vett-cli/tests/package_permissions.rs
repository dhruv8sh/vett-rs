//! The first-party packages may call the primitives they name: vett refuses a call whose
//! capability `package.ron` does not list, and the packages' own tests run on a fake host that
//! does not know the capabilities.

use std::fs;
use std::path::{Path, PathBuf};

use vett_engine::Caps;

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn packages_list_the_capabilities_their_primitives_need() {
    let registry = vett_daemon::prims::registry().unwrap();
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages");
    let mut found = 0;
    for name in ["dashboard", "git", "github", "rust", "settings", "tasks"] {
        let dir = packages.join(name);
        let manifest = fs::read_to_string(dir.join("package.ron")).unwrap();
        let line = manifest
            .lines()
            .find(|l| l.trim_start().starts_with("permissions:"))
            .unwrap();
        let granted = Caps::parse_all(line.split('"').skip(1).step_by(2)).unwrap();
        let mut files = Vec::new();
        sources(&dir.join("src"), &mut files);
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            // A primitive is always named by a whole string literal.
            for literal in text.split('"') {
                let Some(primitive) = registry.get(literal) else {
                    continue;
                };
                found += 1;
                assert!(
                    granted.contains(primitive.caps()),
                    "{}: `{literal}` needs {:?}, which package.ron does not list",
                    file.display(),
                    primitive.caps().names().collect::<Vec<_>>()
                );
            }
        }
    }
    assert!(
        found > 50,
        "only {found} primitives found: does this still read the sources?"
    );
}
