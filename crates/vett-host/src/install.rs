//! What the `vett package` commands do to the config directory. They work without a running
//! daemon; the daemon notices or is asked to reload.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use vett_api::{PackageDto, PackageState, PackagesDto};
use vett_engine::Caps;
use vett_paths::Paths;

use crate::files::{
    self, FileError, MANIFEST_FILE, Manifest, PACKAGE_CONFIG_FILE, PackageEntry, RootConfig,
};
use crate::registry::{FromRegistry, Origin, Origins};
use crate::supervisor::pin;
use crate::trust::{Grant, TrustStore, hash_file};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error("no package `{0}`")]
    Unknown(String),
    #[error("package `{0}` is already installed")]
    Exists(String),
    #[error("the checksum of `{0}` is not confirmed")]
    Unconfirmed(String),
    #[error("the checksum of `{program}` does not match: it is {got}")]
    Mismatch { program: String, got: String },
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
    /// The SHA-256 sums somebody confirmed for its programs.
    pub confirmed: BTreeSet<String>,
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
    // Records that cannot be read confirm nothing.
    let confirmed = Origins::load(paths)
        .ok()
        .and_then(|mut o| o.packages.remove(&entry.name))
        .map(|o| o.programs.into_values().collect())
        .unwrap_or_default();
    Inspected {
        entry: entry.clone(),
        dir,
        manifest,
        hash,
        confirmed,
    }
}

impl Inspected {
    /// What it asks vett for.
    pub fn grant(&self) -> Result<Grant, String> {
        let manifest = self.manifest.as_ref().map_err(Clone::clone)?;
        Grant::of(&self.dir, manifest)
    }

    /// Whether the checksum of every program in it was confirmed.
    fn is_confirmed(&self, hash: &str, grant: &Grant) -> bool {
        self.confirmed.contains(hash) && grant.plugin_sums().all(|s| self.confirmed.contains(s))
    }

    /// Whether the person approved exactly this, and its checksums were confirmed.
    fn approved(&self, trust: &TrustStore, grant: &Grant) -> bool {
        self.hash.as_ref().is_ok_and(|hash| {
            self.is_confirmed(hash, grant) && trust.allows(&self.entry.name, hash, grant)
        })
    }

