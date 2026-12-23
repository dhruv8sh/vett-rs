//! Desktop components, drawn with egui inside the package: see
//! [`Package::component`](crate::Package::component).
//!
//! Use the egui re-exported as [`crate::egui`], so the versions match. vett's theme applies to
//! the colours of [`style::DARK`]; any other stays as it is. Images and fonts of a package's
//! own are refused.

mod shapes;
pub mod style;

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, ViewportId, pos2, vec2};
use serde_json::Value;

use crate::drawing::Picture;
use crate::protocol::{Error, FrameEvent, FrameReply, FrameRequest, Mods};

pub(crate) const NO_IMAGES: &str = "a component cannot show images";
pub(crate) const NO_FONTS: &str = "a component cannot bring its own fonts";

/// An egui context set up like the desktop app's.
pub(crate) fn context() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_fonts(style::fonts());
    style::visuals(&ctx, &style::DARK);
    style::styles(&ctx);
    ctx
}

fn modifiers(m: Mods) -> Modifiers {
    Modifiers {
        alt: m.alt,
        ctrl: m.ctrl,
        shift: m.shift,
        mac_cmd: m.mac_cmd,
        command: m.command,
    }
}

fn event(e: &FrameEvent) -> Option<Event> {
    Some(match e {
        FrameEvent::Move { x, y } => Event::PointerMoved(pos2(*x, *y)),
        FrameEvent::Leave => Event::PointerGone,
        FrameEvent::Button {
            x,
            y,
            button,
            down,
            mods,
        } => Event::PointerButton {
            pos: pos2(*x, *y),
            button: match button {
                1 => PointerButton::Primary,
                2 => PointerButton::Secondary,
                _ => PointerButton::Middle,
            },
            pressed: *down,
            modifiers: modifiers(*mods),
        },
        FrameEvent::Wheel { dx, dy, mods } => Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(*dx, *dy),
            phase: egui::TouchPhase::Move,
            modifiers: modifiers(*mods),
        },
        FrameEvent::Key {
            key,
            down,
            repeat,
            mods,
        } => Event::Key {
            key: egui::Key::from_name(key)?,
            physical_key: None,
            pressed: *down,
            repeat: *repeat,
            modifiers: modifiers(*mods),
        },
        FrameEvent::Text { text } => Event::Text(text.clone()),
        FrameEvent::Paste { text } => Event::Paste(text.clone()),
        FrameEvent::Copy => Event::Copy,
        FrameEvent::Cut => Event::Cut,
    })
}

/// The events as egui takes them, each after the modifiers held with it.
fn events(all: &[FrameEvent]) -> Vec<Event> {
    let mut out = Vec::new();
    for e in all {
        out.extend(e.mods().map(|m| Event::ModifiersChanged(modifiers(m))));
        out.extend(event(e));
    }
    out
}

/// Draws one frame. `draw` answers with effects.
pub(crate) fn frame(
    ctx: &egui::Context,
    req: &FrameRequest,
    mut draw: impl FnMut(&mut egui::Ui) -> Result<Value, Error>,
) -> Result<(Picture, FrameReply), Error> {
    let size = vec2(req.size.width.max(1.0), req.size.height.max(1.0));
    let screen = egui::Rect::from_min_size(Pos2::ZERO, size);
    let mut input = RawInput {
        screen_rect: Some(screen),
        time: Some(req.time),
        focused: req.focused,
        events: events(&req.events),
        ..RawInput::default()
    };
    if let Some(v) = input.viewports.get_mut(&ViewportId::ROOT) {
        v.native_pixels_per_point = Some(req.scale.clamp(0.5, 4.0));
    }
    let mut effects = Ok(Value::Null);
    let mut out = ctx.run_ui(input, |ui| {
        // egui may ask for a second pass of the same input: an answer stands.
        match draw(ui) {
            Ok(Value::Null) => {}
            other => effects = other,
        }
    });
    let mut textures = out.textures_delta.set.iter();
    let images = textures.any(|(id, _)| *id != egui::TextureId::default());
    // The app lays the text out again with its own fonts.
    out.textures_delta.clear();
    let effects = effects?;
    if images {
        return Err(Error::failed(NO_IMAGES));
    }
    let mut reply = FrameReply {
        effects,
        cursor: cursor(out.platform_output.cursor_icon).to_owned(),
        wants_keys: ctx.egui_wants_keyboard_input(),
        ..FrameReply::default()
    };
    for command in out.platform_output.commands {
        match command {
            egui::OutputCommand::CopyText(text) => reply.copy = Some(text),
            egui::OutputCommand::OpenUrl(open) => reply.open_url = Some(open.url),
            _ => {}
        }
    }
    if let Some(v) = out.viewport_output.get(&ViewportId::ROOT)
        && v.repaint_delay < std::time::Duration::from_secs(60 * 60)
    {
        reply.repaint_after = Some(v.repaint_delay.as_secs_f32());
    }
    let drawing = shapes::drawing(out.shapes, screen).map_err(Error::failed)?;
    Ok((Picture::Shapes(drawing), reply))
}

/// The pointers a component can ask for, by the names the app knows them by.
fn cursor(icon: egui::CursorIcon) -> &'static str {
    use egui::CursorIcon as C;
    match icon {
        C::PointingHand => "hand",
        C::Text => "text",
        C::Grab => "grab",
        C::Grabbing => "grabbing",
        C::ResizeHorizontal | C::ResizeColumn => "resize_x",
        C::ResizeVertical | C::ResizeRow => "resize_y",
        C::NotAllowed => "not_allowed",
        C::Wait | C::Progress => "wait",
        _ => "",
    }
}
