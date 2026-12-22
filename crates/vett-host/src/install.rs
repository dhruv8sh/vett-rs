//! What the `vett package` commands do to the config directory. They work without a running
//! daemon; the daemon notices or is asked to reload.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use vett_api::{PackageDto, PackageState, PackagesDto};
use vett_engine::Caps;
use vett_paths::Paths;

use crate::files::{
    self, FileError, MANIFEST_FILE, Manifest, PACKAGE_CONFIG_FILE, PackageEntry, RootConfig,
};
use crate::trust::{TrustStore, hash_file};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error("no package `{0}`")]
    Unknown(String),
    #[error("package `{0}` is already installed")]
    Exists(String),
    #[error("{}: {message}", path.display())]
    Source { path: PathBuf, message: String },
}

fn source_error(path: &Path, message: impl std::fmt::Display) -> InstallError {
    InstallError::Source {
        path: path.to_path_buf(),
        message: message.to_string(),
    }
}

/// An installed package as it is on disk, read without running it.
#[derive(Debug, Clone)]
pub struct Inspected {
    pub entry: PackageEntry,
    pub dir: PathBuf,
    pub manifest: Result<Manifest, String>,
    /// The binary's hash, or why it cannot be read.
    pub hash: Result<String, String>,
}

pub fn inspect(paths: &Paths, entry: &PackageEntry) -> Inspected {
    let dir = paths.packages_dir().join(&entry.name);
    let manifest = Manifest::load(&dir, Some(&entry.name)).map_err(|e| e.to_string());
    let hash = match &manifest {
        Ok(m) => {
            let binary = dir.join(&m.binary);
            hash_file(&binary).map_err(|e| format!("{}: {e}", binary.display()))
        }
        Err(e) => Err(e.clone()),
    };
    Inspected {
        entry: entry.clone(),
        dir,
        manifest,
        hash,
    }
}

impl Inspected {
    /// The state without running anything.
    pub fn dto(&self, trust: &TrustStore) -> PackageDto {
        let manifest = self.manifest.as_ref().ok();
        let caps = manifest.and_then(|m| m.caps().ok()).unwrap_or_default();
        let hash = self.hash.as_ref().ok();
        let (state, error) = if !self.entry.enabled {
            (PackageState::Disabled, None)
        } else if let Err(e) = &self.hash {
            (PackageState::Broken, Some(e.clone()))
        } else if hash.is_some_and(|h| trust.allows(&self.entry.name, h, caps)) {
            (PackageState::Ready, None)
        } else {
            let why = if trust.get(&self.entry.name).is_some() {
                "its binary or permissions changed since you approved it"
            } else {
                "not approved yet"
            };
            (
                PackageState::NeedsApproval,
                Some(format!(
                    "{why}: run `vett package trust {}`",
                    self.entry.name
                )),
            )
        };
        PackageDto {
            name: self.entry.name.clone(),
            version: manifest.map(|m| m.version.clone()).unwrap_or_default(),
            state,
            error,
            permissions: caps.names().map(str::to_owned).collect(),
            approved: trust
                .get(&self.entry.name)
                .map(|a| a.permissions.clone())
                .unwrap_or_default(),
            hash: hash.cloned(),
            projects: self.entry.projects.clone(),
            exports: manifest.map(|m| m.exports.clone()).unwrap_or_default(),
            tabs: serde_json::Map::new(),
            commands: Vec::new(),
        }
    }
}

/// Every package of `vett.ron`, from disk alone (no daemon).
pub fn list(paths: &Paths) -> Result<PackagesDto, FileError> {
    let root = RootConfig::load(paths)?;
    let trust = TrustStore::load(paths.package_trust_file())?;
    Ok(PackagesDto {
        generation: 0,
        packages: root
            .packages
            .iter()
            .map(|e| inspect(paths, e).dto(&trust))
            .collect(),
        diagnostics: Vec::new(),
    })
}

/// Copies the package in `source` (its `package.ron`, `config.ron` and binary) into the
/// config directory and lists it in `vett.ron`. It does not run until approved.
/// `binary` is where the executable is now, when not beside the manifest.
pub fn add(
    paths: &Paths,
    source: &Path,
    binary: Option<&Path>,
    projects: Vec<String>,
    replace: bool,
) -> Result<Manifest, InstallError> {
    let manifest = Manifest::load(source, None)?;
    let binary = binary.map_or_else(|| source.join(&manifest.binary), Path::to_path_buf);
    if !binary.is_file() {
        return Err(source_error(&binary, "no such binary (build it first)"));
    }
    files::scaffold(paths)?;
    let dir = paths.packages_dir().join(&manifest.name);
    if dir.exists() && !replace {
        return Err(InstallError::Exists(manifest.name));
    }
    let target = dir.join(&manifest.binary);
    let parent = target.parent().unwrap_or(&dir);
    fs::create_dir_all(parent).map_err(|e| source_error(parent, e))?;
    copy_atomic(&binary, &target, 0o755)?;
    copy_atomic(&source.join(MANIFEST_FILE), &dir.join(MANIFEST_FILE), 0o644)?;
    // The person's settings survive an upgrade.
    let config = source.join(PACKAGE_CONFIG_FILE);
    if config.is_file() && !dir.join(PACKAGE_CONFIG_FILE).exists() {
        copy_atomic(&config, &dir.join(PACKAGE_CONFIG_FILE), 0o644)?;
    }
    files::add_entry(
        paths,
        &PackageEntry {
            name: manifest.name.clone(),
            enabled: true,
            projects,
        },
    )?;
    Ok(manifest)
}

fn copy_atomic(from: &Path, to: &Path, mode: u32) -> Result<(), InstallError> {
    let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
    fs::copy(from, &tmp)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)))
        .and_then(|()| fs::rename(&tmp, to))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            source_error(from, e)
        })
}

fn entry(paths: &Paths, name: &str) -> Result<PackageEntry, InstallError> {
    RootConfig::load(paths)?
        .packages
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| InstallError::Unknown(name.to_owned()))
}

/// What approving `name` would approve.
pub fn pending_approval(
    paths: &Paths,
    name: &str,
) -> Result<(Manifest, Caps, String), InstallError> {
    let found = inspect(paths, &entry(paths, name)?);
    let manifest = found.manifest.map_err(|e| source_error(&found.dir, e))?;
    let hash = found.hash.map_err(|e| source_error(&found.dir, e))?;
    let caps = manifest.caps().map_err(|e| source_error(&found.dir, e))?;
    Ok((manifest, caps, hash))
}

/// Approves exactly what [`pending_approval`] returned, so what the person saw is what runs.
pub fn approve(paths: &Paths, name: &str, hash: &str, caps: Caps) -> Result<(), InstallError> {
    Ok(TrustStore::load(paths.package_trust_file())?.approve(name, hash, caps)?)
}

/// Removes the entry from `vett.ron` and the approval; with `purge`, the directory too.
pub fn remove(paths: &Paths, name: &str, purge: bool) -> Result<(), InstallError> {
    files::check_name(name).map_err(|_| InstallError::Unknown(name.to_owned()))?;
    let listed = files::remove_entry(paths, name)?;
    let dir = paths.packages_dir().join(name);
    if !(listed || purge && dir.is_dir()) {
        return Err(InstallError::Unknown(name.to_owned()));
    }
    TrustStore::load(paths.package_trust_file())?.forget(name)?;
    if purge && dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(|e| source_error(&dir, e))?;
    }
    Ok(())
}
