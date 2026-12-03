//! Loads the profile, persona and context files a piece of agent work runs with and freezes
//! them: the selection is resolved across five levels (see [`crate::selection::resolve`]),
//! then `prepare` reads the files from the project's own clone.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{CoreError, CoreResult, PortErrorKind};
use crate::ids::ProjectId;
use crate::ports::{PersonaEntry, ProfileEntry, SelectionFiles, Store};
use crate::review::ReviewGuide;
use crate::selection::{
    BuiltinDefaults, MAX_SELECTION_FILE_BYTES, Origin, PersonaRef, Profile, ProfileName,
    ResolvedSelection, SelectionRequest, WorkKind, resolve,
};
use crate::services::settings::SettingsService;
use crate::settings::{AgentClass, Scope, Source};

/// A resolved selection with its persona and context files read.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub selection: ResolvedSelection,
    pub persona_text: Option<String>,
    pub context_files: Vec<ReviewGuide>,
}

pub struct SelectionService {
    files: Arc<dyn SelectionFiles>,
    settings: Arc<SettingsService>,
    store: Arc<dyn Store>,
}

fn class_of(kind: WorkKind) -> (AgentClass, &'static str) {
    match kind {
        WorkKind::Task => (AgentClass::Launch, "launch"),
        WorkKind::Review => (AgentClass::Review, "review"),
        WorkKind::Build => (AgentClass::Build, "build"),
    }
}

fn normalise(path: &str) -> String {
    let mut p = path;
    while let Some(rest) = p.strip_prefix("./") {
        p = rest;
    }
    p.to_string()
}

impl SelectionService {
    pub fn new(
        files: Arc<dyn SelectionFiles>,
        settings: Arc<SettingsService>,
        store: Arc<dyn Store>,
    ) -> Self {
        Self {
            files,
            settings,
            store,
        }
    }

