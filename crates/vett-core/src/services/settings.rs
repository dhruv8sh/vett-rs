//! Reading and changing settings (see [`crate::settings`] for the model). Values are checked
//! before they are stored; files are checked against the project's own clone like review
//! guides are (inside the project, not in vett's directories, a regular UTF-8 file within the
//! size cap).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use crate::error::{CoreError, CoreResult, PortErrorKind};
use crate::ids::ProjectId;
use crate::ports::{SelectionFiles, Store};
use crate::project::Project;
use crate::settings::{
    self, AgentClass, AgentProfile, Kind, Resolved, SETTINGS, Scope, SettingDef, Source,
};

pub struct SettingsService {
    store: Arc<dyn Store>,
    files: Arc<dyn SelectionFiles>,
    /// Global values from `config.toml`, used when no global value is stored.
    config: BTreeMap<String, Value>,
}

/// Every setting of one scope, resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeSettings {
    /// `None` for the global scope.
    pub project: Option<Project>,
    pub settings: Vec<Resolved>,
    /// What is wrong with the project's [`settings::PROJECT_FILE`]; those parts are ignored.
    pub problems: Vec<String>,
}

fn invalid(message: String) -> CoreError {
    CoreError::Invalid {
        message,
        hint: None,
    }
}

impl SettingsService {
    pub fn new(store: Arc<dyn Store>, files: Arc<dyn SelectionFiles>) -> Self {
        Self {
            store,
            files,
            config: BTreeMap::new(),
        }
    }

