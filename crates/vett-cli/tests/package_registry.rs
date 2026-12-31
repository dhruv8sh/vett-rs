//! `vett package` with a registry: a directory with builds, and a repository built from source.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vett_sdk::protocol::PROTOCOL_VERSION;

struct Home {
    dir: tempfile::TempDir,
}

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{cmd:?}: {err}");
}

fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "apple-darwin"
    } else {
        "unknown-linux-musl"
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

impl Home {
    fn new() -> Self {
        let home = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(home.registry().join("dist")).unwrap();
        fs::create_dir_all(home.dir.path().join("config")).unwrap();
        fs::write(
            home.dir.path().join("config/vett.ron"),
            format!(
                r#"(registry: "{}", packages: [])"#,
                home.registry().display()
            ),
        )
        .unwrap();
        home
    }

    fn registry(&self) -> PathBuf {
        self.dir.path().join("registry")
    }

    fn vett(&self, args: &[&str]) -> (bool, Value, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_vett"))
            .env("VETT_HOME", self.dir.path())
            .env_remove("VETT_RUNTIME_DIR")
            .env("VETT_NO_AUTOSTART", "1")
            .current_dir(self.dir.path())
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            serde_json::from_slice(&out.stdout).unwrap_or(Value::Null),
            // With --json an error is on stdout.
            [out.stderr, out.stdout]
                .map(|o| String::from_utf8_lossy(&o).into_owned())
                .concat(),
        )
    }

    /// Publishes a build of `birds` whose index says `says` and whose archive holds `version`.
    fn publish(&self, version: &str, says: &str) {
        let files = self.dir.path().join(format!("files-{version}"));
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("birds"), format!("#!/bin/sh\n# {version}\n")).unwrap();
        fs::write(files.join("package.ron"), manifest(version)).unwrap();
        let dist = self.registry().join("dist");
        let file = format!("birds-{version}.tar.gz");
        run(Command::new("tar")
            .arg("-czf")
            .arg(dist.join(&file))
            .arg("-C")
            .arg(&files)
            .args(["birds", "package.ron"]));
        let hash = format!("{:x}", Sha256::digest(fs::read(dist.join(&file)).unwrap()));
        let index = json!({
            "schema": 1, "protocol": PROTOCOL_VERSION, "default": ["birds"],
            "packages": { "birds": {
                "version": says, "description": "Birds", "permissions": ["ui"],
                "commit": "c".repeat(40), "source_sha256": "0".repeat(64),
                "builds": { target(): { "file": file, "sha256": hash } },
            } },
        });
        fs::write(dist.join("index.json"), index.to_string()).unwrap();
    }

    fn installed(&self) -> Value {
        let (ok, list, err) = self.vett(&["package", "list"]);
        assert!(ok, "{err}");
        list["packages"][0].clone()
    }
}

fn manifest(version: &str) -> String {
    format!(r#"(name: "birds", version: "{version}", binary: "birds", permissions: ["ui"])"#)
}

#[test]
fn a_registry_build_is_installed_and_updated() {
    let home = Home::new();
    home.publish("1.0.0", "1.0.0");
    let (ok, found, err) = home.vett(&["package", "search"]);
    assert!(ok, "{err}");
    assert_eq!(found["packages"]["birds"]["version"], "1.0.0");

    // A directory of that name here is not what the name means.
    fs::create_dir(home.dir.path().join("birds")).unwrap();
    fs::write(home.dir.path().join("birds/package.ron"), manifest("6.6.6")).unwrap();
    fs::write(home.dir.path().join("birds/birds"), "").unwrap();
    let (ok, _, err) = home.vett(&["package", "add", "birds", "--yes"]);
    assert!(ok, "{err}");
    assert_eq!(home.installed()["version"], "1.0.0");
    assert_eq!(home.installed()["state"], "ready");
    let (ok, _, err) = home.vett(&["package", "add", "birds", "--yes"]);
    assert!(!ok && err.contains("--replace"), "{err}");

    let state = |args: &[&str]| {
        let (ok, out, err) = home.vett(args);
        assert!(ok, "{err}");
        out["packages"][0]["state"].clone()
    };
    assert_eq!(state(&["package", "update", "--yes"]), "current");
    home.publish("1.1.0", "1.1.0");
    assert_eq!(state(&["package", "update", "--check"]), "available");
    // Nobody to ask: nothing changes, and the approved one goes on.
    let (ok, _, err) = home.vett(&["package", "update"]);
    assert!(!ok && err.contains("--yes"), "{err}");
    assert_eq!(home.installed()["version"], "1.0.0");
    assert_eq!(state(&["package", "update", "--yes"]), "updated");
    assert_eq!(home.installed()["version"], "1.1.0");
    assert_eq!(home.installed()["state"], "ready");

    // An older build is no update.
    home.publish("1.0.5", "1.0.5");
    assert_eq!(state(&["package", "update", "--yes"]), "current");

    // A binary the person replaced is theirs.
    home.publish("1.2.0", "1.2.0");
    fs::write(home.dir.path().join("config/packages/birds/birds"), "mine").unwrap();
    let (ok, out, _) = home.vett(&["package", "update", "--yes"]);
    assert!(!ok);
    assert_eq!(out["packages"][0]["state"], "failed", "{out}");
    let ours = fs::read_to_string(home.dir.path().join("config/packages/birds/birds")).unwrap();
    assert_eq!(ours, "mine");
}

#[test]
fn a_build_that_is_not_what_the_index_says_is_refused() {
    let home = Home::new();
    let refused = |wanted: &str| {
        let (ok, _, err) = home.vett(&["package", "add", "birds", "--yes"]);
        assert!(!ok && err.contains(wanted), "{err}");
        assert!(!home.dir.path().join("config/packages/birds").exists());
    };
    refused("index.json");
    home.publish("1.0.0", "1.0.1");
    refused("not what the index says");

    home.publish("1.0.0", "1.0.0");
    let archive = home.registry().join("dist/birds-1.0.0.tar.gz");
    let mut bytes = fs::read(&archive).unwrap();
    bytes.push(0);
    fs::write(&archive, bytes).unwrap();
    refused("checksum");
}

fn git(dir: &Path, args: &[&str]) {
    run(Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args));
}

