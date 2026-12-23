//! Components drawn by a package, asked for as vett does: over a pair of streams.
#![cfg(all(feature = "egui", feature = "ratatui"))]

use std::io::{BufReader, PipeReader, PipeWriter, pipe};
use std::sync::Mutex;

use serde_json::{Value, json};
use vett_sdk::drawing::{Picture, Shape};
use vett_sdk::protocol::{
    Call, Declaration, Error, FrameEvent, FrameReply, FrameRequest, Message, Mods, Outcome, Size,
    Surface, ViewContext, read_message, write_message,
};
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package, egui};

#[derive(Default)]
struct Toy {
    /// The last text typed into `field`.
    typed: Mutex<String>,
}

impl Package for Toy {
    fn declare(&self, _: Value) -> Result<Declaration, Error> {
        Ok(Declaration::default())
    }

    fn component(
        &self,
        _: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        match id {
            "button" => {
                ui.label(view.model["title"].as_str().unwrap_or("?"));
                if ui.button("Go").clicked() {
                    return Ok(json!({ "command": "go" }));
                }
            }
            "list" => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for i in 0..200 {
                        ui.label(format!("row {i}"));
                    }
                });
            }
            "field" => {
                let mut typed = self.typed.lock().unwrap();
                let field = ui.text_edit_singleline(&mut *typed);
                if field.lost_focus() {
                    return Ok(json!({ "command": "typed" }));
                }
            }
            "copy" => {
                ui.ctx().copy_text("copied".into());
                ui.ctx().request_repaint_after_secs(2.0);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            "image" => {
                let image = egui::ColorImage::filled([2, 2], egui::Color32::RED);
                let texture = ui
                    .ctx()
                    .load_texture("x", image, egui::TextureOptions::LINEAR);
                ui.image(&texture);
            }
            "huge" => {
                let p = egui::pos2(1.0, 1.0);
                let many = vec![p; 70_000];
                let line = egui::Stroke::new(1.0, egui::Color32::RED);
                ui.painter().add(egui::Shape::line(many, line));
            }
            "crash" => panic!("on purpose"),
            _ => return Err(Error::failed("no such thing")),
        }
        Ok(Value::Null)
    }

    fn cells(
        &self,
        _: &Host,
        id: &str,
        _: &ViewContext,
        c: &mut Cells<'_>,
    ) -> Result<Value, Error> {
        if id == "rgb" {
            let own = vett_sdk::ratatui::style::Color::Rgb(1, 2, 3);
            c.buf.set_string(0, 0, "x", own);
            return Ok(Value::Null);
        }
        assert_eq!(id, "count");
        let mut n = c.memory.get("n").and_then(Value::as_u64).unwrap_or(0);
        n += c.clicks().count() as u64 + c.keys().filter(|k| *k == "up").count() as u64;
        let turned = c.wheel();
        c.memory.insert("n".into(), n.into());
        let line = format!("{n} {turned}");
        c.buf
            .set_string(0, 1, line, vett_sdk::ratatui::style::Style::new());
        c.wants_keys = n > 1;
        Ok(Value::Null)
    }
}

struct App {
    to: PipeWriter,
    from: BufReader<PipeReader>,
    next: u64,
    time: f64,
}

fn app() -> App {
    let (in_r, to) = pipe().unwrap();
    let (from, out_w) = pipe().unwrap();
    std::thread::spawn(move || vett_sdk::serve(Toy::default(), BufReader::new(in_r), out_w));
    App {
        to,
        from: BufReader::new(from),
        next: 0,
        time: 0.0,
    }
}

fn view(title: &str) -> ViewContext {
    ViewContext {
        tab: "page".into(),
        surface: Surface::Gui,
        size: Size {
            width: 400.0,
            height: 300.0,
        },
        model: json!({ "title": title }),
        state: json!({}),
    }
}