    /// The state without running anything.
    pub fn dto(&self, trust: &TrustStore) -> PackageDto {
        let manifest = self.manifest.as_ref().ok();
        let caps = manifest.and_then(|m| m.caps().ok()).unwrap_or_default();
        let hash = self.hash.as_ref().ok();
        let grant = self.grant();
        let (state, error) = if !self.entry.enabled {
            (PackageState::Disabled, None)
        } else if let Err(e) = &self.hash {
            (PackageState::Broken, Some(e.clone()))
        } else if let Err(e) = &grant {
            (PackageState::Broken, Some(e.clone()))
        } else if grant.as_ref().is_ok_and(|g| self.approved(trust, g)) {
            (PackageState::Ready, None)
        } else {
            let why = if self.confirmed.is_empty() {
                "nobody confirmed the checksum of its program"
            } else if trust.get(&self.entry.name).is_some() {
                "its binary or what it asks for changed since you approved it"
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
            exec: manifest.map(|m| m.exec.clone()).unwrap_or_default(),
            plugins: manifest
                .map(|m| {
                    m.plugins
                        .iter()
                        .map(files::MethodPlugin::describe)
                        .collect()
                })
                .unwrap_or_default(),
            depends: manifest.map(|m| m.depends.clone()).unwrap_or_default(),
            adds: manifest
                .map(|m| m.adds.iter().map(files::AddEntry::describe).collect())
                .unwrap_or_default(),
            hash: hash.cloned(),
            projects: self.entry.projects.clone(),
            exports: manifest.map(|m| m.exports.clone()).unwrap_or_default(),
            tabs: serde_json::Map::new(),
            commands: Vec::new(),
            bindings: std::collections::BTreeMap::new(),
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

/// SHA-256 sums of programs, from someone who vouches for them: a registry's verified index,
/// or the person. Nothing is installed or approved without one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checksums(BTreeSet<String>);

impl Checksums {
    pub fn parse<S: AsRef<str>>(sums: impl IntoIterator<Item = S>) -> Result<Self, String> {
        sums.into_iter()
            .map(|s| {
                let s = s.as_ref().trim().to_ascii_lowercase();
                if s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()) {
                    Ok(s)
                } else {
                    Err(format!("`{s}` is no SHA-256: it has 64 hexadecimal digits"))
                }
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    fn confirm(&self, program: &str, got: &str) -> Result<(), InstallError> {
        if self.0.is_empty() {
            return Err(InstallError::Unconfirmed(program.to_owned()));
        }
        if self.0.contains(got) {
            return Ok(());
        }
        Err(InstallError::Mismatch {
            program: program.to_owned(),
            got: got.to_owned(),
        })
    }
}

/// The programs a package ships, relative to its directory, each once: its binary, then the
/// method plugins in it.
pub fn programs(manifest: &Manifest) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let plugins = manifest.plugins.iter().filter_map(|p| p.command.first());
    std::iter::once(&manifest.binary)
        .chain(plugins)
        .filter(|p| {
            let parts = Path::new(p).components();
            seen.insert(
                parts
                    .filter(|c| *c != Component::CurDir)
                    .collect::<PathBuf>(),
            )
        })
        .cloned()
        .collect()
}

/// A file copied beside its place, removed unless put there.
struct Staged {
    tmp: PathBuf,
    to: PathBuf,
}

impl Staged {
    fn copy(from: &Path, to: PathBuf, mode: u32) -> Result<Self, InstallError> {
        let parent = to.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|e| source_error(parent, e))?;
        let mut tmp = to.clone().into_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let staged = Self {
            tmp: tmp.into(),
            to,
        };
        fs::copy(from, &staged.tmp)
            .and_then(|_| fs::set_permissions(&staged.tmp, fs::Permissions::from_mode(mode)))
            .map_err(|e| source_error(from, e))?;
        Ok(staged)
    }

    fn place(self) -> Result<(), InstallError> {
        fs::rename(&self.tmp, &self.to).map_err(|e| source_error(&self.to, e))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.tmp);
    }
}

/// Copies the package in `source` (its `package.ron`, `config.ron` and programs) into the
/// config directory and lists it in `vett.ron`. It does not run until approved.
///
/// Every program must have one of `sums`; the copies are checked, before any is put in place.
/// `binary` is where the executable is now, when not beside the manifest; `registry` is where
/// it came from, if from one.
pub fn add(
    paths: &Paths,
    source: &Path,
    binary: Option<&Path>,
    projects: Vec<String>,
    replace: bool,
    sums: &Checksums,
    registry: Option<FromRegistry>,
) -> Result<Manifest, InstallError> {
    let manifest = Manifest::load(source, None)?;
    let binary = binary.map_or_else(|| source.join(&manifest.binary), Path::to_path_buf);
    if !binary.is_file() {
        return Err(source_error(&binary, "no such binary (build it first)"));
    }
    if sums.0.is_empty() {
        return Err(InstallError::Unconfirmed(manifest.binary));
    }
    files::scaffold(paths)?;
    let dir = paths.packages_dir().join(&manifest.name);
    if dir.exists() && !replace {
        return Err(InstallError::Exists(manifest.name));
    }
    let new = !dir.exists();
    let staged = stage(source, &binary, &dir, &manifest, sums);
    if staged.is_err() && new {
        // Only the empty directories staging made: it removed its files.
        let _ = fs::remove_dir_all(&dir);
    }
    let (staged, confirmed) = staged?;
    let mut origins = Origins::load(paths)?;
    origins.packages.insert(
        manifest.name.clone(),
        Origin {
            registry,
            version: manifest.version.clone(),
            programs: confirmed,
        },
    );
    // First, so an interrupted install leaves programs that do not match, never unknown ones.
    origins.save()?;
    for file in staged {
        file.place()?;
    }
    // The person's settings survive an upgrade.
    let config = source.join(PACKAGE_CONFIG_FILE);
    if config.is_file() && !dir.join(PACKAGE_CONFIG_FILE).exists() {
        Staged::copy(&config, dir.join(PACKAGE_CONFIG_FILE), 0o644)?.place()?;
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

/// The manifest and programs copied beside their places, and each program's confirmed sum.
fn stage(
    source: &Path,
    binary: &Path,
    dir: &Path,
    manifest: &Manifest,
    sums: &Checksums,
) -> Result<(Vec<Staged>, BTreeMap<String, String>), InstallError> {
    let mut staged = vec![Staged::copy(
        &source.join(MANIFEST_FILE),
        dir.join(MANIFEST_FILE),
        0o644,
    )?];
    let mut confirmed = BTreeMap::new();
    for (i, program) in programs(manifest).into_iter().enumerate() {
        let from = if i == 0 {
            binary.to_path_buf()
        } else {
            source.join(&program)
        };
        let file = Staged::copy(&from, dir.join(&program), 0o755)?;
        let got = hash_file(&file.tmp).map_err(|e| source_error(&from, e))?;
        sums.confirm(&program, &got)?;
        confirmed.insert(program, got);
        staged.push(file);
    }
    Ok((staged, confirmed))
}

/// Confirms the programs of `name` as they are on disk now, for one changed there by hand.
pub fn confirm(paths: &Paths, name: &str, sums: &Checksums) -> Result<(), InstallError> {
    let found = inspect(paths, &entry(paths, name)?);
    let manifest = found.manifest.map_err(|e| source_error(&found.dir, e))?;
    let mut confirmed = BTreeMap::new();
    for program in programs(&manifest) {
        let path = found.dir.join(&program);
        let got = hash_file(&path).map_err(|e| source_error(&path, e))?;
        sums.confirm(&program, &got)?;
        confirmed.insert(program, got);
    }
    let mut origins = Origins::load(paths)?;
    let origin = Origin {
        registry: None,
        version: manifest.version,
        programs: confirmed,
    };
    origins.packages.insert(name.to_owned(), origin);
    Ok(origins.save()?)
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
) -> Result<(Manifest, Grant, String), InstallError> {
    let found = inspect(paths, &entry(paths, name)?);
    let grant = found.grant().map_err(|e| source_error(&found.dir, e));
    let manifest = found.manifest.map_err(|e| source_error(&found.dir, e))?;
    let hash = found.hash.map_err(|e| source_error(&found.dir, e))?;
    Ok((manifest, grant?, hash))
}

/// Approves exactly what [`pending_approval`] returned, so what the person saw is what runs.
/// Refused unless the checksum of every program in it was confirmed.
pub fn approve(paths: &Paths, name: &str, hash: &str, grant: &Grant) -> Result<(), InstallError> {
    if !inspect(paths, &entry(paths, name)?).is_confirmed(hash, grant) {
        return Err(InstallError::Unconfirmed(name.to_owned()));
    }
    Ok(TrustStore::load(paths.package_trust_file())?.approve(name, hash, grant)?)
}

/// A method plugin of an approved, enabled package.
#[derive(Debug, Clone)]
pub struct ApprovedPlugin {
    pub package: String,
    pub dir: PathBuf,
    pub caps: Caps,
    pub plugin: files::MethodPlugin,
    /// A private copy of its program, exactly the approved one: a restart runs this again,
    /// whatever happened to the original.
    pub program: PathBuf,
}

/// The method plugins vett may start now, in `vett.ron` order.
pub fn method_plugins(paths: &Paths) -> Result<Vec<ApprovedPlugin>, FileError> {
    let root = RootConfig::load(paths)?;
    let trust = TrustStore::load(paths.package_trust_file())?;
    let mut out = Vec::new();
    for entry in &root.packages {
        let found = inspect(paths, entry);
        let (Ok(manifest), Ok(grant)) = (&found.manifest, found.grant()) else {
            continue;
        };
        if !entry.enabled || !found.approved(&trust, &grant) {
            continue;
        }
        let caps = manifest.caps().unwrap_or_default();
        for plugin in &manifest.plugins {
            let cache = paths.data_dir.join("package-plugins").join(&entry.name);
            let pinned = plugin
                .local_program(&found.dir)
                .ok_or_else(|| "it is not in the package".to_owned())
                .and_then(|program| {
                    let hash = hash_file(&program).map_err(|e| e.to_string())?;
                    if !grant.plugin_sums().any(|s| s == hash) {
                        return Err("its program changed since it was approved".to_owned());
                    }
                    pin(&program, &cache.join(&plugin.name), &hash)
                });
            match pinned {
                Ok(program) => out.push(ApprovedPlugin {
                    package: entry.name.clone(),
                    dir: found.dir.clone(),
                    caps,
                    plugin: plugin.clone(),
                    program,
                }),
                Err(e) => {
                    tracing::warn!(package = %entry.name, plugin = %plugin.name, "not started: {e}");
                }
            }
        }
    }
    Ok(out)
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
    let mut origins = Origins::load(paths)?;
    if purge && origins.packages.remove(name).is_some() {
        origins.save()?;
    }
    if purge && dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(|e| source_error(&dir, e))?;
    }
    Ok(())
}
