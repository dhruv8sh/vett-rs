//! Which projects a window shows, and the dialog that chooses them: the same in the terminal
//! and on the desktop, which only draw it.

use vett_api::FocusGroupDto;

/// The projects a window shows; none means every one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focus {
    pub projects: Vec<String>,
    /// The group they were chosen by.
    pub group: Option<FocusGroupDto>,
}

impl Focus {
    /// These projects, whatever groups there are.
    pub fn on(projects: Vec<String>) -> Self {
        Self {
            projects,
            group: None,
        }
    }

    /// `None` for a group without projects: an empty focus would mean every one.
    pub fn group(group: &FocusGroupDto) -> Option<Self> {
        (!group.projects.is_empty()).then(|| Self {
            projects: group.projects.clone(),
            group: Some(group.clone()),
        })
    }

    /// What a header calls it: the group's name, or the projects.
    pub fn name(&self) -> String {
        match &self.group {
            Some(g) => g.name.clone(),
            None => self.projects.join(", "),
        }
    }

    /// Goes along with what became of the group. A deleted one leaves its projects in focus.
    /// Returns whether the projects changed.
    pub fn follow(&mut self, groups: &[FocusGroupDto]) -> bool {
        let Some(mine) = &self.group else {
            return false;
        };
        let now = groups.iter().find(|g| g.id == mine.id);
        let Some(next) = now.and_then(Self::group) else {
            self.group = None;
            return false;
        };
        let changed = next.projects != self.projects;
        *self = next;
        changed
    }
}

/// A change to the groups the daemon keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupChange {
    Save { name: String, projects: Vec<String> },
    Rename { name: String, to: String },
    Delete { name: String },
}

/// What a key in the dialog comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusStep {
    Close,
    /// Focus this and close.
    Focus(Focus),
    /// Ask the daemon; the dialog stays.
    Change(GroupChange),
}

/// What the dialog asks before it goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusAsk {
    /// The name to save the ticked projects under.
    Save { name: String },
    /// The new name of a group.
    Rename { from: String, name: String },
    /// Whether to replace the group of this name.
    Replace { name: String },
    /// Whether to delete the group of this name.
    Delete { name: String },
}

/// One line that can be highlighted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusItem<'a> {
    Group {
        group: &'a FocusGroupDto,
        /// It is what the window shows.
        shown: bool,
    },
    Project {
        name: &'a str,
        ticked: bool,
    },
}

/// The dialog. Its items are the groups, then the projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FocusDialog {
    groups: Vec<FocusGroupDto>,
    projects: Vec<(String, bool)>,
    cursor: usize,
    /// The id of the group the window shows.
    shown: Option<String>,
    ask: Option<FocusAsk>,
    /// Why the last key did nothing.
    note: Option<String>,
    /// The group just saved or renamed, highlighted once the daemon has it.
    saved: Option<String>,
}

