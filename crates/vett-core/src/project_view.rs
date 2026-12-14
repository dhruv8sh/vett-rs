use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::forge::{ItemState, LinkedPr};
use crate::project::RepoSlug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewLayout {
    Table,
    Board,
    Roadmap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortField {
    pub field: String,
    pub direction: SortDirection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub number: u64,
    pub name: String,
    pub layout: ViewLayout,
    pub filter: Option<String>,
    pub sort: Vec<SortField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Iteration {
    pub id: String,
    pub title: String,
    pub start: jiff::civil::Date,
    pub days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FieldKind {
    Text,
    Number,
    Date,
    SingleSelect {
        options: Vec<String>,
    },
    /// `iterations` holds active and completed iterations, any order.
    Iteration {
        iterations: Vec<Iteration>,
    },
    /// Built-in fields (Title, Assignees, Labels, …): handled by name, not by value.
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub kind: FieldKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum FieldValue {
    Text(String),
    Number(f64),
    Date(jiff::civil::Date),
    /// (option name, GitHub colour name such as `GRAY`, may be empty)
    SingleSelect {
        name: String,
        color: String,
    },
    /// Iteration title and id.
    Iteration {
        title: String,
        id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    Issue,
    Pr,
    Draft,
}

/// One item of a project, with everything filters and the items table need.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub kind: ContentKind,
    /// `None` for drafts.
    pub repo: Option<RepoSlug>,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ItemState,
    /// `completed`, `not_planned`, `reopened`, lowercase; empty when none.
    pub state_reason: String,
    pub issue_type: Option<String>,
    /// `owner/repo#N`
    pub parent: Option<String>,
    /// Issues only: the open issues of the same repository blocking it.
    #[serde(default)]
    pub blocked_by: Vec<u64>,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub author: String,
    pub milestone: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub is_draft_pr: bool,
    pub linked_prs: Vec<LinkedPr>,
    /// Field name → value, custom and Status/Priority alike. Empty fields are absent.
    pub fields: std::collections::BTreeMap<String, FieldValue>,
}

/// A project: its fields and items in the project's own order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSnapshot {
    pub number: u64,
    pub title: String,
    pub fields: Vec<FieldDef>,
    pub entries: Vec<ProjectEntry>,
}

/// A table row of a view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewItem {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ItemState,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    /// First assignee with `+N` for more, else the author.
    pub who: String,
    pub status: Option<crate::forge::BoardStatus>,
    pub priority: Option<crate::forge::BoardStatus>,
    pub linked_prs: Vec<u64>,
    /// The sub-issue parent, when in the same repository.
    pub parent: Option<u64>,
    /// The open issues of the same repository blocking it.
    pub blocked_by: Vec<u64>,
}

impl FieldDef {
    pub fn is_named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
}

impl ProjectEntry {
    /// The value of field `name`, case-insensitively.
    pub fn field(&self, name: &str) -> Option<&FieldValue> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::ItemState;
    #[test]
    fn field_lookup_ignores_case() {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "Priority".into(),
            FieldValue::SingleSelect {
                name: "P1".into(),
                color: "RED".into(),
            },
        );
        let e = ProjectEntry {
            kind: ContentKind::Issue,
            repo: None,
            number: 1,
            title: "t".into(),
            url: String::new(),
            state: ItemState::Open,
            state_reason: String::new(),
            issue_type: None,
            parent: None,
            blocked_by: Vec::new(),
            labels: vec![],
            assignees: vec![],
            author: "a".into(),
            milestone: None,
            created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            closed_at: None,
            is_draft_pr: false,
            linked_prs: vec![],
            fields,
        };
        assert!(
            matches!(e.field("priority"), Some(FieldValue::SingleSelect { name, .. }) if name == "P1")
        );
        assert!(e.field("status").is_none());
    }
}
