//! Line icons drawn with the painter: no icon font, crisp at any scale. Each icon fills a
//! square `rect` with a `stroke` (about 1.5 px reads best at 16–20 px).

use std::f32::consts::{PI, TAU};

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Dashboard,
    PullRequest,
    Review,
    Tasks,
    Build,
    Worktree,
    Milestone,
    Settings,
    Tab,
    Search,
    Bug,
    Folder,
    Collapse,
    Expand,
    Dot,
    Plus,
    Comment,
    Play,
    Terminal,
    Edit,
    Close,
    Back,
    ArrowUp,
    ArrowDown,
    Refresh,
    External,
    Tag,
    User,
    Check,
    Chevron,
    Keyboard,
    Workflow,
}

impl Icon {
    /// The icon for a tab, from its id (`prs`, `review_runs`, ...).
    pub fn for_tab(id: &str) -> Icon {
        let id = id.to_ascii_lowercase();
        let has = |k: &str| id.contains(k);
        if has("dash") || has("home") {
            Icon::Dashboard
        } else if has("pr") || has("pull") {
            Icon::PullRequest
        } else if has("review") {
            Icon::Review
        } else if has("task") {
            Icon::Tasks
        } else if has("build") || has("ci") {
            Icon::Build
        } else if has("worktree") || has("branch") {
            Icon::Worktree
        } else if has("milestone") {
            Icon::Milestone
        } else if has("setting") || has("config") {
            Icon::Settings
        } else {
            Icon::Tab
        }
    }
}

