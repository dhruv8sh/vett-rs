//! Shows a component its package draws: paints the last picture and passes on the pointer and
//! keyboard. Nothing here waits for the package.

use eframe::egui::epaint::{EllipseShape, Mesh, PathShape, PathStroke, RectShape, TextShape};
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, Event, EventFilter, FontId, PointerButton, Pos2, Rect,
    RichText, Sense, Shape as Egui, Stroke, StrokeKind, Ui, vec2,
};
use vett_api::drawing::{Drawing, Face, Paint, Picture, Shape, Side};
use vett_api::{FrameEvent, Mods, Size};
use vett_view::{Components, Place};

use crate::theme;

/// The height of a component where the space has none of its own (inside a scroll).
const HEIGHT: f32 = 240.0;
/// Points a wheel that counts lines turns by, as in egui.
const LINE: f32 = 40.0;

fn mods(m: egui::Modifiers) -> Mods {
    Mods {
        shift: m.shift,
        ctrl: m.ctrl,
        alt: m.alt,
        mac_cmd: m.mac_cmd,
        command: m.command,
    }
}

/// What the app remembers of a component between its own frames.
#[derive(Debug, Clone, Copy, Default)]
struct Pointer {
    /// It is over the component, or was pressed there and is still down.
    over: bool,
    down: bool,
    /// The component was pressed, and may want the keyboard for it.
    pressed: bool,
}

/// The pointer and keyboard events of this frame that are the component's.
fn events(ui: &Ui, rect: Rect, hovered: bool, focused: bool, p: &mut Pointer) -> Vec<FrameEvent> {
    let at = |to: Pos2| (to.x - rect.min.x, to.y - rect.min.y);
    let mut out = Vec::new();
    if !hovered && !p.down && std::mem::take(&mut p.over) {
        out.push(FrameEvent::Leave);
    }
    let all = ui.input(|i| i.events.clone());
    for e in all {
        match e {
            Event::PointerMoved(to) if hovered || p.down => {
                p.over = true;
                let (x, y) = at(to);
                out.push(FrameEvent::Move { x, y });
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } if (pressed && hovered) || (!pressed && p.down) => {
                p.down = pressed;
                p.pressed |= pressed;
                let (x, y) = at(pos);
                out.push(FrameEvent::Button {
                    x,
                    y,
                    button: match button {
                        PointerButton::Primary => 1,
                        PointerButton::Secondary => 2,
                        _ => 3,
                    },
                    down: pressed,
                    mods: mods(modifiers),
                });
            }
            Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if hovered => {
                let by = match unit {
                    egui::MouseWheelUnit::Point => 1.0,
                    egui::MouseWheelUnit::Line => LINE,
                    egui::MouseWheelUnit::Page => rect.height(),
                };
                out.push(FrameEvent::Wheel {
                    dx: delta.x * by,
                    dy: delta.y * by,
                    mods: mods(modifiers),
                });
            }
            Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } if focused => out.push(FrameEvent::Key {
                key: key.name().to_owned(),
                down: pressed,
                repeat,
                mods: mods(modifiers),
            }),
            Event::Text(text) if focused => out.push(FrameEvent::Text { text }),
            Event::Paste(text) if focused => out.push(FrameEvent::Paste { text }),
            Event::Copy if focused => out.push(FrameEvent::Copy),
            Event::Cut if focused => out.push(FrameEvent::Cut),
            _ => {}
        }
    }
    out
}

