//! A package made of parts, each with pages of its own.

use serde_json::Value;

use crate::protocol::{Declaration, Error, Input, ViewContext};
use crate::{Host, Package};

struct Part {
    pages: &'static [&'static str],
    functions: &'static [&'static str],
    package: Box<dyn Package>,
}

/// Several [`Package`]s in one binary, with one `package.ron`. A request goes to the part
/// that has its page or exports its function; events go to all of them.
#[derive(Default)]
pub struct Parts(Vec<Part>);

impl Parts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `package`, which has `pages` and exports `functions`.
    #[must_use]
    pub fn with(
        mut self,
        pages: &'static [&'static str],
        functions: &'static [&'static str],
        package: impl Package,
    ) -> Self {
        self.0.push(Part {
            pages,
            functions,
            package: Box::new(package),
        });
        self
    }

    fn of(&self, page: &str) -> Result<&dyn Package, Error> {
        self.0
            .iter()
            .find(|p| p.pages.contains(&page))
            .map(|p| &*p.package)
            .ok_or_else(|| Error::new("unknown_method", format!("no tab `{page}`")))
    }
}

impl Package for Parts {
    fn declare(&self, config: Value) -> Result<Declaration, Error> {
        let mut all = Declaration::default();
        for part in &self.0 {
            let d = part.package.declare(config.clone())?;
            if let Some(page) = d.tabs.keys().find(|t| !part.pages.contains(&t.as_str())) {
                return Err(Error::failed(format!("no part has the page `{page}`")));
            }
            all.protocol = d.protocol;
            all.tabs.extend(d.tabs);
            all.commands.extend(d.commands);
            for event in d.events {
                if !all.events.contains(&event) {
                    all.events.push(event);
                }
            }
        }
        Ok(all)
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        self.of(tab)?.source(host, tab)
    }

    fn summary(&self, host: &Host, tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        self.of(tab)?.summary(host, tab, rows)
    }

    fn action(
        &self,
        host: &Host,
        tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        self.of(tab)?.action(host, tab, action, rows, args, dry_run)
    }

    fn render(&self, host: &Host, view: ViewContext) -> Result<Value, Error> {
        self.of(&view.tab)?.render(host, view)
    }

    fn command(
        &self,
        host: &Host,
        command: &str,
        args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        self.of(&view.tab)?.command(host, command, args, view)
    }

    fn action_result(&self, host: &Host, view: ViewContext, result: Value) -> Result<Value, Error> {
        self.of(&view.tab)?.action_result(host, view, result)
    }

    fn input(&self, host: &Host, view: ViewContext, input: Input) -> Result<Value, Error> {
        self.of(&view.tab)?.input(host, view, input)
    }

    #[cfg(feature = "egui")]
    fn component(
        &self,
        host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        self.of(&view.tab)?.component(host, id, view, ui)
    }

    #[cfg(feature = "ratatui")]
    fn cells(
        &self,
        host: &Host,
        id: &str,
        view: &ViewContext,
        cells: &mut crate::tui::Cells<'_>,
    ) -> Result<Value, Error> {
        self.of(&view.tab)?.cells(host, id, view, cells)
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        self.0
            .iter()
            .find(|p| p.functions.contains(&function))
            .ok_or_else(|| Error::new("unknown_method", format!("no function `{function}`")))?
            .package
            .invoke(host, function, args)
    }

    fn event(&self, host: &Host, kind: &str, payload: Value) -> Result<(), Error> {
        // One part's failure is no reason to keep the event from the others.
        let all = self
            .0
            .iter()
            .map(|p| p.package.event(host, kind, payload.clone()));
        all.fold(Ok(()), Result::and)
    }
}