fn asks(id: &str, events: Vec<FrameEvent>) -> FrameRequest {
    FrameRequest {
        tab: "page".into(),
        instance: "one".into(),
        id: id.into(),
        surface: Surface::Gui,
        view: Some(view("Hello")),
        size: Size {
            width: 200.0,
            height: 100.0,
        },
        scale: 1.0,
        time: 0.0,
        focused: true,
        have: 0,
        events,
    }
}

impl App {
    fn send(&mut self, mut req: FrameRequest) -> Result<FrameReply, Error> {
        self.next += 1;
        self.time += 0.1;
        req.time = self.time;
        let call = Call::Frame(Box::new(req));
        let id = self.next;
        let message = Message::Request {
            id,
            parent: None,
            call,
        };
        write_message(&mut self.to, &message).unwrap();
        match read_message(&mut self.from).unwrap().unwrap() {
            Message::Response {
                result: Outcome::Ok(v),
                ..
            } => Ok(serde_json::from_value(v).unwrap()),
            Message::Response {
                result: Outcome::Err(e),
                ..
            } => Err(e),
            other @ Message::Request { .. } => panic!("{other:?}"),
        }
    }
}

/// The texts of a picture with their places.
fn texts(r: &FrameReply) -> Vec<(String, f32, f32)> {
    let Picture::Shapes(d) = Picture::read(r.picture.as_deref().unwrap()).unwrap() else {
        panic!("not shapes");
    };
    let texts = d.shapes.into_iter().filter_map(|s| match s {
        Shape::Text(t) => Some((t.text, t.x, t.y)),
        _ => None,
    });
    texts.collect()
}

fn press(x: f32, y: f32, down: bool) -> FrameEvent {
    FrameEvent::Button {
        x,
        y,
        button: 1,
        down,
        mods: Mods::default(),
    }
}

#[test]
fn a_button_is_drawn_and_answers_a_click() {
    let mut app = app();
    let first = app.send(asks("button", vec![])).unwrap();
    assert_eq!(first.number, 1);
    let all = texts(&first);
    assert!(all.iter().any(|t| t.0 == "Hello"), "{all:?}");
    let (_, x, y) = all.iter().find(|t| t.0 == "Go").unwrap().clone();
    // Colours go by the names of the palette.
    let text = first.picture.unwrap();
    assert!(text.contains("\"line_strong\"") && !text.contains("#47494e"));
    let (x, y) = (x + 2.0, y + 2.0);
    let down = vec![FrameEvent::Move { x, y }, press(x, y, true)];
    let held = app.send(asks("button", down)).unwrap();
    assert_eq!(held.effects, Value::Null);
    let up = app.send(asks("button", vec![press(x, y, false)])).unwrap();
    assert_eq!(up.effects, json!({ "command": "go" }));
}

#[test]
fn what_the_app_has_is_not_sent_again() {
    let mut app = app();
    app.send(asks("button", vec![])).unwrap();
    // Let what fades in settle.
    let mut settled = app.send(asks("button", vec![])).unwrap();
    for _ in 0..20 {
        settled = app.send(asks("button", vec![])).unwrap();
    }
    let have = settled.number;
    let mut req = asks("button", vec![]);
    (req.have, req.view) = (have, None);
    let same = app.send(req.clone()).unwrap();
    assert_eq!((same.number, same.picture), (have, None));
    // One that lost it gets it again, whatever the package thinks.
    req.have = 0;
    assert!(app.send(req.clone()).unwrap().picture.is_some());
    // A page that changed shows.
    req.view = Some(view("Changed"));
    let changed = app.send(req.clone()).unwrap();
    assert!(texts(&changed).iter().any(|t| t.0 == "Changed"));
    // Another window has a state of its own, and has to send its page.
    (req.instance, req.view) = ("two".into(), None);
    assert_eq!(app.send(req).unwrap_err().code, "no_view");
}