/// Component `id` of the page `tab`, in the space there is. A finger's drag on it (`touch`) is
/// for the page, to scroll or to pull.
pub fn component(
    ui: &mut Ui,
    components: &Components,
    (tab, id): (&str, &str),
    height: Option<f32>,
    touch: bool,
) {
    let free = ui.available_size();
    let height = height.unwrap_or(if free.y.is_finite() && free.y >= 40.0 {
        free.y
    } else {
        HEIGHT
    });
    let (rect, _) = ui.allocate_exact_size(vec2(free.x.max(40.0), height), Sense::hover());
    let me = egui::Id::unique(("component", tab, id));
    let sense = if touch {
        Sense::click()
    } else {
        Sense::click_and_drag()
    };
    let response = ui.interact(rect, me, sense);
    let mut pointer: Pointer = ui.data(|d| d.get_temp(me)).unwrap_or_default();
    let focused = response.has_focus();
    let events = events(ui, rect, response.contains_pointer(), focused, &mut pointer);
    let shown = components.show(
        tab,
        id,
        Place {
            size: Size {
                width: rect.width(),
                height: rect.height(),
            },
            scale: ui.ctx().pixels_per_point(),
            focused,
        },
    );
    for e in events {
        components.send(tab, id, e);
    }
    if shown.wants_keys && std::mem::take(&mut pointer.pressed) {
        response.request_focus();
    } else if focused && !shown.wants_keys && !pointer.pressed {
        response.surrender_focus();
    }
    if focused {
        // `esc` stays the way out.
        let filter = EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: false,
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(me, filter));
    }
    ui.data_mut(|d| d.insert_temp(me, pointer));
    if response.contains_pointer()
        && let Some(icon) = cursor(&shown.cursor)
    {
        ui.ctx().set_cursor_icon(icon);
    }
    if let Some(why) = &shown.error {
        ui.put(
            rect,
            egui::Label::new(RichText::new(why).small().color(theme::red())).wrap(),
        );
    } else if let Some(Picture::Shapes(d)) = shown.picture.as_deref() {
        paint(&ui.painter_at(rect), rect, d);
    }
}

fn cursor(name: &str) -> Option<CursorIcon> {
    Some(match name {
        "hand" => CursorIcon::PointingHand,
        "text" => CursorIcon::Text,
        "grab" => CursorIcon::Grab,
        "grabbing" => CursorIcon::Grabbing,
        "resize_x" => CursorIcon::ResizeHorizontal,
        "resize_y" => CursorIcon::ResizeVertical,
        "not_allowed" => CursorIcon::NotAllowed,
        "wait" => CursorIcon::Wait,
        _ => return None,
    })
}

fn side(s: Side) -> StrokeKind {
    match s {
        Side::Inside => StrokeKind::Inside,
        Side::Middle => StrokeKind::Middle,
        Side::Outside => StrokeKind::Outside,
    }
}

