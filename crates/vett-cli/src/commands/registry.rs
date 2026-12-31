//! Getting packages from a registry: its verified build for this machine, or a build here
//! from its source.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tempfile::TempDir;
use tokio::process::Command;
use vett_api::{ErrorBody, ErrorCode};
use vett_host::files::{Manifest, RootConfig};
use vett_host::install::{Checksums, programs};
use vett_host::registry::{
    FromRegistry, INDEX_FILE, Index, Listed, PUBLISH_WORKFLOW, Registry, source_sha256,
};
use vett_host::trust::hash_file;
use vett_sdk::protocol::PROTOCOL_VERSION;

use super::update::{download, git, release_target, run_cmd};
use crate::ctx::Ctx;

/// A package ready to install.
pub struct Fetched {
    /// Holds `source`; removed when dropped.
    _work: TempDir,
    /// The directory with `package.ron`.
    pub source: PathBuf,
    pub binary: PathBuf,
    pub manifest: Manifest,
    /// Of every program in it: read from an archive or built from a source whose own
    /// checksum was confirmed.
    pub sums: Checksums,
    /// The binary's.
    pub hash: String,
    pub from: FromRegistry,
}

pub fn invalid(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Invalid, message)
}

/// The registry named on the command line, else the one in `vett.ron`.
pub fn chosen(ctx: &Ctx, named: Option<&str>) -> Result<Registry, ErrorBody> {
    let usage = |e| ErrorBody::new(ErrorCode::Usage, e);
    if let Some(text) = named {
        return Registry::parse(text).map_err(usage);
    }
    let mut text = RootConfig::load(&ctx.paths)
        .map_err(|e| invalid(e.to_string()))?
        .registry;
    if text.starts_with('.') {
        // Beside vett.ron, never whatever is in the directory vett runs in.
        text = ctx.paths.config_dir.join(text).display().to_string();
    }
    Registry::parse(&text).map_err(usage)
}

fn work_dir(ctx: &Ctx) -> Result<TempDir, ErrorBody> {
    let base = ctx.paths.data_dir.join("package-build");
    std::fs::create_dir_all(&base)
        .and_then(|()| tempfile::Builder::new().prefix("work-").tempdir_in(&base))
        .map_err(|e| ErrorBody::internal(format!("cannot use {}: {e}", base.display())))
}

fn unchanged(e: ErrorBody) -> ErrorBody {
    e.with_hint("nothing was installed")
}

/// The registry's index. From GitHub, only once its attestation holds: the checksums of
/// everything else are in it.
pub async fn index(ctx: &Ctx, registry: &Registry) -> Result<Index, ErrorBody> {
    let work = work_dir(ctx)?;
    let path = match registry {
        Registry::GitHub(repo) => {
            let to = work.path().join(INDEX_FILE);
            download(&Registry::release_url(repo, INDEX_FILE), &to)
                .await
                .map_err(|e| {
                    e.with_hint(format!(
                        "{repo} may have published nothing for this vett yet"
                    ))
                })?;
            attested(repo, &to).await?;
            to
        }
        Registry::Local(dir) => dir.join("dist").join(INDEX_FILE),
    };
    let text = std::fs::read_to_string(&path).map_err(|e| {
        ErrorBody::new(ErrorCode::NotFound, format!("{}: {e}", path.display()))
            .with_hint("the registry has no index: `cargo xtask index` there writes it")
    })?;
    Index::parse(&text).map_err(|e| invalid(format!("{registry}: {e}")))
}

pub fn listed<'a>(
    registry: &Registry,
    index: &'a Index,
    name: &str,
) -> Result<&'a Listed, ErrorBody> {
    index.packages.get(name).ok_or_else(|| {
        let has: Vec<&str> = index.packages.keys().map(String::as_str).collect();
        ErrorBody::new(
            ErrorCode::NotFound,
            format!("{registry} has no package `{name}`"),
        )
        .with_hint(format!("it has: {}", has.join(", ")))
    })
}