#[test]
fn a_scrolled_list_stays_scrolled() {
    let mut app = app();
    app.send(asks("list", vec![])).unwrap();
    let turn = vec![
        FrameEvent::Move { x: 50.0, y: 50.0 },
        FrameEvent::Wheel {
            dx: 0.0,
            dy: -500.0,
            mods: Mods::default(),
        },
    ];
    app.send(asks("list", turn)).unwrap();
    let mut last = app.send(asks("list", vec![])).unwrap();
    for _ in 0..20 {
        last = app.send(asks("list", vec![])).unwrap();
    }
    let all = texts(&last);
    assert!(all.len() < 30, "what is out of sight is not sent");
    assert!(all.iter().all(|t| t.0 != "row 0"), "{all:?}");
}

#[test]
fn a_field_takes_the_keyboard_and_gives_it_back() {
    let mut app = app();
    assert!(!app.send(asks("field", vec![])).unwrap().wants_keys);
    let at = |down| press(40.0, 18.0, down);
    app.send(asks("field", vec![at(true), at(false)])).unwrap();
    let text = FrameEvent::Text { text: "hé".into() };
    let r = app.send(asks("field", vec![text])).unwrap();
    assert!(r.wants_keys);
    assert!(texts(&r).iter().any(|t| t.0 == "hé"));
    let enter = FrameEvent::Key {
        key: "Enter".into(),
        down: true,
        repeat: false,
        mods: Mods::default(),
    };
    let r = app.send(asks("field", vec![enter])).unwrap();
    assert_eq!(r.effects, json!({ "command": "typed" }));
    assert!(!app.send(asks("field", vec![])).unwrap().wants_keys);
}

#[test]
fn copying_the_pointer_and_a_later_frame_are_asked_of_the_app() {
    let r = app().send(asks("copy", vec![])).unwrap();
    assert_eq!(r.copy.as_deref(), Some("copied"));
    assert_eq!(r.cursor, "hand");
    let after = r.repaint_after.unwrap();
    assert!(after <= 2.0, "{after}");
}

#[test]
fn a_component_that_fails_says_why_and_can_draw_again() {
    let mut app = app();
    for (id, why) in [
        ("image", "cannot show images"),
        ("huge", "points"),
        ("nothing", "no such thing"),
        ("crash", "panicked"),
    ] {
        for _ in 0..2 {
            let e = app.send(asks(id, vec![])).unwrap_err();
            assert!(e.message.contains(why), "{id}: {e}");
        }
    }
    assert!(app.send(asks("button", vec![])).is_ok());
}

#[test]
fn a_terminal_component_remembers_between_frames() {
    let mut app = app();
    let ask = |events| FrameRequest {
        surface: Surface::Tui,
        ..asks("count", events)
    };
    let shown = |r: &FrameReply| match Picture::read(r.picture.as_deref().unwrap()).unwrap() {
        Picture::Cells(rows) => {
            assert_eq!((rows.len(), rows[0].y), (1, 1));
            rows[0].runs[0].text.trim().to_owned()
        }
        other @ Picture::Shapes(_) => panic!("{other:?}"),
    };
    let r = app.send(ask(vec![press(3.0, 1.0, true)])).unwrap();
    assert_eq!((shown(&r).as_str(), r.wants_keys), ("1 0", false));
    let key = FrameEvent::Key {
        key: "up".into(),
        down: true,
        repeat: false,
        mods: Mods::default(),
    };
    let wheel = FrameEvent::Wheel {
        dx: 0.0,
        dy: -3.0,
        mods: Mods::default(),
    };
    let r = app.send(ask(vec![key, wheel])).unwrap();
    assert_eq!((shown(&r).as_str(), r.wants_keys), ("2 3", true));
}

#[test]
fn a_terminal_component_keeps_to_the_terminals_colours() {
    let mut a = app();
    let mut req = asks("rgb", Vec::new());
    req.surface = Surface::Tui;
    let e = a.send(req).unwrap_err();
    assert!(e.message.contains("sixteen colours"), "{}", e.message);
}
