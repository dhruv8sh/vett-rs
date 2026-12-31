//! Actions and the keys bound to them.
//!
//! Every package action has a name, `action:package:page:action` (see [`crate::reference`],
//! which also reads the earlier spelling). `keymaps.ron` maps, for each place a key is
//! pressed (`global`, a page or a pane), keys to those names, with parameters if the action
//! takes any. This module owns that: what exists
//! ([`Catalog`]), what the file says ([`KeyFile`]), which binding is in effect where
//! ([`Catalog::resolve`]) and what running one means ([`Catalog::act`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value, json};
use vett_api::BindingDto;
use vett_sdk::protocol::{ActionContext, Declaration, Error, Param, ParamType, ViewContext};

use crate::files::{ActionEntry, AddEntry, BUILTINS, GLOBAL};
use crate::reference::{self, At, Own, Place, Target};

/// The keys of one group, in the order written.
pub type Entries = Vec<(String, Bound)>;

/// What a key is bound to.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    /// A [`crate::reference`] to an action, as written, or `none`.
    pub action: String,
    pub params: Map<String, Value>,
}

impl Bound {
    fn of(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            params: Map::new(),
        }
    }

    fn is_none(&self) -> bool {
        matches!(self.action.as_str(), "" | "none")
    }
}

/// `keymaps.ron` as written.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyFile {
    pub groups: BTreeMap<String, Entries>,
    /// What was ignored, in words.
    pub problems: Vec<String>,
}

/// A map that keeps every entry, so one written twice can be reported.
struct Pairs<T>(Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Pairs<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Pairs<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<T>, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(Pairs(out))
            }
        }
        d.deserialize_map(V(PhantomData))
    }
}

/// `ctrl-t` is `ctrl+t`.
pub fn key_name(key: &str) -> String {
    let mut out = String::new();
    let mut rest = key;
    while let Some((m, tail)) = ["ctrl", "alt", "shift"].iter().find_map(|m| {
        let tail = rest.strip_prefix(m)?;
        let tail = tail.strip_prefix('-').or_else(|| tail.strip_prefix('+'))?;
        (!tail.is_empty()).then_some((m, tail))
    }) {
        out.push_str(m);
        out.push('+');
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// `(go: "page:…", query: "…")`: a binding of the page, whose one parameter is the query.
fn going(o: &Map<String, Value>) -> Result<Bound, String> {
    if let Some(other) = o.keys().find(|k| !matches!(k.as_str(), "go" | "query")) {
        return Err(format!("unknown field `{other}` (expected go, query)"));
    }
    let page = o["go"]
        .as_str()
        .filter(|p| matches!(reference::target(p), Ok(Target::Page { .. })))
        .ok_or("`go` must be \"page:package:page\"")?;
    let mut bound = Bound::of(page);
    match o.get("query") {
        None | Some(Value::Null) => {}
        Some(q @ Value::String(_)) => {
            bound.params.insert("query".into(), q.clone());
        }
        Some(_) => return Err("`query` must be text".into()),
    }
    Ok(bound)
}

fn bound(value: &Value) -> Result<Bound, String> {
    match value {
        Value::String(s) => Ok(Bound::of(s.clone())),
        Value::Object(o) if o.contains_key("go") => going(o),
        Value::Object(o) => {
            if let Some(other) = o
                .keys()
                .find(|k| !matches!(k.as_str(), "action" | "params"))
            {
                return Err(format!("unknown field `{other}` (expected action, params)"));
            }
            let action = o
                .get("action")
                .and_then(Value::as_str)
                .ok_or("needs `action: \"action:package:page:name\"`")?;
            let params = match o.get("params") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(p)) => p.clone(),
                Some(_) => return Err("`params` must be a map of name to value".into()),
            };
            Ok(Bound {
                action: action.to_owned(),
                params,
            })
        }
        _ => Err("must be \"action:package:page:name\" or (action: …, params: {…})".into()),
    }
}

impl KeyFile {
    /// Reads the text of `keymaps.ron`. Entries that cannot be read are reported and the
    /// rest kept.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: Pairs<Pairs<Value>> = crate::files::ron_options().from_str(text).map_err(|e| {
            format!(
                "{e} (expected {{ \"global\": {{ \"key\": \"action:package:page:action\" }} }})"
            )
        })?;
        let mut file = Self::default();
        for (group, entries) in raw.0 {
            let out = file.groups.entry(group.clone()).or_default();
            for (key, value) in entries.0 {
                let key = key_name(&key);
                match bound(&value) {
                    Ok(_) if out.iter().any(|(k, _)| *k == key) => file
                        .problems
                        .push(format!("\"{group}\": `{key}` is bound twice")),
                    Ok(b) => out.push((key, b)),
                    Err(e) => file.problems.push(format!("\"{group}\" `{key}`: {e}")),
                }
            }
        }
        Ok(file)
    }
}

/// How an action runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The package's `command`.
    Command,
    /// A tab model's action, which vett runs on rows.
    Model,
}

/// One action of a package.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// The page it is on; empty when only `package.ron` is known.
    pub page: String,
    pub name: String,
    /// What it applies to: `row`, `page`, or a name the package made up. Earlier
    /// references name it by this.
    pub context: String,
    pub kind: Kind,
    /// Default keys.
    pub keys: Vec<String>,
    pub short: String,
    pub help: String,
    /// Takes rows of its tab.
    pub on_item: bool,
    /// A click on a row runs it.
    pub on_click: bool,
    pub params: Vec<Param>,
    pub accepts: Vec<String>,
}

impl Action {
    /// `page:name`, its name in the package.
    fn id(&self) -> String {
        format!("{}:{}", self.page, self.name)
    }

    /// Whether `package.ron` means it by `id`: `page:name`, or the earlier `context:name`.
    fn is(&self, id: &str) -> bool {
        id.split_once(':')
            .is_some_and(|(at, name)| name == self.name && (at == self.page || at == self.context))
    }
}

#[derive(Debug, Clone, Default)]
struct PackageActions {
    actions: Vec<Action>,
    /// `page:name` of what `package.ron` lists: what others may use.
    exported: BTreeSet<String>,
    tabs: Vec<String>,
}

/// Every action there is.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    packages: BTreeMap<String, PackageActions>,
    /// What packages add to each other's pages, by package, in `vett.ron`'s order.
    adds: Vec<(String, AddEntry)>,
    /// Packages not running yet: nothing to report about them.
    starting: BTreeSet<String>,
}

/// What `keymaps.ron` and the packages add up to.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    /// List keys by built-in name.
    pub builtins: BTreeMap<String, Vec<String>>,
    /// Shell keys by name.
    pub global: BTreeMap<String, Vec<String>>,
    /// By tab.
    pub tabs: BTreeMap<String, Vec<BindingDto>>,
    pub problems: Vec<String>,
    /// What still works, or is harmless, but is written as in an earlier vett.
    pub outdated: Vec<String>,
    /// What packages add to other pages and is not there as they wanted, in words.
    pub not_added: Vec<String>,
}

impl Resolved {
    /// Everything to tell the person about the file.
    pub fn reported(&self) -> impl Iterator<Item = &String> {
        self.problems.iter().chain(&self.outdated)
    }
}

/// What a triggered action comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// A command of the tab it was pressed on.
    Command { command: String, args: Value },
    /// A model action of the tab it was pressed on.
    Model { action: String, args: Value },
    /// Show a page, with `query` in place of its own.
    Go { page: String, query: Option<String> },
    /// Show another tab and run its command there.
    Open {
        tab: String,
        command: String,
        args: Value,
    },
}

fn bad(message: impl Into<String>) -> Error {
    Error::new("bad_request", message)
}

/// Whether `pattern` covers `page` of `package`, pressed in `context`: `*`, `page:prs:prs`,
/// `page:prs:*`, or the earlier `*:row`, `prs:row` and `prs:*`.
fn accepts(pattern: &str, package: &str, page: &str, context: &str) -> bool {
    let is = |wanted: &str, what: &str| wanted == "*" || wanted == what;
    let of = |wanted: &str| {
        is(wanted, package) || reference::formerly(package, page).is_some_and(|p| p == wanted)
    };
    if let Some(Place::Page {
        package: p,
        page: g,
    }) = reference::place(pattern)
    {
        return of(p) && is(g, page);
    }
    let (p, c) = pattern.split_once(':').unwrap_or((pattern, "*"));
    of(p) && is(c, context)
}

/// An action a reference names.
struct Found<'a> {
    package: &'a str,
    of: &'a PackageActions,
    action: &'a Action,
}

