mod eval;
mod parse;
mod sort;
mod value;
pub use parse::{Term, parse_term, tokenize};
pub use sort::sort_entries;
pub use value::{Bound, Cmp, iteration_ids, parse_date, parse_number, text_matches};

use crate::project_view::FieldDef;

pub struct EvalCtx<'a> {
    pub today: jiff::civil::Date,
    pub me: &'a str,
    pub fields: &'a [FieldDef],
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    terms: Vec<Term>,
    pub skipped: Vec<String>,
}