/// The registry's build of `name` for this machine, once its checksum and (from GitHub) its
/// attestation hold.
pub async fn built(
    ctx: &Ctx,
    registry: &Registry,
    index: &Index,
    name: &str,
) -> Result<Fetched, ErrorBody> {
    let listed = listed(registry, index, name)?;
    let build = release_target()
        .and_then(|t| listed.builds.get(t))
        .ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::NotFound,
                format!("{registry} has no build of `{name}` for this machine"),
            )
            .with_hint(format!(
                "build it here: vett package add {name} --from-source"
            ))
        })?;
    let work = work_dir(ctx)?;
    let archive = match registry {
        Registry::GitHub(repo) => {
            let to = work.path().join(&build.file);
            eprintln!("vett: downloading {name} {} from {repo}", listed.version);
            download(&Registry::release_url(repo, &build.file), &to)
                .await
                .map_err(unchanged)?;
            to
        }
        // Copied first, so what is unpacked is what was checked.
        Registry::Local(dir) => {
            let from = dir.join("dist").join(&build.file);
            let to = work.path().join(&build.file);
            std::fs::copy(&from, &to)
                .map_err(|e| unchanged(invalid(format!("{}: {e}", from.display()))))?;
            to
        }
    };
    let got = hash_file(&archive).map_err(|e| invalid(format!("{}: {e}", archive.display())))?;
    if !got.eq_ignore_ascii_case(&build.sha256) {
        return Err(unchanged(invalid(format!(
            "the checksum of {} does not match: expected {}, got {got}",
            build.file, build.sha256
        ))));
    }
    if let Registry::GitHub(repo) = registry {
        attested(repo, &archive).await?;
    }
    let source = work.path().join("unpacked");
    std::fs::create_dir(&source)
        .map_err(|e| ErrorBody::internal(format!("{}: {e}", source.display())))?;
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(&archive).arg("-C").arg(&source);
    run_cmd(tar, &format!("unpacking {}", build.file))
        .await
        .map_err(unchanged)?;
    let manifest = Manifest::load(&source, Some(name)).map_err(|e| invalid(e.to_string()))?;
    let sorted = |list: &[String]| {
        let mut list = list.to_vec();
        list.sort();
        list
    };
    if manifest.version != listed.version.to_string()
        || sorted(&manifest.permissions) != sorted(&listed.permissions)
    {
        return Err(unchanged(invalid(format!(
            "the package.ron in {} is not what the index says",
            build.file
        ))));
    }
    let binary = source.join(&manifest.binary);
    finish(
        work,
        source,
        binary,
        manifest,
        registry,
        listed.commit.clone(),
        false,
    )
}

/// Checks that the registry's own publish workflow made `file`, from its main branch and on
/// GitHub's machines.
async fn attested(repo: &str, file: &Path) -> Result<(), ErrorBody> {
    let mut gh = Command::new("gh");
    gh.args(["attestation", "verify"])
        .arg(file)
        .args(["--hostname", "github.com", "--repo", repo])
        .args(["--source-ref", "refs/heads/main"])
        .args(["--deny-self-hosted-runners", "--signer-workflow"])
        .arg(format!("{repo}/{PUBLISH_WORKFLOW}"));
    run_cmd(gh, &format!("verifying that {repo} published this"))
        .await
        .map_err(|e| {
            e.with_hint("nothing was installed. This needs `gh`, signed in (`gh auth login`)")
        })
}

/// What to build: a commit, and what [`source_sha256`] has to be there.
pub struct Source {
    pub rev: String,
    pub sha256: String,
}