    /// Global values from `config.toml` (keys of [`SETTINGS`]); invalid ones are an error.
    pub fn with_config(mut self, config: &BTreeMap<String, Value>) -> CoreResult<Self> {
        for (key, value) in config {
            let def = settings::find(key).map_err(invalid)?;
            let value = settings::validate(def, value.clone())
                .map_err(|e| invalid(format!("in the config file: {e}")))?;
            self.config.insert(key.clone(), value);
        }
        Ok(self)
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        self.store
            .get_project(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {id}"),
            })
    }

    /// Every setting of `scope`, in [`SETTINGS`] order.
    pub async fn list(&self, scope: Scope) -> CoreResult<ScopeSettings> {
        let project = match scope.project() {
            Some(id) => Some(self.project(id).await?),
            None => None,
        };
        let global = self.store.settings(Scope::Global).await?;
        let (file, own, problems) = self.project_layers(project.as_ref(), scope).await?;
        let settings = SETTINGS
            .iter()
            .map(|def| {
                let layers =
                    settings::layers_of(&self.config, &global, file.as_ref(), own.as_ref(), def);
                settings::resolve(def, &layers, own.is_some())
            })
            .collect();
        Ok(ScopeSettings {
            project,
            settings,
            problems,
        })
    }

    /// One setting of `scope`.
    pub async fn get(&self, scope: Scope, key: &str) -> CoreResult<Resolved> {
        let def = settings::find(key).map_err(invalid)?;
        self.resolve(scope, def).await
    }

    async fn resolve(&self, scope: Scope, def: &'static SettingDef) -> CoreResult<Resolved> {
        let global = self.store.settings(Scope::Global).await?;
        let project = match scope.project() {
            Some(id) => self.store.get_project(id).await?,
            None => None,
        };
        let (file, own, _) = self.project_layers(project.as_ref(), scope).await?;
        let layers = settings::layers_of(&self.config, &global, file.as_ref(), own.as_ref(), def);
        Ok(settings::resolve(def, &layers, own.is_some()))
    }

    /// The project layers of `scope`: its [`settings::PROJECT_FILE`] (from the project's
    /// clone, checked like every other file read there), its stored values, and what is wrong
    /// with the file. `None` for the global scope; no file is no file layer. A file that
    /// cannot be read or parsed is a problem, not an error: it must not break every setting.
    async fn project_layers(
        &self,
        project: Option<&Project>,
        scope: Scope,
    ) -> CoreResult<(
        Option<BTreeMap<String, Value>>,
        Option<BTreeMap<String, Value>>,
        Vec<String>,
    )> {
        if scope == Scope::Global {
            return Ok((None, None, Vec::new()));
        }
        let own = self.store.settings(scope).await?;
        let Some(project) = project else {
            return Ok((None, Some(own), Vec::new()));
        };
        let (file, problems) = match self.files.read(&project.root, settings::PROJECT_FILE).await {
            Ok(read) => {
                let (file, problems) = settings::parse_project_file(&read.content);
                (Some(file), problems)
            }
            Err(e) if e.kind == PortErrorKind::NotFound => (None, Vec::new()),
            Err(e) => (
                None,
                vec![format!("cannot be read, ignored: {}", e.message)],
            ),
        };
        let problems = problems
            .into_iter()
            .map(|p| format!("{}: {p}", settings::PROJECT_FILE))
            .collect();
        Ok((file, Some(own), problems))
    }

    /// Checks `value` and stores it for `key` in `scope`. Files must be readable in the
    /// project's clone (at the global scope: relative paths without `..`); they are stored
    /// relative to the project root.
    pub async fn set(&self, scope: Scope, key: &str, value: Value) -> CoreResult<Resolved> {
        let def = settings::find(key).map_err(invalid)?;
        let mut value = settings::validate(def, value).map_err(invalid)?;
        if let Scope::Project(id) = scope {
            self.project(id).await?;
        }
        if def.kind == Kind::Files {
            value = self.check_files(scope, def, value).await?;
        }
        if settings::global_only(def.key) && scope != Scope::Global {
            return Err(invalid(format!("{} is global only", def.key)));
        }
        self.store.set_setting(scope, def.key, &value).await?;
        // A persona and a profile for reviews exclude each other within a scope.
        let other = match def.key {
            "persona.review" => Some("profile.review"),
            "profile.review" => Some("persona.review"),
            _ => None,
        };
        let non_empty = value.as_str().is_some_and(|s| !s.is_empty());
        let mut cleared = None;
        if let (Some(other), true) = (other, non_empty)
            && self.store.delete_setting(scope, other).await?
        {
            cleared = Some(other);
        }
        let mut r = self.resolve(scope, def).await?;
        r.cleared = cleared;
        Ok(r)
    }

    async fn check_files(&self, scope: Scope, def: &SettingDef, value: Value) -> CoreResult<Value> {
        let paths: Vec<String> = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let mut out: Vec<Value> = Vec::with_capacity(paths.len());
        match scope {
            Scope::Global => {
                for path in &paths {
                    settings::check_relative(def.key, path).map_err(invalid)?;
                    out.push(Value::from(path.as_str()));
                }
            }
            Scope::Project(id) => {
                let project = self.project(id).await?;
                for path in &paths {
                    let read = self
                        .files
                        .read(&project.root, path)
                        .await
                        .map_err(|mut e| {
                            e.message = format!("{}: {}", def.key, e.message);
                            if e.kind == PortErrorKind::NotFound {
                                e.kind = PortErrorKind::Invalid;
                            }
                            CoreError::from(e)
                        })?;
                    let v = Value::from(read.path);
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
            }
        }
        Ok(Value::Array(out))
    }

    /// Removes `key` from `scope`: it inherits again.
    pub async fn unset(&self, scope: Scope, key: &str) -> CoreResult<Resolved> {
        let def = settings::find(key).map_err(invalid)?;
        if let Scope::Project(id) = scope {
            self.project(id).await?;
        }
        self.store.delete_setting(scope, def.key).await?;
        self.resolve(scope, def).await
    }

    /// `key` for `project` (the global value when `None`).
    pub async fn value(&self, project: Option<ProjectId>, key: &str) -> CoreResult<Resolved> {
        let scope = project.map_or(Scope::Global, Scope::Project);
        self.get(scope, key).await
    }

    /// A boolean setting (its default when stored oddly).
    pub async fn flag(&self, project: Option<ProjectId>, key: &str) -> CoreResult<bool> {
        let r = self.value(project, key).await?;
        Ok(r.value
            .as_bool()
            .unwrap_or(r.def.default.value() == Value::Bool(true)))
    }

    /// An integer setting.
    pub async fn int(&self, project: Option<ProjectId>, key: &str) -> CoreResult<i64> {
        let r = self.value(project, key).await?;
        Ok(r.value
            .as_i64()
            .or_else(|| r.def.default.value().as_i64())
            .unwrap_or_default())
    }

    /// The context files of `action` (see [`settings::CONTEXT_ACTIONS`]) for `project`, and
    /// where they came from.
    pub async fn context_files(
        &self,
        project: ProjectId,
        action: &str,
    ) -> CoreResult<(Vec<String>, Source)> {
        let r = self
            .value(Some(project), &format!("context.{action}"))
            .await?;
        let files = r
            .value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        Ok((files, r.source))
    }

    /// The agent profile of `class` for `project` (global when `None`).
    pub async fn profile(
        &self,
        project: Option<ProjectId>,
        class: AgentClass,
    ) -> CoreResult<AgentProfile> {
        let scope = project.map_or(Scope::Global, Scope::Project);
        let all = self.list(scope).await?;
        let get = |field: &str| -> String {
            let key = format!("agent.{}.{field}", class.as_str());
            all.settings
                .iter()
                .find(|r| r.def.key == key)
                .and_then(|r| r.value.as_str().map(str::to_string))
                .unwrap_or_default()
        };
        let some = |s: String| (!s.is_empty()).then_some(s);
        Ok(AgentProfile {
            agent: get("agent"),
            model: some(get("model")),
            effort: some(get("effort")),
            permission_mode: if class == AgentClass::Launch {
                some(get("permission_mode"))
            } else {
                None
            },
        })
    }
}