impl Catalog {
    /// Adds a running package: its commands and tab actions, checked against what its
    /// `package.ron` lists. Returns the disagreements.
    #[allow(clippy::too_many_lines, reason = "one pass per source of actions")]
    pub fn add(
        &mut self,
        package: &str,
        declaration: &Declaration,
        listed: &[ActionEntry],
    ) -> Vec<String> {
        let mut problems = Vec::new();
        let mut actions: Vec<Action> = Vec::new();
        let tabs: Vec<String> = declaration.tabs.keys().cloned().collect();
        let mut add = |new: Action| {
            if !actions
                .iter()
                .any(|a| a.page == new.page && a.name == new.name)
            {
                actions.push(new);
            }
        };
        for c in &declaration.commands {
            add(Action {
                page: c.tab.clone(),
                name: c.name.clone(),
                context: c.context().to_owned(),
                kind: Kind::Command,
                keys: c.keys.iter().map(|k| key_name(k)).collect(),
                short: c.short.clone(),
                help: c.help.clone(),
                on_item: c.on_item,
                on_click: c.on_click,
                params: c.params.clone(),
                accepts: c.accepts.clone(),
            });
        }
        // A tab's model actions no command stands for: bindable, without a default key.
        for (tab, spec) in &declaration.tabs {
            let of_tab = |on_item: bool| {
                declaration
                    .commands
                    .iter()
                    .find(|c| c.tab == *tab && c.on_item == on_item)
                    .map(|c| c.context().to_owned())
            };
            for (name, action) in spec["actions"].as_object().into_iter().flatten() {
                if declaration
                    .commands
                    .iter()
                    .any(|c| c.tab == *tab && c.name == *name)
                {
                    continue;
                }
                // `any` runs with or without rows, so it belongs to the tab.
                let on_item = !matches!(action["rows"].as_str(), Some("none" | "any"));
                let context = of_tab(on_item)
                    .unwrap_or_else(|| if on_item { "row" } else { "page" }.to_owned());
                let label = action["label"].as_str().unwrap_or(name).to_owned();
                add(Action {
                    page: tab.clone(),
                    name: name.clone(),
                    context,
                    kind: Kind::Model,
                    keys: Vec::new(),
                    short: name.clone(),
                    help: label,
                    on_item,
                    on_click: false,
                    params: Vec::new(),
                    accepts: Vec::new(),
                });
            }
        }
        let mut exported: BTreeSet<String> = BTreeSet::new();
        for entry in listed {
            let mut found = false;
            // An earlier id may name an action of several pages.
            for a in actions.iter().filter(|a| a.is(&entry.id)) {
                found = true;
                exported.insert(a.id());
                if a.params != entry.params || a.accepts != entry.accepts {
                    problems.push(format!(
                        "`{package}`: `{}` has other params or accepts in package.ron than in the binary",
                        entry.id
                    ));
                }
            }
            if !found {
                problems.push(format!(
                    "`{package}`: package.ron lists `{}`, which the binary does not declare",
                    entry.id
                ));
            }
        }
        if !listed.is_empty() {
            for a in &actions {
                if a.kind == Kind::Command && !exported.contains(&a.id()) {
                    problems.push(format!(
                        "`{package}`: command `{}` is not listed in package.ron's actions",
                        a.id()
                    ));
                }
            }
        }
        self.packages.insert(
            package.to_owned(),
            PackageActions {
                actions,
                exported,
                tabs,
            },
        );
        problems
    }

    /// What `package`, added already, puts on the pages of others.
    pub fn add_to_pages(&mut self, package: &str, adds: &[AddEntry]) {
        self.adds
            .extend(adds.iter().map(|a| (package.to_owned(), a.clone())));
    }

    /// `package` is about to run.
    pub fn starting(&mut self, package: &str) {
        self.starting.insert(package.to_owned());
    }

    /// The action `added` means, of the package `by`.
    fn added(&self, by: &str, added: &AddEntry) -> Option<&Action> {
        let all = &self.packages.get(by)?.actions;
        all.iter().find(|a| added.means(&a.id()))
    }