/// Paints `icon` into `rect` (made square around its centre).
#[allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::cast_precision_loss
)]
pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let r = Rect::from_center_size(rect.center(), Vec2::splat(s));
    let k = s / 16.0; // design grid: 16 units
    let at = |x: f32, y: f32| pos2(r.left() + x * k, r.top() + y * k);
    let st = Stroke::new((1.5 * k).max(1.2), color);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    let circle = |x: f32, y: f32, rad: f32| {
        p.circle_stroke(at(x, y), rad * k, st);
    };
    let dot = |x: f32, y: f32, rad: f32| {
        p.circle_filled(at(x, y), rad * k, color);
    };
    let rrect = |x0: f32, y0: f32, x1: f32, y1: f32, rad: f32| {
        p.rect_stroke(
            Rect::from_min_max(at(x0, y0), at(x1, y1)),
            rad * k,
            st,
            eframe::egui::StrokeKind::Middle,
        );
    };
    match icon {
        Icon::Dashboard => {
            rrect(2.0, 2.0, 7.0, 8.0, 1.5);
            rrect(9.0, 2.0, 14.0, 5.5, 1.5);
            rrect(2.0, 10.0, 7.0, 14.0, 1.5);
            rrect(9.0, 7.5, 14.0, 14.0, 1.5);
        }
        Icon::PullRequest => {
            circle(4.0, 3.5, 1.8);
            circle(4.0, 12.5, 1.8);
            circle(12.0, 12.5, 1.8);
            line(&[(4.0, 5.3), (4.0, 10.7)]);
            line(&[(12.0, 10.7), (12.0, 6.5), (11.0, 4.5), (7.5, 4.5)]);
            line(&[(9.3, 2.7), (7.5, 4.5), (9.3, 6.3)]);
        }
        Icon::Review => {
            // An eye.
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let t = i as f32 / 24.0 * PI;
                    at(8.0 - 6.5 * t.cos(), 8.0 - 4.2 * t.sin())
                })
                .chain((0..=24).map(|i| {
                    let t = i as f32 / 24.0 * PI;
                    at(8.0 + 6.5 * t.cos(), 8.0 + 4.2 * t.sin())
                }))
                .collect();
            p.add(Shape::closed_line(pts, st));
            circle(8.0, 8.0, 2.0);
            dot(8.0, 8.0, 0.8);
        }
        Icon::Tasks => {
            line(&[(2.0, 4.0), (3.3, 5.3), (5.5, 2.8)]);
            line(&[(2.0, 10.5), (3.3, 11.8), (5.5, 9.3)]);
            line(&[(8.0, 4.2), (14.0, 4.2)]);
            line(&[(8.0, 10.7), (14.0, 10.7)]);
        }
        Icon::Build => {
            // A box: isometric cube.
            line(&[
                (8.0, 1.8),
                (13.8, 5.0),
                (13.8, 11.0),
                (8.0, 14.2),
                (2.2, 11.0),
                (2.2, 5.0),
                (8.0, 1.8),
            ]);
            line(&[(2.2, 5.0), (8.0, 8.2), (13.8, 5.0)]);
            line(&[(8.0, 8.2), (8.0, 14.2)]);
        }
        Icon::Worktree => {
            circle(4.0, 3.5, 1.8);
            circle(4.0, 12.5, 1.8);
            circle(12.0, 5.5, 1.8);
            line(&[(4.0, 5.3), (4.0, 10.7)]);
            line(&[(12.0, 7.3), (12.0, 8.0), (10.5, 9.5), (5.5, 10.8)]);
        }
        Icon::Milestone => {
            line(&[(3.5, 14.5), (3.5, 1.8)]);
            line(&[
                (3.5, 2.5),
                (12.5, 2.5),
                (10.5, 5.5),
                (12.5, 8.5),
                (3.5, 8.5),
            ]);
        }
        Icon::Settings => {
            // A gear: eight teeth around a ring.
            let c = at(8.0, 8.0);
            let n = 8;
            let pts: Vec<Pos2> = (0..n * 4)
                .map(|i| {
                    let a = (i as f32 + 0.5) / (n * 4) as f32 * TAU;
                    let rad = if (i / 2) % 2 == 0 { 6.4 } else { 4.9 };
                    c + vec2(a.cos(), a.sin()) * rad * k
                })
                .collect();
            p.add(Shape::closed_line(pts, st));
            circle(8.0, 8.0, 2.1);
        }
        Icon::Tab => {
            rrect(2.0, 3.0, 14.0, 13.0, 2.0);
            line(&[(2.0, 6.5), (14.0, 6.5)]);
        }
        Icon::Search => {
            circle(7.0, 7.0, 4.3);
            line(&[(10.2, 10.2), (14.0, 14.0)]);
        }
        Icon::Bug => {
            // Diagnostics: a triangle with a mark.
            line(&[(8.0, 2.0), (14.5, 13.5), (1.5, 13.5), (8.0, 2.0)]);
            line(&[(8.0, 6.3), (8.0, 9.6)]);
            dot(8.0, 11.6, 0.9);
        }
        Icon::Keyboard => {
            line(&[
                (1.5, 4.0),
                (14.5, 4.0),
                (14.5, 12.0),
                (1.5, 12.0),
                (1.5, 4.0),
            ]);
            for x in [4.5, 8.0, 11.5] {
                dot(x, 6.8, 0.8);
            }
            line(&[(5.0, 9.7), (11.0, 9.7)]);
        }
        Icon::Folder => {
            line(&[
                (1.8, 4.0),
                (1.8, 13.0),
                (14.2, 13.0),
                (14.2, 5.5),
                (8.0, 5.5),
                (6.5, 3.0),
                (1.8, 3.0),
                (1.8, 4.0),
            ]);
        }
        Icon::Collapse => {
            rrect(2.0, 2.5, 14.0, 13.5, 2.0);
            line(&[(6.0, 2.5), (6.0, 13.5)]);
            line(&[(11.0, 6.0), (9.0, 8.0), (11.0, 10.0)]);
        }
        Icon::Expand => {
            rrect(2.0, 2.5, 14.0, 13.5, 2.0);
            line(&[(6.0, 2.5), (6.0, 13.5)]);
            line(&[(9.0, 6.0), (11.0, 8.0), (9.0, 10.0)]);
        }
        Icon::Plus => {
            line(&[(8.0, 2.5), (8.0, 13.5)]);
            line(&[(2.5, 8.0), (13.5, 8.0)]);
        }
        Icon::Comment => {
            line(&[
                (2.0, 3.5),
                (14.0, 3.5),
                (14.0, 11.0),
                (7.0, 11.0),
                (4.0, 14.0),
                (4.0, 11.0),
                (2.0, 11.0),
                (2.0, 3.5),
            ]);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(4.5, 2.5), at(13.0, 8.0), at(4.5, 13.5)],
                Color32::TRANSPARENT,
                st,
            ));
        }
        Icon::Terminal => {
            rrect(1.5, 2.5, 14.5, 13.5, 2.0);
            line(&[(4.5, 6.0), (7.0, 8.0), (4.5, 10.0)]);
            line(&[(8.5, 10.5), (11.5, 10.5)]);
        }
        Icon::Edit => {
            line(&[
                (3.0, 13.0),
                (3.5, 10.0),
                (11.0, 2.5),
                (13.5, 5.0),
                (6.0, 12.5),
                (3.0, 13.0),
            ]);
            line(&[(9.5, 4.0), (12.0, 6.5)]);
        }
        Icon::Close => {
            line(&[(3.5, 3.5), (12.5, 12.5)]);
            line(&[(12.5, 3.5), (3.5, 12.5)]);
        }
        Icon::Back => {
            line(&[(13.5, 8.0), (2.5, 8.0)]);
            line(&[(7.0, 3.5), (2.5, 8.0), (7.0, 12.5)]);
        }
        Icon::ArrowUp => {
            line(&[(8.0, 13.5), (8.0, 2.5)]);
            line(&[(3.5, 7.0), (8.0, 2.5), (12.5, 7.0)]);
        }
        Icon::ArrowDown => {
            line(&[(8.0, 2.5), (8.0, 13.5)]);
            line(&[(3.5, 9.0), (8.0, 13.5), (12.5, 9.0)]);
        }
        Icon::Refresh => {
            let c = at(8.0, 8.0);
            let pts: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = 0.4 + (TAU - 1.2) * i as f32 / 20.0;
                    c + vec2(a.cos(), a.sin()) * 5.5 * k
                })
                .collect();
            p.add(Shape::line(pts, st));
            line(&[(13.5, 2.5), (13.5, 6.0), (10.0, 6.0)]);
        }
        Icon::External => {
            line(&[
                (7.0, 3.0),
                (3.0, 3.0),
                (3.0, 13.0),
                (13.0, 13.0),
                (13.0, 9.0),
            ]);
            line(&[(9.0, 2.5), (13.5, 2.5), (13.5, 7.0)]);
            line(&[(13.5, 2.5), (7.5, 8.5)]);
        }
        Icon::Tag => {
            line(&[
                (2.0, 2.0),
                (8.0, 2.0),
                (14.0, 8.0),
                (8.0, 14.0),
                (2.0, 8.0),
                (2.0, 2.0),
            ]);
            dot(5.3, 5.3, 1.1);
        }
        Icon::User => {
            circle(8.0, 5.5, 3.0);
            line(&[
                (2.5, 14.0),
                (3.5, 11.0),
                (6.0, 9.8),
                (10.0, 9.8),
                (12.5, 11.0),
                (13.5, 14.0),
            ]);
        }
        Icon::Chevron => {
            line(&[(3.5, 6.0), (8.0, 10.5), (12.5, 6.0)]);
        }
        Icon::Check => {
            line(&[(2.5, 8.5), (6.0, 12.0), (13.5, 4.0)]);
        }
        Icon::Workflow => {
            // One step, then two side by side.
            rrect(1.5, 5.5, 6.0, 10.5, 1.2);
            rrect(10.0, 1.5, 14.5, 6.0, 1.2);
            rrect(10.0, 10.0, 14.5, 14.5, 1.2);
            line(&[(6.0, 8.0), (8.0, 8.0), (8.0, 3.8), (10.0, 3.8)]);
            line(&[(8.0, 8.0), (8.0, 12.2), (10.0, 12.2)]);
        }
        Icon::Dot => {
            dot(8.0, 8.0, 3.0);
        }
    }
}

/// An indeterminate spinner: an arc that turns. Ask for repaints while it shows.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn spinner(p: &Painter, center: Pos2, radius: f32, color: Color32, time: f64) {
    let start = (time * 4.0) as f32 % TAU;
    let sweep = 1.6 + 0.9 * ((time * 2.0) as f32).sin();
    let pts: Vec<Pos2> = (0..=28)
        .map(|i| {
            let a = start + sweep * i as f32 / 28.0;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    p.circle_stroke(center, radius, Stroke::new(2.0, color.gamma_multiply(0.15)));
    p.add(Shape::line(pts, Stroke::new(2.0, color)));
}