/// Builds `name` on this machine from `source`, once the checksum of what was checked out
/// holds. What it depends on is pinned by the `Cargo.lock` in there.
///
/// Building runs the build scripts of the package and of what it depends on.
pub async fn from_source(
    ctx: &Ctx,
    registry: &Registry,
    name: &str,
    source: &Source,
) -> Result<Fetched, ErrorBody> {
    let work = work_dir(ctx)?;
    let checkout = work.path().join("source");
    let failed = |e: std::io::Error| ErrorBody::internal(format!("{}: {e}", checkout.display()));
    std::fs::create_dir(&checkout).map_err(failed)?;
    eprintln!("vett: fetching {} of {registry}", source.rev);
    let steps: [&[&str]; 3] = [
        &["init", "--quiet"],
        &[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--",
            &registry.clone_url(),
            &source.rev,
        ],
        &["checkout", "--quiet", "--detach", "FETCH_HEAD"],
    ];
    for args in steps {
        let mut cmd = git(&checkout);
        // The files as they are in the repository, whatever this person's git does to them.
        cmd.args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.attributesFile=/dev/null",
        ])
        .env("GIT_ATTR_NOSYSTEM", "1")
        .args(args);
        run_cmd(cmd, &format!("fetching {} of {registry}", source.rev))
            .await
            .map_err(unchanged)?;
    }
    let commit = output(git(&checkout).args(["rev-parse", "HEAD"])).await?;
    let commit = String::from_utf8_lossy(&commit).trim().to_owned();
    let listing =
        output(git(&checkout).args(["ls-tree", "-r", "-z", "--full-tree", "HEAD"])).await?;
    let got = source_sha256(&checkout, &listing).map_err(|e| unchanged(invalid(e)))?;
    if !got.eq_ignore_ascii_case(&source.sha256) {
        return Err(unchanged(invalid(format!(
            "the checksum of the source at {commit} does not match: expected {}, got {got}",
            source.sha256
        ))));
    }
    let dir = checkout.join("packages").join(name);
    let manifest = Manifest::load(&dir, Some(name)).map_err(|e| invalid(e.to_string()))?;

    eprintln!(
        "vett: building {name} {} (this takes a while)",
        manifest.version
    );
    // Its own target directory: nothing an earlier build left can end up in this one.
    let target = work.path().join("target");
    let mut cargo = Command::new("cargo");
    cargo
        .args(["build", "--release", "--locked", "-p"])
        .arg(format!("vett-pkg-{name}"))
        .current_dir(&checkout)
        .env_remove("CARGO_BUILD_TARGET")
        .env("CARGO_BUILD_BUILD_DIR", &target)
        .env("CARGO_TARGET_DIR", &target);
    run_cmd(cargo, &format!("building {name}"))
        .await
        .map_err(|e| {
            e.with_hint("nothing was installed. Building needs Rust: https://rustup.rs")
        })?;
    let binary = built_binary(&target, &manifest.binary);
    finish(work, dir, binary, manifest, registry, commit, true)
}

/// Where cargo put `name`: one directory deeper when the person's cargo config sets a target.
fn built_binary(target: &Path, name: &str) -> PathBuf {
    let usual = target.join("release").join(name);
    if usual.is_file() {
        return usual;
    }
    std::fs::read_dir(target)
        .into_iter()
        .flatten()
        .flatten()
        .map(|dir| dir.path().join("release").join(name))
        .find(|p| p.is_file())
        .unwrap_or(usual)
}

fn finish(
    work: TempDir,
    source: PathBuf,
    binary: PathBuf,
    manifest: Manifest,
    registry: &Registry,
    commit: String,
    from_source: bool,
) -> Result<Fetched, ErrorBody> {
    let sum = |path: &Path| {
        // What was checked is a file of the archive or the build, not what a link leads to.
        let plain = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
        let sum = plain.then(|| hash_file(path).ok()).flatten();
        sum.ok_or_else(|| invalid(format!("{} is no plain file", path.display())))
    };
    let hash = sum(&binary)?;
    let mut sums = vec![hash.clone()];
    for program in programs(&manifest).iter().skip(1) {
        sums.push(sum(&source.join(program))?);
    }
    Ok(Fetched {
        _work: work,
        source,
        binary,
        manifest,
        sums: Checksums::parse(sums).map_err(ErrorBody::internal)?,
        hash,
        from: FromRegistry {
            name: registry.to_string(),
            commit,
            protocol: PROTOCOL_VERSION,
            from_source,
        },
    })
}

async fn output(cmd: &mut Command) -> Result<Vec<u8>, ErrorBody> {
    let failed = |e: String| ErrorBody::new(ErrorCode::Unavailable, format!("git failed: {e}"));
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| failed(e.to_string()))?;
    if !out.status.success() {
        return Err(failed(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(out.stdout)
}