/// Paints `d` with its top left at that of `rect`, and nothing outside.
pub fn paint(painter: &egui::Painter, rect: Rect, d: &Drawing) {
    let colors: Vec<Color32> = d.colors.iter().map(|c| theme::drawn(c)).collect();
    let color = |p: Paint| match p.checked_sub(1) {
        Some(i) => colors.get(i as usize).copied().unwrap_or_default(),
        None => Color32::TRANSPARENT,
    };
    let at = |x: f32, y: f32| rect.min + vec2(x, y);
    let mut painter = painter.clone();
    for shape in &d.shapes {
        let shape: Egui = match shape {
            Shape::Clip(c) => {
                let area = Rect::from_min_size(at(c.x, c.y), vec2(c.w, c.h));
                painter.set_clip_rect(area.intersect(rect));
                continue;
            }
            Shape::Rect(r) => {
                let [nw, ne, sw, se] = r.radius;
                let area = Rect::from_min_size(at(r.x, r.y), vec2(r.w.max(0.0), r.h.max(0.0)));
                let mut out = RectShape::new(
                    area,
                    CornerRadius { nw, ne, sw, se },
                    color(r.fill),
                    Stroke::new(r.width.max(0.0), color(r.stroke)),
                    side(r.side),
                );
                (out.blur_width, out.angle) = (r.blur.max(0.0), r.angle);
                out.into()
            }
            Shape::Ellipse(e) => EllipseShape {
                center: at(e.x, e.y),
                radius: vec2(e.rx.max(0.0), e.ry.max(0.0)),
                fill: color(e.fill),
                stroke: Stroke::new(e.width.max(0.0), color(e.stroke)),
                angle: e.angle,
            }
            .into(),
            Shape::Path(p) => {
                let mut stroke = PathStroke::new(p.width.max(0.0), color(p.stroke));
                stroke.kind = side(p.side);
                PathShape {
                    points: p.points.iter().map(|(x, y)| at(*x, *y)).collect(),
                    closed: p.closed,
                    fill: color(p.fill),
                    stroke,
                }
                .into()
            }
            Shape::Mesh(m) => {
                let mut out = Mesh::default();
                for (x, y, c) in &m.vertices {
                    out.colored_vertex(at(*x, *y), color(*c));
                }
                out.indices.clone_from(&m.indices);
                Egui::mesh(out)
            }
            Shape::Text(t) => {
                let font = match t.face {
                    Face::Sans => theme::ui_font(t.size),
                    Face::Bold => FontId::new(t.size, theme::bold()),
                    Face::Mono => FontId::monospace(t.size),
                };
                let color = color(t.color);
                let format = TextFormat {
                    font_id: font,
                    color,
                    italics: t.italic,
                    ..TextFormat::default()
                };
                let mut job = LayoutJob::single_section(t.text.clone(), format);
                job.wrap.max_width = f32::INFINITY;
                let mut out = TextShape::new(at(t.x, t.y), painter.layout_job(job), color);
                out.angle = t.angle;
                out.into()
            }
        };
        painter.add(shape);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
    use vett_api::{ErrorBody, ErrorCode, Surface, ViewContext};
    use vett_sdk::protocol::{Declaration, Error};
    use vett_sdk::testing::Local;
    use vett_sdk::{Host, Package};
    use vett_view::ViewEvent;

    use super::*;

    struct Toy(std::sync::Mutex<String>);

    impl Package for Toy {
        fn declare(&self, _: Value) -> Result<Declaration, Error> {
            Ok(Declaration::default())
        }

        fn component(
            &self,
            _: &Host,
            id: &str,
            _: &ViewContext,
            ui: &mut Ui,
        ) -> Result<Value, Error> {
            match id {
                "form" => {
                    let mut text = self.0.lock().unwrap();
                    ui.text_edit_singleline(&mut *text);
                    if ui.button("Go").clicked() {
                        return Ok(json!({ "notify": *text }));
                    }
                }
                "keys" => {
                    let pressed = ui.input(|i| i.key_pressed(egui::Key::J));
                    if pressed {
                        return Ok(json!({ "notify": "down" }));
                    }
                }
                "shapes" => {
                    let p = ui.painter();
                    let line = Stroke::new(2.0, Color32::RED);
                    p.rect(
                        Rect::from_min_size(pos(10.0, 10.0), vec2(20.0, 10.0)),
                        3.0,
                        vett_sdk::gui::style::DARK.accent,
                        line,
                        StrokeKind::Outside,
                    );
                    p.circle_filled(pos(50.0, 50.0), 5.0, Color32::BLUE);
                    p.line_segment([pos(0.0, 0.0), pos(9.0, 9.0)], line);
                    let far = Rect::from_min_size(pos(0.0, 0.0), vec2(30.0, 30.0));
                    p.with_clip_rect(far)
                        .circle_filled(pos(5.0, 5.0), 2.0, Color32::RED);
                }
                _ => return Err(Error::failed("it broke")),
            }
            Ok(Value::Null)
        }
    }

    fn pos(x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y)
    }

    struct Window {
        ctx: egui::Context,
        components: Components,
        changes: UnboundedReceiver<()>,
        events: UnboundedReceiver<ViewEvent>,
        id: &'static str,
        time: f64,
    }

    /// Where the component is in the window.
    const AT: (f32, f32) = (100.0, 40.0);

    impl Window {
        fn new(id: &'static str) -> Self {
            let toy = Arc::new(Local::new(Toy(std::sync::Mutex::default())));
            let ask: vett_view::Ask = Arc::new(move |req| {
                let toy = toy.clone();
                Box::pin(async move {
                    let failed = |e: Error| ErrorBody::new(ErrorCode::Invalid, e.message);
                    toy.frame(req).map_err(failed)
                })
            });
            let (tx, events) = unbounded_channel();
            let components = Components::new(Surface::Gui, tx, ask);
            let size = Size {
                width: 400.0,
                height: 300.0,
            };
            let view = ViewContext {
                tab: "page".into(),
                surface: Surface::Gui,
                size,
                model: json!({}),
                state: json!({}),
            };
            components.page("page", "1", &view, Arc::new(|_, out| out));
            let (tx, changes) = unbounded_channel();
            components.on_change(move || {
                let _ = tx.send(());
            });
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            Self {
                ctx,
                components,
                changes,
                events,
                id,
                time: 0.0,
            }
        }

        fn draw(&mut self, events: Vec<Event>) -> Vec<Egui> {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut o = self.ctx.run_ui(input, |ui| {
                let space = Rect::from_min_size(pos(AT.0, AT.1), vec2(200.0, 100.0));
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(space));
                component(&mut ui, &self.components, ("page", self.id), None, false);
            });
            o.textures_delta.clear();
            o.shapes.into_iter().map(|s| s.shape).collect()
        }

        /// Draws until the package answered all there is.
        async fn settle(&mut self, events: Vec<Event>) -> Vec<Egui> {
            self.draw(events);
            let wait = Duration::from_millis(60);
            while tokio::time::timeout(wait, self.changes.recv())
                .await
                .is_ok()
            {
                self.draw(Vec::new());
            }
            self.draw(Vec::new())
        }
    }

    fn texts(shapes: &[Egui]) -> Vec<(String, Pos2)> {
        let texts = shapes.iter().filter_map(|s| match s {
            Egui::Text(t) => Some((t.galley.text().to_owned(), t.pos)),
            _ => None,
        });
        texts.collect()
    }

    fn click(at: Pos2) -> Vec<Event> {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![Event::PointerMoved(at), button(true), button(false)]
    }

    #[tokio::test]
    async fn a_component_is_painted_in_its_place_and_pressed() {
        let mut w = Window::new("form");
        assert!(texts(&w.draw(Vec::new())).is_empty(), "nobody waits");
        let shapes = w.settle(Vec::new()).await;
        let go = texts(&shapes).into_iter().find(|t| t.0 == "Go").unwrap().1;
        assert!(go.x > AT.0 && go.y > AT.1, "{go:?}");
        // Typing goes to the field once it was pressed.
        w.settle(vec![Event::Text("no".into())]).await;
        w.settle(click(pos(AT.0 + 30.0, AT.1 + 12.0))).await;
        assert!(w.ctx.memory(|m| m.focused().is_some()));
        let shapes = w.settle(vec![Event::Text("hi".into())]).await;
        assert!(
            texts(&shapes).iter().any(|t| t.0 == "hi"),
            "{:?}",
            texts(&shapes)
        );
        w.settle(click(go + vec2(3.0, 3.0))).await;
        match w.events.recv().await.unwrap() {
            ViewEvent::Effects { out, .. } => assert_eq!(out, json!({ "notify": "hi" })),
            other => panic!("{other:?}"),
        }
        // The button took the keyboard from the field, so the page has it again.
        assert!(w.ctx.memory(|m| m.focused().is_none()));
        // Beside the component is not on it.
        w.settle(click(pos(20.0, 20.0))).await;
        assert!(w.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn shapes_come_out_as_the_package_drew_them() {
        let mut w = Window::new("shapes");
        let shapes = w.settle(Vec::new()).await;
        let rect = shapes.iter().find_map(|s| match s {
            Egui::Rect(r) => Some(r.clone()),
            _ => None,
        });
        let rect = rect.expect("a rectangle");
        assert_eq!(rect.rect.min, pos(AT.0 + 10.0, AT.1 + 10.0));
        assert_eq!(rect.stroke, Stroke::new(2.0, Color32::RED));
        assert_eq!(rect.stroke_kind, StrokeKind::Outside);
        // A palette colour is the person's, not the package's.
        assert_eq!(rect.fill, theme::accent());
        let round = shapes.iter().filter(|s| matches!(s, Egui::Ellipse(_)));
        assert_eq!(round.count(), 2);
        assert!(
            shapes
                .iter()
                .any(|s| matches!(s, Egui::Path(p) if p.points.len() == 2))
        );
    }

    #[tokio::test]
    async fn an_error_shows_in_the_components_place() {
        let mut w = Window::new("broken");
        let shapes = w.settle(Vec::new()).await;
        let all = texts(&shapes);
        assert_eq!(all[0].0, "it broke");
        assert!(all[0].1.x >= AT.0 && all[0].1.y >= AT.1);
    }

    #[tokio::test]
    async fn a_listed_key_goes_to_the_component_and_others_to_the_page() {
        let mut w = Window::new("keys");
        w.settle(Vec::new()).await;
        let view = vett_view::testing::Fake::new(|_| {
            Ok(json!({ "type": "component", "id": "keys", "keys": ["j"] }))
        });
        let mut s = super::super::tests::shell_showing("page", view).await;
        s.set_components(w.components.clone());
        s.frame().await;
        s.command(super::super::shell::Command::Key("k".into()))
            .await;
        w.settle(Vec::new()).await;
        assert!(w.events.try_recv().is_err());
        s.command(super::super::shell::Command::Key("j".into()))
            .await;
        w.settle(Vec::new()).await;
        match w.events.try_recv().unwrap() {
            ViewEvent::Effects { out, .. } => assert_eq!(out, json!({ "notify": "down" })),
            other => panic!("{other:?}"),
        }
    }
}