const NAME_CHARS: usize = 40;

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl FocusDialog {
    pub fn new(groups: &[FocusGroupDto], projects: &[String], focus: &Focus) -> Self {
        let mut out = Self {
            groups: groups.to_vec(),
            projects: projects.iter().map(|p| (p.clone(), false)).collect(),
            shown: focus.group.as_ref().map(|g| g.id.clone()),
            ..Self::default()
        };
        out.tick(&focus.projects);
        out
    }

    pub fn items(&self) -> impl Iterator<Item = FocusItem<'_>> {
        let groups = self.groups.iter().map(|group| FocusItem::Group {
            group,
            shown: self.shown.as_ref() == Some(&group.id),
        });
        groups.chain(
            self.projects
                .iter()
                .map(|(name, ticked)| FocusItem::Project {
                    name,
                    ticked: *ticked,
                }),
        )
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn ask(&self) -> Option<&FocusAsk> {
        self.ask.as_ref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// The group highlighted.
    pub fn on_group(&self) -> Option<&FocusGroupDto> {
        self.groups.get(self.cursor)
    }

    fn tick(&mut self, projects: &[String]) {
        for (p, on) in &mut self.projects {
            *on = projects.iter().any(|f| same(f, p));
        }
    }

    fn ticked(&self) -> Vec<String> {
        let on = self.projects.iter().filter(|p| p.1);
        on.map(|p| p.0.clone()).collect()
    }

    /// What the daemon has now. The highlight stays on its item, the ticks as they are.
    pub fn update(&mut self, groups: &[FocusGroupDto], projects: &[String]) {
        let on = self.on_group().map(|g| g.id.clone());
        let on_project = self
            .cursor
            .checked_sub(self.groups.len())
            .and_then(|i| self.projects.get(i))
            .map(|p| p.0.clone());
        let ticked = self.ticked();
        self.groups = groups.to_vec();
        self.projects = projects.iter().map(|p| (p.clone(), false)).collect();
        self.tick(&ticked);
        let saved = self.saved.as_ref();
        let saved = saved.and_then(|s| groups.iter().position(|g| same(&g.name, s)));
        if saved.is_some() {
            self.saved = None;
        }
        let project = || projects.iter().position(|p| Some(p) == on_project.as_ref());
        self.cursor = saved
            .or_else(|| groups.iter().position(|g| Some(&g.id) == on.as_ref()))
            .or_else(|| project().map(|i| groups.len() + i))
            .unwrap_or(self.cursor)
            .min(self.len().saturating_sub(1));
    }

    fn len(&self) -> usize {
        self.groups.len() + self.projects.len()
    }

    /// The name being typed.
    pub fn name(&self) -> Option<&str> {
        match &self.ask {
            Some(FocusAsk::Save { name } | FocusAsk::Rename { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// Replaces the name being typed.
    pub fn set_name(&mut self, text: &str) {
        if let Some(FocusAsk::Save { name } | FocusAsk::Rename { name, .. }) = &mut self.ask {
            *name = text.chars().take(NAME_CHARS).collect();
        }
    }

    /// A click on item `i`: a group is chosen, a project ticked.
    pub fn pick(&mut self, i: usize) -> Option<FocusStep> {
        if self.ask.is_some() || i >= self.len() {
            return None;
        }
        self.cursor = i;
        self.key(if i < self.groups.len() {
            "enter"
        } else {
            "space"
        })
    }

    pub fn key(&mut self, key: &str) -> Option<FocusStep> {
        self.note = None;
        if let Some(ask) = self.ask.take() {
            return self.answer(ask, key);
        }
        match key {
            "esc" | "q" => return Some(FocusStep::Close),
            "up" | "k" => self.cursor = self.cursor.saturating_sub(1),
            "down" | "j" => self.cursor = (self.cursor + 1).min(self.len().saturating_sub(1)),
            "space" => {
                if let Some(projects) = self.on_group().map(|g| g.projects.clone()) {
                    self.tick(&projects);
                } else {
                    let at = self.cursor - self.groups.len();
                    if let Some(p) = self.projects.get_mut(at) {
                        p.1 = !p.1;
                    }
                }
            }
            "a" => {
                self.tick(&[]);
                // `enter` applies the ticks from there, not a group.
                self.cursor = self.cursor.max(self.groups.len());
            }
            "enter" => return self.choose(),
            "s" if self.ticked().is_empty() => {
                self.note = Some("tick the projects of the group first".into());
            }
            "s" => {
                let shown = self
                    .groups
                    .iter()
                    .find(|g| Some(&g.id) == self.shown.as_ref());
                let name = self.on_group().or(shown).map(|g| g.name.clone());
                self.ask = Some(FocusAsk::Save {
                    name: name.unwrap_or_default(),
                });
            }
            "r" | "d" => {
                let Some(name) = self.on_group().map(|g| g.name.clone()) else {
                    self.note = Some("highlight a group first".into());
                    return None;
                };
                self.ask = Some(match key {
                    "r" => FocusAsk::Rename {
                        from: name.clone(),
                        name,
                    },
                    _ => FocusAsk::Delete { name },
                });
            }
            _ => {}
        }
        None
    }

    fn choose(&mut self) -> Option<FocusStep> {
        if let Some(g) = self.on_group() {
            let focus = Focus::group(g);
            if focus.is_none() {
                self.note = Some(format!("`{}` has no projects any more", g.name));
            }
            return focus.map(FocusStep::Focus);
        }
        let projects = self.ticked();
        // Ticks left as the group has them are still the group.
        let group = self.groups.iter().find(|g| {
            Some(&g.id) == self.shown.as_ref()
                && g.projects.len() == projects.len()
                && g.projects.iter().all(|p| projects.contains(p))
        });
        let focus = group.and_then(Focus::group);
        Some(FocusStep::Focus(focus.unwrap_or(Focus::on(projects))))
    }

    fn answer(&mut self, mut ask: FocusAsk, key: &str) -> Option<FocusStep> {
        match &mut ask {
            FocusAsk::Replace { name } | FocusAsk::Delete { name } => {
                if !matches!(key, "y" | "Y") {
                    return None;
                }
                let name = name.clone();
                return Some(FocusStep::Change(match ask {
                    FocusAsk::Replace { .. } => self.save(name),
                    _ => GroupChange::Delete { name },
                }));
            }
            FocusAsk::Save { name } | FocusAsk::Rename { name, .. } => match key {
                "esc" => return None,
                "enter" => return self.named(ask),
                "backspace" => {
                    name.pop();
                }
                key => {
                    let c = if key == "space" { " " } else { key };
                    if c.chars().count() == 1 && name.chars().count() < NAME_CHARS {
                        name.push_str(c);
                    }
                }
            },
        }
        self.ask = Some(ask);
        None
    }

    fn save(&mut self, name: String) -> GroupChange {
        self.saved = Some(name.clone());
        let projects = self.ticked();
        GroupChange::Save { name, projects }
    }

    /// The name was entered.
    fn named(&mut self, ask: FocusAsk) -> Option<FocusStep> {
        let (from, name) = match &ask {
            FocusAsk::Rename { from, name } => (Some(from.clone()), name.trim().to_owned()),
            FocusAsk::Save { name } => (None, name.trim().to_owned()),
            _ => return None,
        };
        if name.is_empty() {
            self.note = Some("a group needs a name".into());
            self.ask = Some(ask);
            return None;
        }
        let taken = self.groups.iter().find(|g| same(&g.name, &name));
        match (from, taken) {
            (Some(from), Some(other)) if !same(&other.name, &from) => {
                self.note = Some(format!("there is a group `{}` already", other.name));
                self.ask = Some(ask);
                None
            }
            (Some(from), _) => {
                self.saved = Some(name.clone());
                Some(FocusStep::Change(GroupChange::Rename {
                    name: from,
                    to: name,
                }))
            }
            (None, Some(other)) => {
                let name = other.name.clone();
                self.ask = Some(FocusAsk::Replace { name });
                None
            }
            (None, None) => Some(FocusStep::Change(self.save(name))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, name: &str, projects: &[&str]) -> FocusGroupDto {
        FocusGroupDto {
            id: id.into(),
            name: name.into(),
            projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    fn projects() -> Vec<String> {
        ["api", "cli", "web"].map(str::to_owned).to_vec()
    }

    fn dialog(focus: &Focus) -> FocusDialog {
        let groups = [group("1", "Shop", &["api", "web"]), group("2", "Gone", &[])];
        FocusDialog::new(&groups, &projects(), focus)
    }

    fn press(d: &mut FocusDialog, keys: &[&str]) -> Option<FocusStep> {
        let mut last = None;
        for k in keys {
            last = d.key(k);
        }
        last
    }

    fn ticks(d: &FocusDialog) -> Vec<&str> {
        d.items()
            .filter_map(|i| match i {
                FocusItem::Project { name, ticked: true } => Some(name),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_group_is_focused_in_place_of_the_projects() {
        let mut d = dialog(&Focus::on(vec!["cli".into()]));
        assert_eq!(ticks(&d), ["cli"]);
        let Some(FocusStep::Focus(f)) = d.key("enter") else {
            panic!("{d:?}");
        };
        assert_eq!(f.projects, ["api", "web"]);
        assert_eq!(f.name(), "Shop");
        // An empty one would mean every project.
        assert_eq!(press(&mut d, &["j", "enter"]), None);
        assert!(d.note().unwrap().contains("no projects"), "{d:?}");
        assert_eq!(d.key("esc"), Some(FocusStep::Close));
    }

    #[test]
    fn ticks_make_an_ordinary_focus_unless_they_are_the_groups() {
        let shop = Focus::group(&group("1", "Shop", &["api", "web"])).unwrap();
        let mut d = dialog(&shop);
        assert_eq!(ticks(&d), ["api", "web"]);
        assert_eq!(
            d.items().next(),
            Some(FocusItem::Group {
                group: &group("1", "Shop", &["api", "web"]),
                shown: true
            })
        );
        let same = press(&mut d, &["j", "j", "enter"]);
        assert_eq!(same, Some(FocusStep::Focus(shop.clone())));
        let mut d = dialog(&shop);
        let more = press(&mut d, &["j", "j", "j", "space", "enter"]);
        assert_eq!(more, Some(FocusStep::Focus(Focus::on(projects()))));
        // `a`, then `enter`, is every project, wherever the highlight was.
        let mut d = dialog(&shop);
        let all = press(&mut d, &["a", "enter"]);
        assert_eq!(all, Some(FocusStep::Focus(Focus::default())));
        // A click chooses a group and ticks a project.
        let mut d = dialog(&Focus::default());
        assert_eq!(d.pick(3), None);
        assert_eq!(ticks(&d), ["cli"]);
        assert_eq!(d.pick(0), Some(FocusStep::Focus(shop)));
        assert_eq!(d.pick(9), None);
    }

    #[test]
    fn ticked_projects_are_saved_as_a_group() {
        let mut d = dialog(&Focus::default());
        assert_eq!(d.key("s"), None);
        assert!(d.note().unwrap().contains("tick"), "{d:?}");
        press(&mut d, &["j", "j", "j", "space", "s"]);
        assert_eq!(d.name(), Some(""));
        assert_eq!(d.key("enter"), None);
        assert!(d.note().unwrap().contains("needs a name"));
        // Letters are the name's, not keys of the dialog.
        press(&mut d, &["M", "y", "space", "s", "q", "backspace"]);
        assert_eq!(d.name(), Some("My s"));
        assert_eq!(
            d.key("enter"),
            Some(FocusStep::Change(GroupChange::Save {
                name: "My s".into(),
                projects: vec!["cli".into()],
            }))
        );
        // Highlighted once it is there.
        let now = [group("1", "Shop", &["api"]), group("3", "My s", &["cli"])];
        d.update(&now, &projects());
        assert_eq!(d.on_group().unwrap().id, "3");
        assert_eq!(ticks(&d), ["cli"]);
    }

    #[test]
    fn an_existing_name_is_replaced_only_when_agreed() {
        let start = || {
            let mut d = dialog(&Focus::on(vec!["cli".into()]));
            press(&mut d, &["a", "j", "space", "s"]);
            d.set_name("shop");
            assert_eq!(d.key("enter"), None);
            assert_eq!(
                d.ask(),
                Some(&FocusAsk::Replace {
                    name: "Shop".into()
                })
            );
            d
        };
        let mut d = start();
        assert_eq!(d.key("n"), None);
        assert_eq!(d.ask(), None);
        assert_eq!(
            start().key("y"),
            Some(FocusStep::Change(GroupChange::Save {
                name: "Shop".into(),
                projects: vec!["cli".into()],
            }))
        );
    }

    #[test]
    fn a_group_is_renamed_and_deleted() {
        let mut d = dialog(&Focus::default());
        press(&mut d, &["r"]);
        assert_eq!(d.name(), Some("Shop"));
        d.set_name("gone");
        assert_eq!(d.key("enter"), None);
        assert!(d.note().unwrap().contains("`Gone` already"));
        // Its own name in other letters is no clash.
        d.set_name("SHOP");
        assert_eq!(
            d.key("enter"),
            Some(FocusStep::Change(GroupChange::Rename {
                name: "Shop".into(),
                to: "SHOP".into(),
            }))
        );
        press(&mut d, &["d", "esc"]);
        assert_eq!(d.ask(), None);
        assert_eq!(
            press(&mut d, &["d", "y"]),
            Some(FocusStep::Change(GroupChange::Delete {
                name: "Shop".into()
            }))
        );
        press(&mut d, &["j", "j", "d"]);
        assert!(d.note().unwrap().contains("highlight a group"));
        d.key("r");
        assert_eq!(d.ask(), None);
        // Names have an end.
        press(&mut d, &["k", "r"]);
        d.set_name(&"x".repeat(60));
        d.key("x");
        assert_eq!(d.name().unwrap().len(), 40);
    }

    #[test]
    fn the_highlight_stays_on_its_item_when_groups_come_and_go() {
        let mut d = dialog(&Focus::default());
        press(&mut d, &["j", "j", "j"]);
        d.update(&[group("9", "A", &["api"])], &projects());
        assert_eq!(d.cursor(), 2, "still cli");
        d.update(&[], &["api".to_owned()]);
        assert_eq!(d.cursor(), 0);
        d.update(&[], &[]);
        assert_eq!(press(&mut d, &["space", "j", "k"]), None);
        assert_eq!(d.items().count(), 0);
    }

    #[test]
    fn a_window_follows_its_group() {
        let mut f = Focus::group(&group("1", "Shop", &["api"])).unwrap();
        let now = |name: &str, projects: &[&str]| [group("1", name, projects)];
        assert!(!f.follow(&now("Store", &["api"])));
        assert_eq!(f.name(), "Store");
        assert!(f.follow(&now("Store", &["api", "web"])));
        assert_eq!(f.projects, ["api", "web"]);
        // Emptied or deleted: the projects stay, as an ordinary focus.
        let mut emptied = f.clone();
        assert!(!emptied.follow(&now("Store", &[])));
        assert_eq!(emptied, Focus::on(f.projects.clone()));
        assert!(!f.follow(&[]));
        assert_eq!(f.name(), "api, web");
        assert!(!f.follow(&now("Store", &["cli"])), "no longer its group");
    }
}