    /// The page `added` goes to, if there is one.
    fn goes_to<'a>(&'a self, added: &'a AddEntry) -> Option<(&'a str, &'a str)> {
        self.page(added.to.strip_prefix("page:")?)
    }

    /// The package and the `page:name` an action went to; `on`: the page it is used on.
    fn went(&self, r: &str, on: Option<&str>) -> Option<(&'static str, &'static str)> {
        let Ok(Target::Action { package, at, name }) = reference::target(r) else {
            return None;
        };
        if self.find(r, None).is_ok() {
            return None;
        }
        match at {
            At::Page(page) => vett_api::moved::action(package, Some(page), name),
            At::Context(_) => vett_api::moved::action(package, on, name)
                .or_else(|| vett_api::moved::action(package, None, name)),
        }
    }

    /// `file` with the actions that went to another package under their name there. On the
    /// page that package adds one to, it takes the parameters it has there, as it does when
    /// the person only gives it another key.
    fn followed(&self, file: &KeyFile) -> KeyFile {
        let mut file = file.clone();
        for (group, entries) in &mut file.groups {
            let page = match reference::place(group) {
                Some(Place::Page { page, .. } | Place::Pane { page, .. }) => Some(page),
                _ => None,
            };
            for (_, b) in entries {
                if let Some((package, id)) = self.went(&b.action, page)
                    && self.packages.contains_key(package)
                {
                    b.action = format!("action:{package}:{id}");
                }
                if !b.params.is_empty() {
                    continue;
                }
                let Ok(Found {
                    package, action, ..
                }) = self.find(&b.action, None)
                else {
                    continue;
                };
                let same = self.adds.iter().find(|(by, a)| {
                    let here = |(p, g): (&str, &str)| match reference::place(group) {
                        Some(Place::Page {
                            package: of,
                            page: on,
                        }) => self.package(of).is_some_and(|of| of.0 == p) && on == g,
                        Some(Place::Context { package: of, .. }) => {
                            self.package(of).is_some_and(|(now, _, had)| {
                                now == p && had.is_none_or(|had| had.contains(&g))
                            })
                        }
                        _ => false,
                    };
                    by == package && a.means(&action.id()) && self.goes_to(a).is_some_and(here)
                });
                if let Some((_, a)) = same {
                    b.params.clone_from(&a.params);
                }
            }
        }
        file
    }

    /// Adds a package from its `package.ron` alone (no daemon): enough to check names and
    /// parameters.
    pub fn add_listed(&mut self, package: &str, listed: &[ActionEntry]) {
        let actions = listed
            .iter()
            .filter_map(|e| {
                let (at, name) = e.id.split_once(':')?;
                Some(Action {
                    page: String::new(),
                    name: name.to_owned(),
                    context: at.to_owned(),
                    kind: Kind::Command,
                    keys: Vec::new(),
                    short: String::new(),
                    help: String::new(),
                    on_item: false,
                    on_click: false,
                    params: e.params.clone(),
                    accepts: e.accepts.clone(),
                })
            })
            .collect();
        self.packages.insert(
            package.to_owned(),
            PackageActions {
                actions,
                exported: listed.iter().map(|e| e.id.clone()).collect(),
                tabs: Vec::new(),
            },
        );
    }

    /// What `package.ron` should list to export everything `package` declares.
    pub fn listing(&self, package: &str) -> Vec<ActionEntry> {
        self.packages
            .get(package)
            .into_iter()
            .flat_map(|p| &p.actions)
            .map(|a| ActionEntry {
                id: a.id(),
                params: a.params.clone(),
                accepts: a.accepts.clone(),
            })
            .collect()
    }

    /// The package called `name`, now or before it became part of another one. With the
    /// pages it had, when it did.
    fn package<'a>(
        &'a self,
        name: &'a str,
    ) -> Option<(&'a str, &'a PackageActions, Option<&'static [&'static str]>)> {
        if let Some(p) = self.packages.get(name) {
            return Some((name, p, None));
        }
        let (now, pages) = reference::moved(name)?;
        Some((now, self.packages.get(now)?, Some(pages)))
    }

    /// The action `r` names. An earlier spelling may fit several pages: the one it is
    /// pressed `on` (`package`, `page`) goes first.
    fn find<'a>(&'a self, r: &'a str, on: Option<(&str, &str)>) -> Result<Found<'a>, String> {
        let Target::Action { package, at, name } = reference::target(r)? else {
            return Err(format!("`{r}` is not a package's action"));
        };
        let (package, of, had) = self
            .package(package)
            .ok_or_else(|| format!("`{r}`: no package `{package}`"))?;
        let named = |a: &&Action| {
            // Without the running package its pages are not known.
            let offline = a.page.is_empty();
            a.name == name
                && (offline || had.is_none_or(|pages| pages.contains(&a.page.as_str())))
                && match at {
                    At::Context(c) => offline || a.context == c,
                    At::Page(p) => offline || a.page == p,
                }
        };
        let here = |a: &&Action| on == Some((package, a.page.as_str()));
        let mut all = of.actions.iter().filter(named);
        let first = all.clone().find(here).or_else(|| all.next());
        let action = first.ok_or_else(|| match at {
            At::Context(c) => format!("`{r}`: `{package}` has no action `{c}:{name}`"),
            At::Page(p) => format!("`{r}`: page `{p}` of `{package}` has no action `{name}`"),
        })?;
        Ok(Found {
            package,
            of,
            action,
        })
    }

    /// Whether `b` runs `action`, pressed on its page.
    fn runs(&self, b: &Bound, package: &str, action: &Action) -> bool {
        self.find(&b.action, Some((package, &action.page)))
            .is_ok_and(|f| f.package == package && f.action.id() == action.id())
    }

    /// What `file` writes as in an earlier vett, in today's spelling where that is known (a
    /// package that is not running has pages nobody can name).
    fn outdated(&self, file: &KeyFile) -> Vec<String> {
        let mut now: BTreeMap<&str, String> = BTreeMap::new();
        for (group, entries) in &file.groups {
            match reference::place(group) {
                Some(Place::Context { package, context }) => {
                    now.insert(group, self.places(package, context).join("` and `"));
                }
                Some(place) if self.is_moved(place.package()) => {
                    now.insert(group, self.renamed(group));
                }
                _ => {}
            }
            for (_, b) in entries {
                if !is_earlier_turn(b)
                    && (reference::is_old(&b.action)
                        || self.names_moved(&b.action)
                        || self.went(&b.action, None).is_some())
                {
                    now.insert(&b.action, self.renamed(&b.action));
                }
            }
        }
        let mut out = Vec::new();
        let names: Vec<String> = now
            .into_iter()
            .map(|(old, new)| match new.as_str() {
                "" => format!("`{old}`"),
                new => format!("`{old}` is now `{new}`"),
            })
            .collect();
        if !names.is_empty() {
            out.push(format!(
                "these earlier spellings still work: {}",
                names.join(", ")
            ));
        }
        let entries = file.groups.values().flatten();
        let alt: Vec<&str> = entries
            .filter(|(_, b)| is_earlier_turn(b))
            .map(|(key, _)| key.as_str())
            .collect();
        if !alt.is_empty() {
            out.push(format!(
                "`{}` no longer turn pages or switch tabs (`[` and `]` always do), so these lines \
                 are ignored; delete them",
                alt.join("` and `")
            ));
        }
        out
    }

    /// Whether `package` is only the earlier name of one there is.
    fn is_moved(&self, package: Option<&str>) -> bool {
        package
            .and_then(|p| self.package(p))
            .is_some_and(|(.., had)| had.is_some())
    }

    fn names_moved(&self, r: &str) -> bool {
        match reference::target(r) {
            Ok(Target::Action { package, .. } | Target::Page { package, .. }) => {
                self.is_moved(Some(package))
            }
            _ => false,
        }
    }

    /// Today's groups for `package:context`.
    fn places(&self, package: &str, context: &str) -> Vec<String> {
        let Some((package, p, had)) = self.package(package) else {
            return Vec::new();
        };
        p.tabs
            .iter()
            .filter(|tab| had.is_none_or(|pages| pages.contains(&tab.as_str())))
            .filter(|tab| {
                p.actions
                    .iter()
                    .any(|a| a.context == context && a.page == **tab)
            })
            .map(|tab| match context {
                DETAIL => format!("pane:{package}:{tab}:{DETAIL}"),
                _ => format!("page:{package}:{tab}"),
            })
            .collect()
    }

    /// Today's name for the action, page or pane `r`.
    fn renamed(&self, r: &str) -> String {
        if let Ok(Target::Own(own)) = reference::target(r) {
            return reference::name(own);
        }
        match reference::place(r) {
            Some(Place::Page { package, page }) => {
                let now = self.package(package).map_or(package, |p| p.0);
                return format!("page:{now}:{page}");
            }
            Some(Place::Pane {
                package,
                page,
                pane,
            }) => {
                let now = self.package(package).map_or(package, |p| p.0);
                return format!("pane:{now}:{page}:{pane}");
            }
            _ => {}
        }
        if let Some((package, id)) = self.went(r, None) {
            return format!("action:{package}:{id}");
        }
        self.find(r, None)
            .ok()
            .filter(|f| !f.action.page.is_empty())
            .map(|f| format!("action:{}:{}", f.package, f.action.id()))
            .unwrap_or_default()
    }

    /// Whether `group` is somewhere a key can be pressed.
    fn is_place(&self, group: &str) -> bool {
        let Some(place) = reference::place(group) else {
            return false;
        };
        let Some(package) = place.package() else {
            return true;
        };
        let Some((_, p, had)) = self.package(package) else {
            return false;
        };
        let has = |page: &str| {
            had.is_none_or(|pages| pages.contains(&page))
                && (p.tabs.is_empty() || p.tabs.iter().any(|t| t == page))
        };
        match place {
            Place::Global => true,
            Place::Page { page, .. } => has(page),
            Place::Pane { page, pane, .. } => has(page) && pane == DETAIL,
            Place::Context { context, .. } => {
                matches!(context, "row" | "page" | DETAIL)
                    || p.actions.iter().any(|a| a.context == context)
            }
        }
    }

    /// What is wrong with a binding, before any key is pressed.
    fn check(&self, b: &Bound) -> Result<(), String> {
        if let Target::Page { package, page } = reference::target(&b.action)? {
            if !self.is_place(&b.action) {
                return Err(format!("`{}`: `{package}` has no page `{page}`", b.action));
            }
            return b
                .params
                .values()
                .try_for_each(|q| placeholders(q).map(drop));
        }
        let action = match (self.find(&b.action, None), self.went(&b.action, None)) {
            (Ok(f), _) => f.action,
            (Err(_), Some((package, id))) => {
                return Err(format!(
                    "`{}` is `action:{package}:{id}` now, and `{package}` is not running",
                    b.action
                ));
            }
            (Err(e), None) => return Err(e),
        };
        for (name, value) in &b.params {
            let param = action
                .params
                .iter()
                .find(|p| p.name == *name)
                .ok_or_else(|| format!("`{}` has no parameter `{name}`", b.action))?;
            if !placeholders(value)?.is_empty() {
                continue;
            }
            typed(param, unescape(value), false).map_err(|e| format!("`{}`: {e}", b.action))?;
        }
        if let Some(p) = action
            .params
            .iter()
            .find(|p| p.required && p.default.is_none() && !b.params.contains_key(&p.name))
        {
            return Err(format!("`{}` needs the parameter `{}`", b.action, p.name));
        }
        Ok(())
    }

    /// The bindings in effect: `file` over every default. Anything in the file that cannot
    /// work is reported and left out.
    #[allow(clippy::too_many_lines, reason = "one pass per kind of group")]
    pub fn resolve(&self, file: &KeyFile) -> Resolved {
        let mut out = Resolved {
            problems: file.problems.clone(),
            outdated: self.outdated(file),
            not_added: self.nowhere(),
            ..Resolved::default()
        };
        let mut file = self.followed(file);
        for entries in file.groups.values_mut() {
            entries.retain(|(_, b)| !is_earlier_turn(b));
        }
        let global: Entries = file
            .groups
            .get("global")
            .into_iter()
            .flatten()
            .cloned()
            .collect();

        // vett's own list and shell keys.
        for (own, table, into) in [
            (Own::List as fn(_) -> _, BUILTINS, &mut out.builtins),
            (Own::Shell, GLOBAL, &mut out.global),
        ] {
            for (name, defaults) in table {
                let own = own(name);
                let mine: Vec<String> = global
                    .iter()
                    .filter(|(_, b)| reference::target(&b.action) == Ok(Target::Own(own)))
                    .map(|(k, _)| k.clone())
                    .collect();
                let keys = if mine.is_empty() {
                    // A key the file uses for something else (or `none`) is taken.
                    defaults
                        .iter()
                        .filter(|d| !global.iter().any(|(k, _)| k == *d))
                        .map(|k| (*k).to_owned())
                        .collect()
                } else {
                    mine
                };
                into.insert((*name).to_owned(), keys);
            }
        }
        // The keys that turn pages are vett's alone: what runs anything else on one is left out.
        let mut page_keys: BTreeSet<String> = PAGE_KEYS.map(str::to_owned).into();
        for name in ["next_page", "prev_page"] {
            page_keys.extend(out.global[name].iter().cloned());
        }
        let mut dropped: BTreeSet<String> = BTreeSet::new();
        for (group, entries) in &mut file.groups {
            entries.retain(|(key, b)| {
                let own = b.is_none() || matches!(reference::target(&b.action), Ok(Target::Own(_)));
                let keep = !page_keys.contains(key) || (group == "global" && own);
                if !keep {
                    dropped.insert(format!("\"{group}\" `{key}`"));
                }
                keep
            });
        }
        if !dropped.is_empty() {
            let lines: Vec<String> = dropped.into_iter().collect();
            out.outdated.push(format!(
                "these keys only turn the pages of a tab, so the lines are ignored: {}",
                lines.join(", ")
            ));
        }
        let file = &file;

        // What the file binds, checked.
        let mut usable: BTreeMap<&str, Vec<(&String, &Bound)>> = BTreeMap::new();
        for (group, entries) in &file.groups {
            if !self.is_place(group) {
                out.problems.push(format!(
                    "\"{group}\" is not `global`, or a `page:package:page` or \
                     `pane:package:page:detail` of an installed package"
                ));
                continue;
            }
            for (key, b) in entries {
                if b.is_none() {
                    continue;
                }
                let checked = match reference::target(&b.action) {
                    Ok(Target::Own(_)) if group == "global" => continue,
                    Ok(Target::Own(_)) => {
                        Err("vett's own actions are bound under \"global\"".into())
                    }
                    Ok(Target::Action { .. } | Target::Page { .. }) => self.check(b),
                    Err(e) => Err(e),
                };
                match checked {
                    Ok(()) => usable.entry(group).or_default().push((key, b)),
                    Err(e) => out.problems.push(format!("\"{group}\" `{key}`: {e}")),
                }
            }
        }

        for (package, p) in &self.packages {
            for tab in &p.tabs {
                let mut list: Vec<BindingDto> = Vec::new();
                let on = Some((package.as_str(), tab.as_str()));
                let context_of = |on_item: bool, other: &'static str| {
                    p.actions
                        .iter()
                        .find(|a| a.on_item == on_item && a.page == *tab)
                        .map_or(other, |a| a.context.as_str())
                };
                // The page's package under its name, and the one it had before.
                let earlier = reference::formerly(package, tab)
                    .filter(|name| !self.packages.contains_key(*name));
                let names: Vec<&str> = std::iter::once(package.as_str()).chain(earlier).collect();
                // What the groups say, checked or as written; the first to bind a key wins.
                let checked = |group: &dyn Fn(&str) -> String| {
                    let mut out: Vec<(&String, &Bound)> = Vec::new();
                    for name in &names {
                        let group = group(name);
                        for (key, b) in usable.get(group.as_str()).into_iter().flatten() {
                            if !out.iter().any(|(k, _)| k == key) {
                                out.push((key, b));
                            }
                        }
                    }
                    out
                };
                let written = |group: &dyn Fn(&str) -> String| -> Vec<&(String, Bound)> {
                    let of = |name: &&str| file.groups.get(&group(name)).into_iter().flatten();
                    names.iter().flat_map(of).collect()
                };
                for (key, b) in checked(&|name| format!("pane:{name}:{tab}:{DETAIL}")) {
                    list.extend(self.binding(key, b, DETAIL, false));
                }
                // The page's own group comes before every context of the page.
                let page_group = |name: &str| format!("page:{name}:{tab}");
                let on_page = written(&page_group);
                let taken = |key: &str| on_page.iter().any(|(k, _)| k == key);
                for (key, b) in checked(&page_group) {
                    let on_item = self.needs_row(b, on);
                    let context = if on_item {
                        context_of(true, "row")
                    } else {
                        context_of(false, "page")
                    };
                    list.extend(self.binding(key, b, context, on_item));
                }
                let mut contexts: BTreeSet<&str> = p
                    .actions
                    .iter()
                    .filter(|a| a.page == *tab)
                    .map(|a| a.context.as_str())
                    .collect();
                // Groups for contexts no tab of the package has of its own apply to all.
                contexts.extend(
                    file.groups
                        .keys()
                        .filter_map(|g| match reference::place(g) {
                            Some(Place::Context {
                                package: of,
                                context,
                            }) if names.contains(&of)
                                && !p.actions.iter().any(|a| a.context == context) =>
                            {
                                Some(context)
                            }
                            _ => None,
                        }),
                );
                for context in contexts {
                    let group = |name: &str| format!("{name}:{context}");
                    let in_group = written(&group);
                    let row = context == "row"
                        || p.actions
                            .iter()
                            .any(|a| a.context == context && a.on_item && a.page == *tab);
                    let taken = |key: &str| context != DETAIL && taken(key);
                    for (key, b) in checked(&group) {
                        if !taken(key) {
                            list.extend(self.binding(key, b, context, row));
                        }
                    }
                    for a in p
                        .actions
                        .iter()
                        .filter(|a| a.context == context && a.page == *tab)
                    {
                        // The file says where this action is: its default keys are gone.
                        if in_group
                            .iter()
                            .chain(&on_page)
                            .any(|(_, b)| self.runs(b, package, a))
                        {
                            continue;
                        }
                        let b = Bound::of(format!("action:{package}:{}", a.id()));
                        for key in &a.keys {
                            if !taken(key) && !in_group.iter().any(|(k, _)| k == key) {
                                list.extend(self.binding(key, &b, context, row));
                            }
                        }
                    }
                }
                let on = (package.as_str(), tab.as_str());
                self.add_others(on, file, &names, &mut list, &mut out.not_added);
                for (key, b) in usable.get("global").into_iter().flatten() {
                    list.extend(self.binding(key, b, "global", false));
                }
                list.retain(|b| {
                    let free = !page_keys.contains(&b.key);
                    if !free {
                        out.problems.push(format!(
                            "`{}` cannot be on `{}`: it only turns the pages of a tab",
                            b.action, b.key
                        ));
                    }
                    free
                });
                out.tabs.insert(format!("{package}:{tab}"), list);
            }
        }
        out
    }

    /// What is added to pages there are not.
    fn nowhere(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (by, a) in &self.adds {
            if self.goes_to(a).is_some() {
                continue;
            }
            let Some(Place::Page { package, page }) = reference::place(&a.to) else {
                continue;
            };
            let why = match self.package(package) {
                Some(_) => format!("`{package}` has no page `{page}`"),
                None if self.starting.contains(package) => continue,
                None => format!("`{package}` is not running"),
            };
            out.push(format!(
                "`{by}` adds `{}` to `{}`, but {why}",
                a.action, a.to
            ));
        }
        out
    }

    /// Adds to `list`, the keys of the page `on`, what other packages put there. The
    /// person's keys come first, then the page's own, then the packages in order.
    fn add_others(
        &self,
        on: (&str, &str),
        file: &KeyFile,
        names: &[&str],
        list: &mut Vec<BindingDto>,
        problems: &mut Vec<String>,
    ) {
        let said: Vec<&(String, Bound)> = file
            .groups
            .iter()
            .filter(|(group, _)| match reference::place(group) {
                Some(Place::Global) => true,
                Some(Place::Page { package, page }) => names.contains(&package) && page == on.1,
                Some(Place::Context { package, .. }) => names.contains(&package),
                _ => false,
            })
            .flat_map(|(_, entries)| entries)
            .collect();
        for (by, a) in &self.adds {
            if self.goes_to(a) != Some(on) {
                continue;
            }
            let Some(action) = self.added(by, a) else {
                problems.push(format!(
                    "`{by}` adds `{}` to `{}`, which its binary does not declare",
                    a.action, a.to
                ));
                continue;
            };
            let b = Bound {
                action: format!("action:{by}:{}", action.id()),
                params: a.params.clone(),
            };
            // The file says where it is, or what the key is for.
            let key = key_name(&a.key);
            if said
                .iter()
                .any(|(k, b)| *k == key || self.runs(b, by, action))
            {
                continue;
            }
            let mut wrong = |why: String| {
                problems.push(format!(
                    "`{by}` adds `{}` to `{}`, but {why}",
                    a.action, a.to
                ));
            };
            if let Err(e) = self.check(&b) {
                wrong(e);
                continue;
            }
            if let Some(taken) = list.iter().find(|b| b.key == key && b.context != DETAIL) {
                wrong(match &taken.from {
                    Some(other) => format!("`{other}` has its key `{key}` there already"),
                    None => format!("the page uses its key `{key}` itself"),
                });
                continue;
            }
            let context = self.packages[on.0]
                .actions
                .iter()
                .find(|x| x.on_item == action.on_item && x.page == on.1)
                .map_or(if action.on_item { "row" } else { "page" }, |x| &x.context);
            let mut binding = self.binding(&key, &b, context, action.on_item);
            if let Some(b) = &mut binding {
                b.from = Some(by.clone());
            }
            list.extend(binding);
        }
    }

    /// Whether `b` is about the highlighted row.
    fn needs_row(&self, b: &Bound, on: Option<(&str, &str)>) -> bool {
        match self.find(&b.action, on) {
            Ok(f) => f.action.on_item,
            Err(_) => b.params.values().any(|v| {
                placeholders(v).is_ok_and(|names| names.iter().any(|n| n.starts_with("row.")))
            }),
        }
    }

    fn binding(&self, key: &str, b: &Bound, context: &str, row: bool) -> Option<BindingDto> {
        if let Ok(Target::Page { page, .. }) = reference::target(&b.action) {
            let name = page.replace('_', " ");
            return Some(BindingDto {
                key: key.to_owned(),
                context: context.to_owned(),
                row,
                action: b.action.clone(),
                params: Value::Object(b.params.clone()),
                help: format!("go to {name}"),
                short: name,
                item: row,
                on_click: false,
                from: None,
            });
        }
        let a = self.find(&b.action, None).ok()?.action;
        Some(BindingDto {
            key: key.to_owned(),
            context: context.to_owned(),
            row,
            action: b.action.clone(),
            params: Value::Object(b.params.clone()),
            help: a.help.clone(),
            short: a.short.clone(),
            item: if context == "global" { a.on_item } else { row },
            on_click: a.on_click,
            from: None,
        })
    }

    /// `package:page` as its two halves, if there is such a page.
    fn page<'a>(&'a self, id: &'a str) -> Option<(&'a str, &'a str)> {
        let (package, page) = id.split_once(':')?;
        let (package, p, _) = self.package(package)?;
        p.tabs.iter().any(|t| t == page).then_some((package, page))
    }

    /// Runs `action`, pressed in `context` of `view`'s tab, with the binding's `params`.
    pub fn act(
        &self,
        action: &str,
        context: &str,
        params: &Value,
        view: &ViewContext,
    ) -> Result<Step, Error> {
        if let Ok(Target::Page { package, page }) = reference::target(action) {
            let query = params
                .get("query")
                .map(|q| expand(q, view).map(|q| text_of(&q)))
                .transpose()
                .map_err(|e| bad(format!("`{action}`: {e}")))?;
            let package = self.package(package).map_or(package, |p| p.0);
            return Ok(Step::Go {
                page: format!("{package}:{page}"),
                query,
            });
        }
        let Found {
            package,
            of: p,
            action: a,
        } = self
            .find(action, self.page(&view.tab))
            .map_err(|e| Error::new("not_found", e))?;
        let (source, pressed_on) = self
            .page(&view.tab)
            .ok_or_else(|| Error::new("not_found", format!("no package has tab `{}`", view.tab)))?;
        // `global` says nothing about what is under the cursor: the highlighted row, if
        // any, is what was pressed on.
        let context = match context {
            "global" if view.model["focused"].is_object() => "row",
            "global" => "page",
            c => c,
        };
        let here = package == source && a.page == pressed_on;
        if !here {
            if package != source && !p.exported.contains(&a.id()) {
                return Err(Error::new(
                    "denied",
                    format!("`{package}` does not export `{}`", a.id()),
                ));
            }
            // What a package adds to a page takes that page's rows.
            let added = self.adds.iter().any(|(by, x)| {
                by == package && x.means(&a.id()) && self.goes_to(x) == Some((source, pressed_on))
            });
            if a.on_item
                && !added
                && !a
                    .accepts
                    .iter()
                    .any(|w| accepts(w, source, pressed_on, context))
            {
                let takes = if a.accepts.is_empty() {
                    "only rows of its own tab".to_owned()
                } else {
                    a.accepts.join(", ")
                };
                return Err(bad(format!(
                    "`{action}` cannot be used on {source}:{context}: it takes {takes}"
                )));
            }
        }
        let params = match params {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        let mut args = arguments(action, &a.params, &params, view)?;
        if here {
            let args = Value::Object(args);
            return Ok(match a.kind {
                Kind::Command => Step::Command {
                    command: a.name.clone(),
                    args,
                },
                Kind::Model => Step::Model {
                    action: a.name.clone(),
                    args,
                },
            });
        }
        if a.kind != Kind::Command {
            return Err(bad(format!("`{action}` runs only on its own tab")));
        }
        args.insert(
            "from".into(),
            serde_json::to_value(action_context(source, context, view))
                .map_err(|e| bad(e.to_string()))?,
        );
        Ok(Step::Open {
            tab: format!("{package}:{}", a.page),
            command: a.name.clone(),
            args: Value::Object(args),
        })
    }

    /// Checks what one package passes another's command (`Call::Open`): it must be
    /// exported, and its parameters as declared. Returns the arguments, defaults filled.
    pub fn open_args(
        &self,
        caller: &str,
        tab: &str,
        command: &str,
        args: &Value,
    ) -> Result<Value, Error> {
        let Some((package, tab)) = self.page(tab) else {
            return Ok(args.clone());
        };
        let p = &self.packages[package];
        let Some(a) = p
            .actions
            .iter()
            .find(|a| a.kind == Kind::Command && a.name == command && a.page == tab)
        else {
            return Ok(args.clone());
        };
        if package != caller && !p.exported.contains(&a.id()) {
            return Err(Error::new(
                "denied",
                format!("`{package}` does not export `{}`", a.id()),
            ));
        }
        // Without declared parameters a package's own command takes whatever it likes.
        if package == caller && a.params.is_empty() {
            return Ok(args.clone());
        }
        let given = match args {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            _ => return Err(bad("args must be a map")),
        };
        let name = format!("{package}:{}", a.id());
        let mut out = Map::new();
        for (key, value) in &given {
            let param = a
                .params
                .iter()
                .find(|p| p.name == *key)
                .ok_or_else(|| bad(format!("`{name}` has no parameter `{key}`")))?;
            let value =
                typed(param, value.clone(), false).map_err(|e| bad(format!("`{name}`: {e}")))?;
            out.insert(key.clone(), value);
        }
        fill(&name, &a.params, &mut out)?;
        Ok(Value::Object(out))
    }
}

