//! Which pages a frontend is subscribed to, the same on every surface.
//!
//! Every page loads as soon as the client starts, the visible one first, so going to a page
//! shows its rows at once; until it was fetched it is loading, whatever the daemon still had. The daemon refreshes a page while somebody is subscribed to it,
//! and many sources ask GitHub: a page in the background is therefore let go once it has
//! loaded. Showing it subscribes again, which refreshes it behind the rows already there.

use std::collections::BTreeSet;

use vett_protocol::{ClientMsg, TabId};

#[derive(Debug, Clone, Default)]
pub struct Feeds {
    active: Option<TabId>,
    subscribed: BTreeSet<TabId>,
    loaded: BTreeSet<TabId>,
}

impl Feeds {
    /// A new connection or catalogue: loads `pages`, `active` before the others.
    pub fn restart(
        &mut self,
        active: &TabId,
        pages: impl IntoIterator<Item = TabId>,
    ) -> Vec<ClientMsg> {
        self.stop();
        self.active = Some(active.clone());
        std::iter::once(active.clone())
            .chain(pages)
            .filter(|page| self.subscribed.insert(page.clone()))
            .map(|tab| ClientMsg::Subscribe { tab })
            .collect()
    }

    /// The connection ended, and every subscription with it.
    pub fn stop(&mut self) {
        *self = Self::default();
    }

    /// `page` is now the visible one.
    pub fn show(&mut self, page: &TabId) -> Vec<ClientMsg> {
        let mut out = Vec::new();
        if let Some(old) = self.active.replace(page.clone())
            && old != *page
            && self.loaded.contains(&old)
        {
            out.extend(self.let_go(&old));
        }
        if self.subscribed.insert(page.clone()) {
            out.push(ClientMsg::Subscribe { tab: page.clone() });
        }
        out
    }

    /// `page` has data (or its error).
    pub fn has_loaded(&mut self, page: &TabId) -> Option<ClientMsg> {
        self.loaded.insert(page.clone());
        if self.active.as_ref() == Some(page) {
            return None;
        }
        self.let_go(page)
    }

    fn let_go(&mut self, page: &TabId) -> Option<ClientMsg> {
        self.subscribed
            .remove(page)
            .then(|| ClientMsg::Unsubscribe { tab: page.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(page: &str) -> ClientMsg {
        ClientMsg::Subscribe { tab: page.into() }
    }

    fn off(page: &str) -> ClientMsg {
        ClientMsg::Unsubscribe { tab: page.into() }
    }

    fn started() -> Feeds {
        let mut f = Feeds::default();
        let out = f.restart(&"b".into(), ["a", "b", "c"].map(TabId::from));
        assert_eq!(out, [on("b"), on("a"), on("c")], "the visible one first");
        f
    }

    #[test]
    fn a_background_page_is_let_go_once_loaded() {
        let mut f = started();
        assert_eq!(f.has_loaded(&"a".into()), Some(off("a")));
        assert_eq!(f.has_loaded(&"a".into()), None, "once");
        assert_eq!(f.has_loaded(&"b".into()), None, "the visible one stays");
        assert_eq!(f.show(&"a".into()), [off("b"), on("a")]);
        assert_eq!(f.show(&"a".into()), []);
    }

    #[test]
    fn leaving_a_page_that_still_loads_lets_it_finish() {
        let mut f = started();
        assert_eq!(f.show(&"c".into()), [], "it is loading already");
        assert_eq!(f.has_loaded(&"b".into()), Some(off("b")));
        assert_eq!(f.has_loaded(&"c".into()), None);
    }

    #[test]
    fn a_new_connection_starts_over() {
        let mut f = started();
        f.has_loaded(&"a".into());
        f.stop();
        assert_eq!(
            f.restart(&"a".into(), ["a", "b"].map(TabId::from)),
            [on("a"), on("b")]
        );
    }

    #[test]
    fn there_and_back_again_asks_for_nothing_twice() {
        let mut f = started();
        for page in ["a", "c", "a", "b"] {
            assert_eq!(f.show(&page.into()), [], "{page} is still loading");
        }
        for page in ["a", "b", "c"] {
            let out = f.has_loaded(&page.into());
            assert_eq!(out, (page != "b").then(|| off(page)), "{page}");
        }
        assert_eq!(f.show(&"a".into()), [off("b"), on("a")]);
        assert_eq!(f.show(&"b".into()), [off("a"), on("b")]);
    }

    #[test]
    fn a_catalogue_without_the_page_that_loads_forgets_it() {
        let mut f = started();
        let out = f.restart(&"b".into(), ["b", "c"].map(TabId::from));
        assert_eq!(out, [on("b"), on("c")]);
        assert_eq!(f.has_loaded(&"a".into()), None, "a late answer");
        assert_eq!(f.show(&"c".into()), []);
    }

    #[test]
    fn the_active_page_loads_even_when_not_listed() {
        let mut f = Feeds::default();
        assert_eq!(f.restart(&"x".into(), ["a".into()]), [on("x"), on("a")]);
        assert_eq!(Feeds::default().show(&"x".into()), [on("x")]);
    }
}
