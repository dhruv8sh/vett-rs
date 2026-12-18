//! Resolved tabs (built-ins + custom user tabs) and shared custom-tab query/rule filtering.

pub(crate) mod chord;
mod state;
pub(crate) mod view_state;

mod form;
mod form_ui;
mod persist;
mod presets;
mod resolve;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_isolation;

pub(crate) use state::tab_query_picker_key;

pub use form::{
    SaveTabForm, TabScope, click_save_tab_option, open_tab_query_picker_for_form,
    open_tab_repo_picker, save_tab_button_click, save_tab_form_key, tab_repo_picker_key,
};
pub use form_ui::render_save_tab_form;
pub use persist::persist_tab_config;
pub use presets::{build_picker_query, current_view_count, query_presets, strip_preset_tokens};
pub use resolve::{
    ResolvedTab, count_text, filter_for_list, filter_with_tab, from_view, resolve_tabs,
    tab_match_count, tab_rule_counts, to_view, view_title,
};
pub use state::SavedViewState;
