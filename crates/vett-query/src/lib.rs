//! The list query language of vett tabs.
//!
//! `is:open author:alice -label:wip cost:>1.5 updated:>7d sort:updated-desc fix login`, with
//! `OR` between clauses. A tab model declares a [`Schema`] (its fields and their types); a
//! query is parsed once ([`Query::parse`], which never fails), compiled against the schema
//! ([`Plan::compile`], which reports every [`Problem`] with its span and a suggestion), and
//! run over rows ([`Plan::apply`]). Every surface (TUI, GUI, Luau, CLI) uses this crate, so
//! a query means the same thing everywhere.
//!
//! Editing helpers ([`edit::toggle`], [`edit::set`]) change a query's text the way filter
//! chips and sort menus need, keeping the rest of the text as the user typed it.

pub mod edit;
mod eval;
mod schema;
mod syntax;

pub use eval::{Plan, Problem};
pub use schema::{Field, FieldKind, Schema};
pub use syntax::{CmpOp, Query, Sort, Term, TermKind, Test, Token, tokens};

/// Parses and compiles `text` in one step.
pub fn compile(schema: &Schema, text: &str, now: jiff::Timestamp) -> Plan {
    Plan::compile(schema, &Query::parse(text), now)
}
