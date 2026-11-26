//! Reviews: a placeholder until the review requests / runs / draft editor view lands.

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};

use crate::app::App;
use crate::effect::Effect;
use crate::msg::Resource;
use crate::widgets::Nav;

pub const SHOWN: &[Resource] = &[Resource::Reviews];
pub const KEYS: &[(&str, &str)] = &[];

#[derive(Debug, Default)]
pub struct ReviewsState {}

pub fn on_key(_app: &mut App, _key: KeyEvent) -> Option<Vec<Effect>> {
    None
}

pub fn nav(_app: &mut App, _nav: Nav) {}

/// Called for every loaded resource (not only [`SHOWN`] ones).
pub fn on_loaded(_app: &mut App, _resource: Resource) {}

pub fn on_resumed(_app: &mut App, _tag: &str) -> Vec<Effect> {
    Vec::new()
}

pub fn on_edited(_app: &mut App, _tag: &str, _text: String) -> Vec<Effect> {
    Vec::new()
}

pub fn draw(_app: &App, frame: &mut Frame, area: Rect) {
    let text = vec![
        Line::from("Reviews".bold()),
        Line::from("Review requests and agent review runs will appear here.".dim()),
    ];
    frame.render_widget(
        Paragraph::new(text).block(Block::bordered().title(" Reviews ")),
        area,
    );
}

#[cfg(test)]
mod tests {
    use crate::app::update;
    use crate::testutil::*;

    #[test]
    fn renders_the_placeholder() {
        let mut app = app();
        update(&mut app, key('2'));
        assert!(render(&app, 80, 12).contains("Reviews"));
    }
}