/// What vett used to write into every `keymaps.ron` for turning pages and going between tabs
/// (`tab`, `{`, or `]` for the next tab). `[` and `]` do all of it now.
fn is_earlier_turn(b: &Bound) -> bool {
    matches!(
        b.action.as_str(),
        "shell:switch_alt:next"
            | "shell:switch_alt:prev"
            | "vett:shell:next_page_alt"
            | "vett:shell:prev_page_alt"
            | "shell:tab:next"
            | "shell:tab:prev"
            | "vett:shell:next_tab"
            | "vett:shell:prev_tab"
    )
}

/// The keys that turn a tab's pages whatever they are bound to: no package gets them.
const PAGE_KEYS: [&str; 2] = ["[", "]"];

/// The one pane keys can be bound in: the open detail.
const DETAIL: &str = "detail";

/// What is wrong in `keymaps.ron`, judged from the installed `package.ron`s alone, so it
/// works without a daemon.
pub fn check_offline(paths: &vett_paths::Paths) -> Vec<String> {
    use crate::files::{self, Manifest, RootConfig};
    let root = match RootConfig::load(paths) {
        Ok(r) => r,
        Err(e) => return vec![e.to_string()],
    };
    let mut catalog = Catalog::default();
    let mut problems = Vec::new();
    for entry in root.packages.iter().filter(|p| p.enabled) {
        let dir = paths.packages_dir().join(&entry.name);
        match Manifest::load(&dir, Some(&entry.name)) {
            Ok(m) => catalog.add_listed(&entry.name, &m.actions),
            Err(e) => problems.push(e.to_string()),
        }
    }
    match files::keymaps(&root.keymaps_path(paths)) {
        Ok(file) => problems.extend(
            catalog
                .resolve(&file)
                .reported()
                .map(|p| format!("keymaps.ron: {p}")),
        ),
        Err(e) => problems.push(e.to_string()),
    }
    problems
}