    async fn root(&self, project: ProjectId) -> CoreResult<PathBuf> {
        self.store
            .get_project(project)
            .await?
            .map(|p| p.root)
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {project}"),
            })
    }

    /// The profile named by the `profile.<kind>` setting of `scope`, or the implicit one made
    /// from `persona.review`. `None` when the scope sets neither.
    async fn default_in(
        &self,
        scope: Scope,
        root: &Path,
        kind: WorkKind,
    ) -> CoreResult<Option<Profile>> {
        let own = |source: Source| match scope {
            Scope::Global => source != Source::System,
            Scope::Project(_) => source == Source::Project,
        };
        let key = format!("profile.{}", kind.as_str());
        let named = self.settings.get(scope, &key).await?;
        let name = named.value.as_str().unwrap_or_default();
        if own(named.source) && !name.is_empty() {
            let parsed: ProfileName = name.parse().map_err(|message| CoreError::Invalid {
                message: format!("{key} is not a valid profile name: {message}"),
                hint: Some(format!("vett profile default {} --forget", kind.as_str())),
            })?;
            return match self.files.read_profile(Some(root), &parsed).await {
                Ok(p) => Ok(Some(p)),
                Err(e) if e.kind == PortErrorKind::NotFound => Err(CoreError::Invalid {
                    message: format!("{key} names `{name}`, which does not exist"),
                    hint: Some(format!("vett profile default {} --forget", kind.as_str())),
                }),
                Err(e) => Err(e.into()),
            };
        }
        if kind == WorkKind::Review {
            let persona = self.settings.get(scope, "persona.review").await?;
            let path = persona.value.as_str().unwrap_or_default();
            if own(persona.source) && !path.is_empty() {
                let mut p = Profile::parse(
                    "persona.review".parse().expect("valid"),
                    Origin::Project,
                    "",
                )
                .expect("empty profile parses");
                p.origin = match scope {
                    Scope::Global => Origin::User,
                    Scope::Project(_) => Origin::Project,
                };
                p.persona = Some(PersonaRef {
                    origin: None,
                    path: path.to_string(),
                });
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    /// The profiles and personas found for `project`, in lookup order, shadowed ones included.
    pub async fn catalog(
        &self,
        project: ProjectId,
    ) -> CoreResult<(Vec<ProfileEntry>, Vec<PersonaEntry>)> {
        let root = self.root(project).await?;
        Ok((
            self.files.profiles(Some(&root)).await?,
            self.files.personas(Some(&root)).await?,
        ))
    }

    /// The profile `name` as `project` sees it, and the file it is read from.
    pub async fn profile(
        &self,
        project: ProjectId,
        name: &ProfileName,
    ) -> CoreResult<(Profile, PathBuf)> {
        let root = self.root(project).await?;
        let profile = self.files.read_profile(Some(&root), name).await?;
        let path = self
            .files
            .profiles(Some(&root))
            .await?
            .into_iter()
            .find(|e| &e.name == name && !e.shadowed)
            .map(|e| e.path)
            .unwrap_or_default();
        Ok((profile, path))
    }

    pub async fn resolve(
        &self,
        project: ProjectId,
        kind: WorkKind,
        req: &SelectionRequest,
    ) -> CoreResult<ResolvedSelection> {
        let root = self.root(project).await?;
        let chosen = match &req.profile {
            Some(name) => match self.files.read_profile(Some(&root), name).await {
                Ok(p) => Some(p),
                Err(e) if e.kind == PortErrorKind::NotFound => {
                    return Err(CoreError::Invalid {
                        message: format!("profile `{name}` does not exist"),
                        hint: Some("vett profile list".into()),
                    });
                }
                Err(e) => return Err(e.into()),
            },
            None => None,
        };
        let project_default = self
            .default_in(Scope::Project(project), &root, kind)
            .await?;
        // An explicitly empty `persona.review` of the project (the shim's "never") means no
        // persona and no user-level default for reviews.
        let never = kind == WorkKind::Review && project_default.is_none() && {
            let p = self
                .settings
                .get(Scope::Project(project), "persona.review")
                .await?;
            p.source == Source::Project && p.value.as_str() == Some("")
        };
        let user_default = if never {
            None
        } else {
            self.default_in(Scope::Global, &root, kind).await?
        };

        let (class, action) = class_of(kind);
        let agent = self.settings.profile(Some(project), class).await?;
        let (context, _) = self.settings.context_files(project, action).await?;
        let builtin = BuiltinDefaults {
            model: agent.model,
            effort: agent.effort,
            permission_mode: agent.permission_mode,
            context,
        };

        let mut req = req.clone();
        req.context = req.context.iter().map(|p| normalise(p)).collect();
        req.persona = req.persona.as_deref().map(normalise);
        let mut selection = resolve(
            kind,
            &req,
            chosen.as_ref(),
            project_default.as_ref(),
            user_default.as_ref(),
            &builtin,
        );
        // Profiles and settings may carry unnormalised paths too; dedup by the clean form.
        let mut seen = Vec::new();
        selection.context.retain(|item| match item {
            crate::selection::ContextItem::File { path, .. } => {
                let p = normalise(path);
                let fresh = !seen.contains(&p);
                seen.push(p);
                fresh
            }
            crate::selection::ContextItem::Generated { .. } => true,
        });
        Ok(selection)
    }

    /// Resolves the selection and reads its persona and context files.
    pub async fn prepare(
        &self,
        project: ProjectId,
        kind: WorkKind,
        req: &SelectionRequest,
    ) -> CoreResult<Prepared> {
        let selection = self.resolve(project, kind, req).await?;
        self.load(project, selection).await
    }

    /// Reads the persona and context files of an already resolved `selection`.
    pub async fn load(
        &self,
        project: ProjectId,
        selection: ResolvedSelection,
    ) -> CoreResult<Prepared> {
        let root = self.root(project).await?;
        let persona_text = match &selection.persona {
            Some(persona) => Some(self.files.read_persona(Some(&root), persona).await?),
            None => None,
        };
        let mut context_files = Vec::new();
        for item in &selection.context {
            if let crate::selection::ContextItem::File { path, .. } = item {
                context_files.push(self.files.read(&root, path).await?);
            }
        }
        let total = persona_text.as_ref().map_or(0, String::len)
            + context_files.iter().map(|g| g.content.len()).sum::<usize>();
        let limit = 4 * MAX_SELECTION_FILE_BYTES;
        if total as u64 > limit {
            return Err(CoreError::Invalid {
                message: format!(
                    "the persona and context files total {} KiB; the limit is {} KiB",
                    total / 1024,
                    limit / 1024
                ),
                hint: None,
            });
        }
        Ok(Prepared {
            selection,
            persona_text,
            context_files,
        })
    }
}