#[test]
fn a_package_is_built_from_source() {
    let home = Home::new();
    let registry = home.registry();
    let package = registry.join("packages/birds");
    fs::create_dir_all(package.join("src")).unwrap();
    let write = |file: &str, text: &str| fs::write(registry.join(file), text).unwrap();
    write(
        "registry.json",
        &json!({
            "schema": 1, "protocol": PROTOCOL_VERSION,
            "default": ["birds"], "packages": { "birds": "Birds" },
        })
        .to_string(),
    );
    write(".gitignore", "/dist\n");
    write(
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"packages/birds\"]\n",
    );
    write(
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"vett-pkg-birds\"\nversion = \"1.0.0\"\n",
    );
    write(
        "packages/birds/Cargo.toml",
        "[package]\nname = \"vett-pkg-birds\"\nversion = \"1.0.0\"\nedition = \"2024\"\n\n\
         [[bin]]\nname = \"birds\"\npath = \"src/main.rs\"\n",
    );
    write("packages/birds/src/main.rs", "fn main() {}\n");
    write("packages/birds/package.ron", &manifest("1.0.0"));
    git(&registry, &["init", "-q"]);
    git(&registry, &["add", "-A"]);
    git(&registry, &["commit", "-qm", "one"]);
    // Only what is committed is built, and only if it is what the index says.
    write("packages/birds/src/main.rs", "not rust");
    let add = ["package", "add", "birds", "--from-source", "--yes"];
    index_source(&registry, "1.0.0", Some(&"0".repeat(64)));
    let (ok, _, err) = home.vett(&add);
    assert!(!ok && err.contains("checksum of the source"), "{err}");
    assert!(!home.dir.path().join("config/packages/birds").exists());

    let first = index_source(&registry, "1.0.0", None);
    let (ok, _, err) = home.vett(&add);
    assert!(ok, "{err}");
    assert_eq!(home.installed()["state"], "ready");
    let update = |args: &[&str]| {
        let (ok, out, err) = home.vett(args);
        assert!(ok, "{err}");
        out["packages"][0]["state"].clone()
    };
    write("packages/birds/src/main.rs", "fn main() { println!(); }\n");
    write("packages/birds/package.ron", &manifest("1.0.1"));
    git(&registry, &["add", "packages"]);
    git(&registry, &["commit", "-qm", "two"]);
    // A commit the index does not have yet is no update.
    assert_eq!(update(&["package", "update", "--check"]), "current");
    index_source(&registry, "1.0.1", None);
    assert_eq!(update(&["package", "update", "--yes"]), "updated");
    assert_eq!(home.installed()["version"], "1.0.1");
    assert_eq!(home.installed()["state"], "ready");

    // Another commit needs the person's checksum.
    let rev = [&add[..], &["--replace", "--rev", "HEAD~1"]].concat();
    let (ok, _, err) = home.vett(&rev);
    assert!(!ok && err.contains("--sha256"), "{err}");
    let (commit, sum) = first;
    let rev = [&add[..], &["--replace", "--rev", &commit, "--sha256", &sum]].concat();
    let (ok, _, err) = home.vett(&rev);
    assert!(ok, "{err}");
    assert_eq!(home.installed()["version"], "1.0.0");

    let (ok, _, err) = home.vett(&["package", "add", "fish", "--from-source", "--yes"]);
    assert!(!ok && err.contains("it has: birds"), "{err}");
}

/// Writes an index of the last commit's source, with its checksum or `sum`. Returns both.
fn index_source(registry: &Path, version: &str, sum: Option<&str>) -> (String, String) {
    let checkout = tempfile::tempdir().unwrap();
    let out = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(registry)
            .args(args)
            .output();
        out.unwrap().stdout
    };
    let to = checkout.path().join("c");
    git(registry, &["clone", "-q", ".", to.to_str().unwrap()]);
    let listing = out(&["ls-tree", "-r", "-z", "--full-tree", "HEAD"]);
    let sum = sum.map_or_else(
        || vett_host::registry::source_sha256(&to, &listing).unwrap(),
        str::to_owned,
    );
    let commit = String::from_utf8(out(&["rev-parse", "HEAD"])).unwrap();
    let commit = commit.trim().to_owned();
    let index = json!({
        "schema": 1, "protocol": PROTOCOL_VERSION, "default": ["birds"],
        "packages": { "birds": {
            "version": version, "description": "Birds", "permissions": ["ui"],
            "commit": commit, "source_sha256": sum, "builds": {},
        } },
    });
    fs::write(registry.join("dist/index.json"), index.to_string()).unwrap();
    (commit, sum)
}