fn action_context(source: &str, context: &str, view: &ViewContext) -> ActionContext {
    let model = &view.model;
    let strings = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    ActionContext {
        package: source.to_owned(),
        tab: view.tab.clone(),
        context: context.to_owned(),
        focused: model["focused"]
            .is_object()
            .then(|| model["focused"].clone()),
        selected: selected(model).into_iter().cloned().collect(),
        query: model["query"].as_str().unwrap_or_default().to_owned(),
        projects: strings(&model["focus"]),
    }
}

/// The selected rows, in the order shown.
fn selected(model: &Value) -> Vec<&Value> {
    let ids: BTreeSet<&str> = model["selected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    model["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["id"].as_str().is_some_and(|id| ids.contains(id)))
        .collect()
}

/// What a row's `field` holds, as data: a link's label or a badge's text stand for it.
fn cell(row: &Value, field: &str) -> Option<Value> {
    let v = &row[field];
    let v = ["value", "label", "text"]
        .iter()
        .find_map(|k| v.get(k))
        .unwrap_or(v);
    match v {
        Value::String(s) if !s.is_empty() => Some(v.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        Value::Array(a) if !a.is_empty() && a.iter().all(Value::is_string) => Some(v.clone()),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    Placeholder(String),
}

/// Splits on `{name}`; `{{` and `}}` are braces.
fn parts(s: &str) -> Result<Vec<Part>, String> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
                text.push(c);
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err(format!("`{s}`: `{{` without `}}`")),
                    }
                }
                let known = matches!(
                    name.as_str(),
                    "selection" | "tab" | "page" | "project" | "query"
                ) || ["row.", "selection."]
                    .iter()
                    .any(|p| name.strip_prefix(p).is_some_and(|f| !f.is_empty()));
                if !known {
                    return Err(format!(
                        "unknown placeholder `{{{name}}}` (use row.FIELD, selection, \
                         selection.FIELD, tab, page, project or query; `{{{{` is a brace)"
                    ));
                }
                if !text.is_empty() {
                    out.push(Part::Text(std::mem::take(&mut text)));
                }
                out.push(Part::Placeholder(name));
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() || out.is_empty() {
        out.push(Part::Text(text));
    }
    Ok(out)
}

/// The placeholders anywhere in `value`.
fn placeholders(value: &Value) -> Result<Vec<String>, String> {
    Ok(match value {
        Value::String(s) => parts(s)?
            .into_iter()
            .filter_map(|p| match p {
                Part::Placeholder(n) => Some(n),
                Part::Text(_) => None,
            })
            .collect(),
        Value::Array(a) => {
            let mut out = Vec::new();
            for v in a {
                out.extend(placeholders(v)?);
            }
            out
        }
        _ => Vec::new(),
    })
}

/// A literal with its doubled braces undone.
fn unescape(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(s.replace("{{", "{").replace("}}", "}")),
        Value::Array(a) => Value::Array(a.iter().map(unescape).collect()),
        other => other.clone(),
    }
}

/// The value a placeholder stands for.
fn lookup(name: &str, view: &ViewContext) -> Result<Value, String> {
    let model = &view.model;
    let focused = || {
        Some(&model["focused"])
            .filter(|r| r.is_object())
            .ok_or_else(|| "no row is highlighted".to_owned())
    };
    let chosen = || {
        let rows = selected(model);
        if rows.is_empty() {
            Err("nothing is selected".to_owned())
        } else {
            Ok(rows)
        }
    };
    if let Some(field) = name.strip_prefix("row.") {
        return cell(focused()?, field)
            .ok_or_else(|| format!("the highlighted row has no `{field}`"));
    }
    if let Some(field) = name.strip_prefix("selection.") {
        return chosen()?
            .into_iter()
            .map(|r| cell(r, field).ok_or_else(|| format!("a selected row has no `{field}`")))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array);
    }
    match name {
        "selection" => Ok(Value::Array(
            chosen()?.into_iter().map(|r| r["id"].clone()).collect(),
        )),
        "tab" | "page" => Ok(json!(view.tab)),
        "query" => model["query"]
            .as_str()
            .filter(|q| !q.is_empty())
            .map(|q| json!(q))
            .ok_or_else(|| "there is no query".to_owned()),
        "project" => focused()
            .ok()
            .and_then(|r| cell(r, "project"))
            .or_else(|| match model["focus"].as_array().map(Vec::as_slice) {
                Some([one]) => Some(one.clone()),
                _ => None,
            })
            .ok_or_else(|| "there is no one project here".to_owned()),
        _ => Err(format!("unknown placeholder `{{{name}}}`")),
    }
}

fn text_of(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// One pass over what was written: what a placeholder brings in is data and is never read
/// for more placeholders.
fn expand(value: &Value, view: &ViewContext) -> Result<Value, String> {
    match value {
        Value::String(s) => match parts(s)?.as_slice() {
            // The whole string: the value keeps its type.
            [Part::Placeholder(n)] => lookup(n, view).map_err(|e| format!("{{{n}}}: {e}")),
            parts => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        Part::Text(t) => out.push_str(t),
                        Part::Placeholder(n) => {
                            let v = lookup(n, view).map_err(|e| format!("{{{n}}}: {e}"))?;
                            if v.is_array() {
                                return Err(format!(
                                    "{{{n}}} is a list: it cannot be part of text"
                                ));
                            }
                            out.push_str(&text_of(&v));
                        }
                    }
                }
                Ok(Value::String(out))
            }
        },
        Value::Array(a) => {
            let mut out = Vec::new();
            for v in a {
                match expand(v, view)? {
                    // `["{selection}"]` is the selection, not a list holding it.
                    Value::Array(inner) => out.extend(inner),
                    v => out.push(v),
                }
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

/// `value` as `param`'s type. `from_context`: it came from a row, where numbers may be
/// written as text.
pub(crate) fn typed(param: &Param, value: Value, from_context: bool) -> Result<Value, String> {
    let ok = match (param.kind, &value) {
        (ParamType::String, Value::String(s)) => !s.is_empty(),
        (ParamType::Number, Value::Number(_)) | (ParamType::Boolean, Value::Bool(_)) => true,
        (ParamType::Integer, Value::Number(n)) => n.is_i64() || n.is_u64(),
        (ParamType::Strings, Value::Array(a)) => a.iter().all(Value::is_string),
        _ => false,
    };
    if ok {
        return Ok(value);
    }
    if from_context {
        let parsed = match (param.kind, &value) {
            (ParamType::String, Value::Number(_) | Value::Bool(_)) => {
                Some(json!(value.to_string()))
            }
            (ParamType::Integer, Value::String(s)) => s
                .trim_start_matches('#')
                .parse::<i64>()
                .ok()
                .map(Value::from),
            (ParamType::Number, Value::String(s)) => s
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Value::from),
            (ParamType::Boolean, Value::String(s)) => s.parse::<bool>().ok().map(Value::from),
            (ParamType::Strings, Value::String(s)) => Some(json!([s])),
            _ => None,
        };
        if let Some(v) = parsed {
            return Ok(v);
        }
    }
    let kind = match param.kind {
        ParamType::String => "a non-empty string",
        ParamType::Number => "a number",
        ParamType::Integer => "a whole number",
        ParamType::Boolean => "true or false",
        ParamType::Strings => "a list of strings",
    };
    Err(format!(
        "parameter `{}` must be {kind}, not {value}",
        param.name
    ))
}

fn fill(action: &str, params: &[Param], out: &mut Map<String, Value>) -> Result<(), Error> {
    for p in params {
        if out.contains_key(&p.name) {
            continue;
        }
        match &p.default {
            Some(d) => {
                out.insert(p.name.clone(), d.clone());
            }
            None if p.required => {
                return Err(bad(format!("`{action}` needs the parameter `{}`", p.name)));
            }
            None => {}
        }
    }
    Ok(())
}

/// The arguments a binding's parameters come to here and now.
fn arguments(
    action: &str,
    declared: &[Param],
    given: &Map<String, Value>,
    view: &ViewContext,
) -> Result<Map<String, Value>, Error> {
    let mut out = Map::new();
    for (name, value) in given {
        let param = declared
            .iter()
            .find(|p| p.name == *name)
            .ok_or_else(|| bad(format!("`{action}` has no parameter `{name}`")))?;
        let fail = |e: String| bad(format!("`{action}`, parameter `{name}`: {e}"));
        let from_context = !placeholders(value).map_err(fail)?.is_empty();
        let value = expand(value, view).map_err(fail)?;
        let value = typed(param, value, from_context).map_err(fail)?;
        out.insert(name.clone(), value);
    }
    fill(action, declared, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_sdk::protocol::{Command, Size, Surface};

    fn command(tab: &str, name: &str, key: &str, on_item: bool) -> Command {
        Command {
            tab: tab.into(),
            name: name.into(),
            keys: vec![key.into()],
            short: name.into(),
            help: name.into(),
            on_item,
            ..Command::default()
        }
    }

    fn catalog() -> Catalog {
        let mut c = Catalog::default();
        let reviews = Declaration {
            tabs: [
                ("reviews".to_owned(), json!({})),
                ("review_runs".to_owned(), json!({})),
            ]
            .into_iter()
            .collect(),
            commands: vec![
                command("reviews", "inspect", "enter", true),
                command("reviews", "post", "P", true),
                command("reviews", "refresh", "r", false),
                command("review_runs", "edit", "enter", true).in_context("run"),
            ],
            ..Declaration::default()
        };
        assert_eq!(c.add("reviews", &reviews, &[]), Vec::<String>::new());
        let from_pr = command("tasks", "new_from_pr", "w", true)
            .with_param(Param::new("title", ParamType::String).required())
            .with_param(Param::new("number", ParamType::Integer))
            .with_param(Param::new("effort", ParamType::String).or("medium"))
            .accepting(&["reviews:row"]);
        let tasks = Declaration {
            tabs: [("tasks".to_owned(), json!({}))].into_iter().collect(),
            commands: vec![from_pr.clone(), command("tasks", "open", "o", false)],
            ..Declaration::default()
        };
        let listed = [
            ActionEntry {
                id: "row:new_from_pr".into(),
                params: from_pr.params.clone(),
                accepts: from_pr.accepts.clone(),
            },
            ActionEntry {
                id: "page:open".into(),
                ..ActionEntry::default()
            },
        ];
        assert_eq!(c.add("tasks", &tasks, &listed), Vec::<String>::new());
        c
    }

    fn view(tab: &str) -> ViewContext {
        ViewContext {
            tab: tab.into(),
            surface: Surface::Tui,
            size: Size {
                width: 80.0,
                height: 24.0,
            },
            model: json!({
                "focused": { "id": "a", "title": "Fix {row.id}; $(rm)", "number": "#7" },
                "rows": [{ "id": "a" }, { "id": "b" }],
                "selected": [],
                "query": "",
                "focus": [],
            }),
            state: json!({}),
        }
    }

    fn keys<'a>(r: &'a Resolved, tab: &str, key: &str) -> Vec<(&'a str, &'a str)> {
        let package = if tab.starts_with("review") {
            "reviews"
        } else {
            tab
        };
        r.tabs[&format!("{package}:{tab}")]
            .iter()
            .filter(|b| b.key == key)
            .map(|b| (b.context.as_str(), b.action.as_str()))
            .collect()
    }

    #[test]
    fn the_file_is_laid_over_the_defaults() {
        let file = KeyFile::parse(
            r#"{
                "global": { "n": "vett:list:down", "ctrl-t": "tasks:page:open" },
                "reviews:row": {
                    "p": "reviews:row:post",
                    "T": (action: "tasks:row:new_from_pr", params: {"title": "{row.title}"}),
                },
            }"#,
        )
        .unwrap();
        let r = catalog().resolve(&file);
        assert_eq!(r.problems, Vec::<String>::new());
        assert_eq!(r.builtins["down"], ["n"]);
        assert_eq!(r.builtins["up"], ["k", "up"]);
        assert_eq!(keys(&r, "reviews", "p"), [("row", "reviews:row:post")]);
        assert_eq!(keys(&r, "reviews", "P"), [] as [(&str, &str); 0]);
        assert_eq!(
            keys(&r, "reviews", "enter"),
            [("row", "action:reviews:reviews:inspect")]
        );
        assert_eq!(
            keys(&r, "review_runs", "enter"),
            [("run", "action:reviews:review_runs:edit")]
        );
        assert_eq!(
            keys(&r, "reviews", "ctrl+t"),
            [("global", "tasks:page:open")]
        );
    }

    #[test]
    fn mistakes_are_named() {
        let file = KeyFile::parse(
            r#"{
                "global": { "x": "tasks:row:nope", "y": "bad", "z": "vett:list:fly" },
                "nobody:row": { "a": "reviews:row:post" },
                "reviews:row": {
                    "b": "tasks:row:new_from_pr",
                    "c": (action: "tasks:row:new_from_pr", params: {"title": 3}),
                    "d": (action: "tasks:row:new_from_pr", params: {"title": "t", "colour": "red"}),
                    "e": (action: "tasks:row:new_from_pr", params: {"title": "{env.HOME}"}),
                    "f": 4,
                    "g": "reviews:row:post", "g": "reviews:row:inspect",
                },
            }"#,
        )
        .unwrap();
        let problems = catalog().resolve(&file).problems.join("\n");
        for wanted in [
            "`tasks:row:nope`: `tasks` has no action",
            "`bad` is not `action:package:page:action`",
            "no action `vett:list:fly`",
            "\"nobody:row\" is not",
            "needs the parameter `title`",
            "`title` must be a non-empty string",
            "no parameter `colour`",
            "unknown placeholder `{env.HOME}`",
            "`f`: must be",
            "`g` is bound twice",
        ] {
            assert!(problems.contains(wanted), "{wanted}\n{problems}");
        }
    }

    #[test]
    fn placeholders_are_data_and_missing_ones_are_errors() {
        let c = catalog();
        let act = |params: Value| {
            c.act(
                "tasks:row:new_from_pr",
                "row",
                &params,
                &view("reviews:reviews"),
            )
        };
        let step = act(json!({ "title": "{row.title}", "number": "{row.number}" })).unwrap();
        let Step::Open { tab, command, args } = step else {
            panic!("another package's action opens its tab");
        };
        assert_eq!(
            (tab.as_str(), command.as_str()),
            ("tasks:tasks", "new_from_pr")
        );
        // The row's own braces and shell syntax stay as they are.
        assert_eq!(args["title"], "Fix {row.id}; $(rm)");
        assert_eq!(args["number"], 7);
        assert_eq!(args["effort"], "medium");
        assert_eq!(ActionContext::of(&args).unwrap().package, "reviews");

        for (params, wanted) in [
            (json!({ "title": "{row.branch}" }), "has no `branch`"),
            (json!({ "title": "{selection}" }), "nothing is selected"),
            (json!({ "title": "x {query}" }), "there is no query"),
            (json!({}), "needs the parameter `title`"),
        ] {
            let e = act(params).unwrap_err();
            assert!(e.message.contains(wanted), "{e}");
        }
    }

    #[test]
    fn contexts_it_cannot_use_and_unexported_actions_are_refused() {
        let c = catalog();
        let e = c
            .act(
                "tasks:row:new_from_pr",
                "run",
                &json!({}),
                &view("reviews:review_runs"),
            )
            .unwrap_err();
        assert!(
            e.message
                .contains("cannot be used on reviews:run: it takes reviews:row"),
            "{e}"
        );
        let e = c
            .act("reviews:row:post", "page", &json!({}), &view("tasks:tasks"))
            .unwrap_err();
        assert!(e.message.contains("does not export"), "{e}");
        assert_eq!(
            c.act(
                "reviews:row:post",
                "row",
                &json!({}),
                &view("reviews:reviews")
            )
            .unwrap(),
            Step::Command {
                command: "post".into(),
                args: json!({})
            }
        );
    }

    fn parsed(text: &str) -> Resolved {
        let r = catalog().resolve(&KeyFile::parse(text).unwrap());
        assert_eq!(r.problems, Vec::<String>::new());
        r
    }

    const NONE: [(&str, &str); 0] = [];

    #[test]
    fn a_page_group_holds_the_keys_of_its_rows_and_itself() {
        let r = parsed(
            r#"{
                "global": { "n": "shell:list:down", "Q": "shell:app:quit" },
                "page:reviews:reviews": {
                    "p": "action:reviews:reviews:post",
                    "r": "action:reviews:reviews:inspect",
                    "T": (action: "action:tasks:tasks:new_from_pr", params: {"title": "{row.title}"}),
                    "ctrl-t": "action:tasks:tasks:open",
                },
                "page:reviews:review_runs": { "enter": "none" },
            }"#,
        );
        assert_eq!(r.builtins["down"], ["n"]);
        assert_eq!(r.global["quit"], ["Q"]);
        let on = |key| keys(&r, "reviews", key);
        assert_eq!(on("p"), [("row", "action:reviews:reviews:post")]);
        assert_eq!(on("P"), NONE, "moved to `p`");
        // The key was the page's own `refresh`; it is the row action's now.
        assert_eq!(on("r"), [("row", "action:reviews:reviews:inspect")]);
        assert_eq!(on("enter"), NONE, "moved to `r`");
        assert_eq!(on("T"), [("row", "action:tasks:tasks:new_from_pr")]);
        assert_eq!(on("ctrl+t"), [("page", "action:tasks:tasks:open")]);
        assert_eq!(keys(&r, "review_runs", "enter"), NONE, "unbound");
        assert_eq!(keys(&r, "review_runs", "p"), NONE, "another page");
    }

    #[test]
    fn a_page_group_wins_over_an_earlier_group() {
        let r = parsed(
            r#"{
                "reviews:row": { "p": "reviews:row:inspect", "i": "reviews:row:inspect" },
                "page:reviews:reviews": { "p": "action:reviews:reviews:post" },
            }"#,
        );
        assert_eq!(
            keys(&r, "reviews", "p"),
            [("row", "action:reviews:reviews:post")]
        );
        assert_eq!(keys(&r, "reviews", "i"), [("row", "reviews:row:inspect")]);
    }

    #[test]
    fn a_pane_group_binds_the_detail() {
        let r =
            parsed(r#"{ "pane:reviews:reviews:detail": { "p": "action:reviews:reviews:post" } }"#);
        assert_eq!(
            keys(&r, "reviews", "p"),
            [("detail", "action:reviews:reviews:post")]
        );
        assert_eq!(keys(&r, "review_runs", "p"), NONE);
        assert_eq!(
            keys(&r, "reviews", "P"),
            [("row", "action:reviews:reviews:post")],
            "its key outside the pane stays"
        );
    }

    #[test]
    fn mistakes_in_the_new_spelling_are_named() {
        let file = KeyFile::parse(
            r#"{
                "global": { "x": "action:tasks:tasks:nope", "z": "shell:list:fly" },
                "page:reviews:nope": { "a": "none" },
                "page:nobody:x": { "a": "none" },
                "pane:reviews:reviews:nope": { "a": "none" },
                "page:reviews:reviews": {
                    "b": "action:tasks:tasks:new_from_pr",
                    "c": "shell:list:down",
                    "d": "action:reviews:review_runs:post",
                },
            }"#,
        )
        .unwrap();
        let problems = catalog().resolve(&file).problems.join("\n");
        for wanted in [
            "page `tasks` of `tasks` has no action `nope`",
            "no action `shell:list:fly`",
            "\"page:reviews:nope\" is not",
            "\"page:nobody:x\" is not",
            "\"pane:reviews:reviews:nope\" is not",
            "needs the parameter `title`",
            "vett's own actions are bound under \"global\"",
            "page `review_runs` of `reviews` has no action `post`",
        ] {
            assert!(problems.contains(wanted), "{wanted}\n{problems}");
        }
    }

    #[test]
    fn an_action_named_with_its_page_runs_there() {
        let mut c = Catalog::default();
        let two = Declaration {
            tabs: [("a".to_owned(), json!({})), ("b".to_owned(), json!({}))]
                .into_iter()
                .collect(),
            commands: vec![
                command("a", "new", "n", false),
                command("b", "new", "n", false),
            ],
            ..Declaration::default()
        };
        assert_eq!(c.add("p", &two, &[]), Vec::<String>::new());
        let act = |action| c.act(action, "page", &json!({}), &view("p:a")).unwrap();
        assert!(matches!(act("action:p:a:new"), Step::Command { .. }));
        assert!(matches!(act("p:page:new"), Step::Command { .. }));
        let Step::Open { tab, .. } = act("action:p:b:new") else {
            panic!("the other page's action opens it");
        };
        assert_eq!(tab, "p:b");
    }

    #[test]
    fn a_row_action_accepts_pages() {
        for (pattern, page, ok) in [
            ("page:reviews:reviews", "reviews", true),
            ("page:reviews:reviews", "review_runs", false),
            ("page:reviews:*", "review_runs", true),
            ("page:prs:*", "reviews", false),
            ("reviews:row", "reviews", true),
            ("*:row", "reviews", true),
            ("*", "review_runs", true),
        ] {
            assert_eq!(
                accepts(pattern, "reviews", page, "row"),
                ok,
                "{pattern} {page}"
            );
        }
    }

    #[test]
    fn earlier_lines_for_tabs_and_pages_are_ignored() {
        for file in [
            r#"{ "global": {
                "tab": "vett:shell:next_tab", "]": "vett:shell:next_tab",
                "shift+tab": "vett:shell:prev_tab", "[": "vett:shell:prev_tab",
            } }"#,
            r#"{ "global": { "tab": "shell:tab:next", "shift+tab": "shell:tab:prev",
                "]": "shell:tab:next" } }"#,
        ] {
            let r = parsed(file);
            assert_eq!(r.global["next_page"], ["]"]);
            assert_eq!(r.global["prev_page"], ["["]);
            assert!(!r.global.contains_key("next_tab"));
            assert_eq!(r.problems, NONE_KEYS);
            assert!(r.outdated[0].contains("`tab`"), "{:?}", r.outdated);
        }
    }

    #[test]
    fn no_package_gets_the_keys_that_turn_pages() {
        let mut c = Catalog::default();
        let declared = Declaration {
            tabs: [("a".to_owned(), json!({}))].into_iter().collect(),
            commands: vec![
                command("a", "next", "}", false),
                command("a", "stolen", "]", false),
                command("a", "mine", ">", false),
            ],
            ..Declaration::default()
        };
        c.add("p", &declared, &[]);
        let keys = |r: &Resolved| -> Vec<(String, String)> {
            let all = r.tabs["p:a"].iter();
            all.map(|b| (b.key.clone(), b.action.clone())).collect()
        };
        let bound = |k: &str, a: &str| (k.to_owned(), format!("action:p:a:{a}"));
        let r = c.resolve(&KeyFile::default());
        assert_eq!(keys(&r), [bound("}", "next"), bound(">", "mine")]);
        assert!(r.problems[0].contains("`action:p:a:stolen` cannot be on `]`"));

        // Neither does a `keymaps.ron`, such as one vett wrote when it had `]` there: the
        // action has its default key.
        let file = KeyFile::parse(
            r#"{ "global": { "}": "shell:switch_alt:next", "[": "action:p:a:next",
                    ">": "shell:switch:next" },
                "page:p:a": { "]": "action:p:a:next" } }"#,
        )
        .unwrap();
        let r = c.resolve(&file);
        assert_eq!(
            keys(&r),
            [bound("}", "next")],
            "nor a key put there instead"
        );
        assert_eq!(r.global["next_page"], [">"]);
        let said = r.outdated.join("\n");
        for wanted in [
            "`}` no longer turn pages",
            "\"global\" `[`",
            "\"page:p:a\" `]`",
        ] {
            assert!(said.contains(wanted), "{wanted}: {said}");
        }
    }

    const NONE_KEYS: [&str; 0] = [];

    #[test]
    fn a_key_goes_to_a_page() {
        let c = catalog();
        let file = KeyFile::parse(
            r#"{ "page:reviews:reviews": {
                "V": (go: "page:reviews:review_runs", query: "title:{row.title}"),
                "W": "page:tasks:tasks",
                "X": "page:tasks:nope",
                "Y": (go: "page:tasks:tasks", params: {}),
            } }"#,
        )
        .unwrap();
        let r = c.resolve(&file);
        assert_eq!(r.problems.len(), 2, "{:?}", r.problems);
        let on = |key: &str| {
            let b = r.tabs["reviews:reviews"]
                .iter()
                .find(|b| b.key == key)
                .unwrap();
            c.act(&b.action, &b.context, &b.params, &view("reviews:reviews"))
        };
        assert_eq!(
            on("V").unwrap(),
            Step::Go {
                page: "reviews:review_runs".into(),
                query: Some("title:Fix {row.id}; $(rm)".into())
            }
        );
        assert_eq!(
            on("W").unwrap(),
            Step::Go {
                page: "tasks:tasks".into(),
                query: None
            }
        );
    }

    #[test]
    fn earlier_spellings_are_listed_once_with_todays() {
        let outdated = parsed(
            r#"{
                "global": { "n": "vett:list:down", "m": "vett:list:down", "]": "vett:shell:next_tab" },
                "reviews:run": { "e": "reviews:run:edit" },
            }"#,
        )
        .outdated;
        assert_eq!(outdated.len(), 2, "{outdated:?}");
        for wanted in [
            "`vett:list:down` is now `shell:list:down`",
            "`reviews:run` is now `page:reviews:review_runs`",
            "`reviews:run:edit` is now `action:reviews:review_runs:edit`",
        ] {
            assert_eq!(outdated[0].matches(wanted).count(), 1, "{outdated:?}");
        }
        assert!(outdated[1].contains("`]`"), "{outdated:?}");
        assert!(!outdated[0].contains("next_tab"), "{outdated:?}");

        let today = r#"{ "global": { "n": "shell:list:down", "]": "shell:switch:next", "x": "none" },
            "page:reviews:reviews": { "V": "page:tasks:tasks" } }"#;
        assert_eq!(parsed(today).outdated, Vec::<String>::new());
    }

    /// Github as it is after taking over `prs` and `reviews`: one action name, two pages,
    /// two keys.
    fn merged() -> Catalog {
        let mut c = Catalog::default();
        let github = Declaration {
            tabs: ["prs", "requests", "runs"]
                .map(|t| (t.to_owned(), json!({})))
                .into_iter()
                .collect(),
            commands: vec![
                command("prs", "inspect", "enter", true),
                command("prs", "milestone", "m", true),
                command("requests", "inspect", "i", true),
                command("requests", "milestone", "M", true),
                command("runs", "post", "P", true).in_context("run"),
            ],
            ..Declaration::default()
        };
        let listed =
            ["prs:inspect", "prs:milestone", "row:milestone", "runs:post"].map(|id| ActionEntry {
                id: id.into(),
                ..ActionEntry::default()
            });
        let problems = c.add("github", &github, &listed);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`requests:inspect` is not listed"));
        c
    }

    fn on(r: &Resolved, page: &str, name: &str) -> Vec<String> {
        r.tabs[&format!("github:{page}")]
            .iter()
            .filter(|b| b.action.ends_with(&format!(":{name}")))
            .map(|b| b.key.clone())
            .collect()
    }

    #[test]
    fn actions_of_two_pages_share_a_name_but_no_keys() {
        let r = merged().resolve(&KeyFile::default());
        assert_eq!(on(&r, "prs", "inspect"), ["enter"]);
        assert_eq!(on(&r, "requests", "inspect"), ["i"]);
        assert_eq!(on(&r, "prs", "milestone"), ["m"]);
        assert_eq!(on(&r, "requests", "milestone"), ["M"]);
    }

    #[test]
    fn a_file_from_before_the_packages_merged_keeps_its_keys() {
        let file = KeyFile::parse(
            r#"{
                "prs:row": { "x": "prs:row:milestone" },
                "page:reviews:requests": { "z": "action:reviews:requests:milestone" },
                "reviews:run": { "p": "reviews:run:post", "G": "page:prs:prs" },
            }"#,
        )
        .unwrap();
        let c = merged();
        let r = c.resolve(&file);
        assert_eq!(r.problems, Vec::<String>::new());
        assert_eq!(on(&r, "prs", "milestone"), ["x"]);
        assert_eq!(on(&r, "requests", "milestone"), ["z"]);
        assert_eq!(on(&r, "requests", "inspect"), ["i"], "as before");
        assert_eq!(on(&r, "runs", "post"), ["p"]);
        for wanted in [
            "`prs:row` is now `page:github:prs`",
            "`prs:row:milestone` is now `action:github:prs:milestone`",
            "`page:reviews:requests` is now `page:github:requests`",
            "`action:reviews:requests:milestone` is now `action:github:requests:milestone`",
            "`page:prs:prs` is now `page:github:prs`",
        ] {
            assert!(r.outdated[0].contains(wanted), "{wanted}\n{:?}", r.outdated);
        }
        // Pressed, they do what they say.
        let act = |a: &str, tab: &str| c.act(a, "row", &json!({}), &view(tab)).unwrap();
        assert!(matches!(
            act("reviews:row:milestone", "github:requests"),
            Step::Command { .. }
        ));
        let Step::Go { page, .. } = act("page:prs:prs", "github:runs") else {
            panic!("a page is somewhere to go");
        };
        assert_eq!(page, "github:prs");
        // A page another part had is not one of this part's.
        let wrong = r#"{ "page:prs:runs": { "p": "action:prs:runs:post" } }"#;
        assert_eq!(c.resolve(&KeyFile::parse(wrong).unwrap()).problems.len(), 1);
    }

    #[test]
    fn a_new_group_goes_before_the_earlier_one() {
        let file = KeyFile::parse(
            r#"{
                "page:prs:prs": { "x": "action:prs:prs:inspect" },
                "page:github:prs": { "x": "action:github:prs:milestone" },
            }"#,
        );
        let r = merged().resolve(&file.unwrap());
        assert_eq!(on(&r, "prs", "milestone"), ["x"]);
        assert_eq!(on(&r, "prs", "inspect"), [""; 0]);
    }

    #[test]
    fn accepting_an_earlier_package_accepts_its_pages() {
        for (pattern, page, ok) in [
            ("reviews:row", "requests", true),
            ("reviews:row", "prs", false),
            ("page:prs:prs", "prs", true),
            ("page:prs:*", "requests", false),
            ("page:github:*", "requests", true),
        ] {
            assert_eq!(
                accepts(pattern, "github", page, "row"),
                ok,
                "{pattern} {page}"
            );
        }
    }

    /// `github` with two pages, and the packages of `adds` in that order, each with an
    /// action `new` (`title` needed) and one `open` for no row.
    fn adding(adds: &[(&str, &str, &str, &str)]) -> Catalog {
        let mut c = Catalog::default();
        let github = Declaration {
            tabs: [
                ("prs".to_owned(), json!({})),
                ("items".to_owned(), json!({})),
            ]
            .into_iter()
            .collect(),
            commands: vec![
                command("prs", "merge", "M", true),
                command("prs", "refresh", "r", false),
                command("items", "inspect", "enter", true),
            ],
            ..Declaration::default()
        };
        c.add("github", &github, &[]);
        for (by, to, action, key) in adds {
            let title = Param::new("title", ParamType::String).required();
            let own = Declaration {
                tabs: [("own".to_owned(), json!({}))].into_iter().collect(),
                commands: vec![
                    command("own", "new", "n", true).with_param(title),
                    command("own", "open", "o", false),
                ],
                ..Declaration::default()
            };
            c.add(by, &own, &[]);
            let listed = c.listing(by);
            c.add(by, &own, &listed);
            let params = match *action {
                "new" => [("title".to_owned(), json!("{row.title}"))]
                    .into_iter()
                    .collect(),
                _ => Map::new(),
            };
            c.add_to_pages(
                by,
                &[AddEntry {
                    to: (*to).to_owned(),
                    action: (*action).to_owned(),
                    key: (*key).to_owned(),
                    params,
                }],
            );
        }
        c
    }

    /// The keys other packages have on github's pull requests, and what was reported.
    fn added_to_prs(c: &Catalog, file: &str) -> (Vec<(String, String)>, Vec<String>) {
        let r = c.resolve(&KeyFile::parse(file).unwrap());
        assert_eq!(r.problems, Vec::<String>::new());
        let others = r.tabs["github:prs"]
            .iter()
            .filter(|b| b.action.starts_with("action:") && !b.action.starts_with("action:github"))
            .map(|b| (b.key.clone(), b.action.clone()))
            .collect();
        (others, r.not_added)
    }

    const ON_PRS: (&str, &str, &str, &str) = ("tasks", "page:github:prs", "new", "T");

    #[test]
    fn a_package_adds_an_action_to_anothers_page() {
        let c = adding(&[ON_PRS, ("rust", "page:github:prs", "open", "b")]);
        let r = c.resolve(&KeyFile::default());
        assert_eq!(r.not_added, Vec::<String>::new());
        let on = |key: &str| r.tabs["github:prs"].iter().find(|b| b.key == key).unwrap();
        assert_eq!(on("T").action, "action:tasks:own:new");
        assert_eq!(on("T").from.as_deref(), Some("tasks"));
        assert!(on("T").row && on("T").item);
        assert!(!on("b").row, "about the page");
        assert_eq!(on("M").from, None);
        assert!(!r.tabs["github:items"].iter().any(|b| b.key == "T"));

        // It takes the page's rows without saying so in `accepts`.
        let press = |page: &str| {
            let params = json!({ "title": "{row.title}" });
            c.act("action:tasks:own:new", "row", &params, &view(page))
        };
        let Ok(Step::Open { tab, command, args }) = press("github:prs") else {
            panic!("{:?}", press("github:prs"));
        };
        assert_eq!((tab.as_str(), command.as_str()), ("tasks:own", "new"));
        assert_eq!(args["title"], "Fix {row.id}; $(rm)");
        assert_eq!(args["from"]["package"], "github");
        assert_eq!(press("github:items").unwrap_err().code, "bad_request");
    }

    #[test]
    fn an_added_action_needs_its_page() {
        let mut c = Catalog::default();
        let on = |to: &str| AddEntry {
            to: to.into(),
            action: "new".into(),
            key: "T".into(),
            params: Map::new(),
        };
        c.add_to_pages("tasks", &[on("page:github:prs")]);
        let said = c.resolve(&KeyFile::default()).not_added;
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("`github` is not running"), "{said:?}");
        c.starting("github");
        assert_eq!(
            c.resolve(&KeyFile::default()).not_added,
            Vec::<String>::new()
        );

        let c = adding(&[("tasks", "page:github:nope", "new", "T")]);
        let said = c.resolve(&KeyFile::default()).not_added;
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("no page `nope`"), "{said:?}");
    }

    #[test]
    fn the_page_keeps_its_key_and_the_first_package_gets_a_free_one() {
        let c = adding(&[("tasks", "page:github:prs", "new", "M")]);
        let (keys, said) = added_to_prs(&c, "{}");
        assert_eq!(keys, []);
        assert!(said[0].contains("uses its key `M` itself"), "{said:?}");

        let c = adding(&[ON_PRS, ("rust", "page:github:prs", "open", "T")]);
        let (keys, said) = added_to_prs(&c, "{}");
        assert_eq!(keys, [("T".into(), "action:tasks:own:new".into())]);
        assert!(said[0].contains("`tasks` has its key `T`"), "{said:?}");
        let c = adding(&[("rust", "page:github:prs", "open", "T"), ON_PRS]);
        assert_eq!(
            added_to_prs(&c, "{}").0,
            [("T".into(), "action:rust:own:open".into())]
        );
    }

    #[test]
    fn the_persons_keys_win_over_added_ones() {
        let c = adding(&[ON_PRS]);
        for file in [
            r#"{ "page:github:prs": { "T": "action:github:prs:refresh" } }"#,
            r#"{ "page:github:prs": { "T": "none" } }"#,
            r#"{ "global": { "T": "shell:app:quit" } }"#,
        ] {
            assert_eq!(added_to_prs(&c, file), (vec![], vec![]), "{file}");
        }
        // Another key for it: the one it wanted is free, and its parameters go along.
        let file = r#"{ "page:github:prs": { "W": "action:tasks:own:new" } }"#;
        let (keys, said) = added_to_prs(&c, file);
        assert_eq!(keys, [("W".into(), "action:tasks:own:new".into())]);
        assert_eq!(said, Vec::<String>::new());
        let r = c.resolve(&KeyFile::parse(file).unwrap());
        let w = r.tabs["github:prs"].iter().find(|b| b.key == "W").unwrap();
        assert_eq!(w.params, json!({ "title": "{row.title}" }));
    }

    #[test]
    fn a_key_bound_to_an_action_that_went_elsewhere_follows_it() {
        let mut c = Catalog::default();
        let github = Declaration {
            tabs: [("prs".to_owned(), json!({}))].into_iter().collect(),
            commands: vec![command("prs", "merge", "M", true)],
            ..Declaration::default()
        };
        c.add("github", &github, &[]);
        let files = [
            r#"{ "page:github:prs": { "z": "action:github:prs:task" } }"#,
            r#"{ "prs:row": { "z": "prs:row:task" } }"#,
        ];
        for file in files {
            let r = c.resolve(&KeyFile::parse(file).unwrap());
            assert!(r.problems[0].contains("`tasks` is not running"), "{r:?}");
        }
        let tasks = Declaration {
            tabs: [("tasks".to_owned(), json!({}))].into_iter().collect(),
            commands: vec![
                command("tasks", "new_from_pr", "", true)
                    .with_param(Param::new("title", ParamType::String).required()),
            ],
            ..Declaration::default()
        };
        c.add("tasks", &tasks, &[]);
        c.add_to_pages(
            "tasks",
            &[AddEntry {
                to: "page:github:prs".into(),
                action: "new_from_pr".into(),
                key: "l".into(),
                params: [("title".to_owned(), json!("{row.title}"))]
                    .into_iter()
                    .collect(),
            }],
        );
        for file in files {
            let (keys, said) = added_to_prs(&c, file);
            assert_eq!(
                keys,
                [("z".into(), "action:tasks:tasks:new_from_pr".into())],
                "{file}"
            );
            assert_eq!(said, Vec::<String>::new());
            let r = c.resolve(&KeyFile::parse(file).unwrap());
            assert!(
                r.outdated[0].contains("is now `action:tasks:tasks:new_from_pr`"),
                "{r:?}"
            );
        }
    }
}
