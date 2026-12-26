//! The `Input` domain: mouse and keyboard from the client, which shows pictures of the page.

use super::{Answer, Devtools, number, text};
use crate::input::{self, Key, Modifiers, MouseButton, MouseKind};
use crate::shared::*;
use nw_inspect::{Json, json};
use nw_js::Context;
use std::rc::Rc;

impl Devtools {
    pub fn input(&self, ctx: &mut Context, s: &Rc<Shared>, method: &str, p: &Json) -> Option<Answer> {
        let bits = p["modifiers"].as_u64().unwrap_or(0);
        let modifiers = Modifiers { alt: bits & 1 != 0, ctrl: bits & 2 != 0, meta: bits & 4 != 0, shift: bits & 8 != 0 };
        let kind = p["type"].as_str().unwrap_or("");
        match method {
            "dispatchMouseEvent" => {
                let (x, y) = (number(p, "x", 0.0), number(p, "y", 0.0));
                let button = match p["button"].as_str() {
                    Some("middle") => MouseButton::Middle,
                    Some("right") => MouseButton::Right,
                    Some("back") => MouseButton::Back,
                    Some("forward") => MouseButton::Forward,
                    _ => MouseButton::Left,
                };
                let kind = match kind {
                    "mousePressed" => MouseKind::Down,
                    "mouseReleased" => MouseKind::Up,
                    "mouseMoved" => MouseKind::Move,
                    "mouseWheel" => {
                        let hit = s.hit_test(x, y).map(|h| h.node);
                        input::wheel(ctx, s, x, y, number(p, "deltaX", 0.0), number(p, "deltaY", 0.0), modifiers, hit);
                        return Some(Ok(json!({})));
                    }
                    _ => return Some(Err("Unknown type of event".into())),
                };
                input::mouse_at(ctx, s, kind, x, y, button, modifiers);
            }
            "dispatchKeyEvent" if kind != "char" => {
                let name = |n: &str| p[n].as_str().unwrap_or("").to_owned();
                let key = Key { key: name("key"), code: name("code"), modifiers, repeat: p["autoRepeat"] == true, silent: name("text").is_empty() };
                input::key(ctx, s, kind != "keyUp", &key);
            }
            // Enter and the like have done their work when pressed.
            "dispatchKeyEvent" if p["text"].as_str().is_some_and(|t| t.starts_with(char::is_control)) => {}
            "dispatchKeyEvent" | "insertText" => match text(p, "text") {
                Ok(t) => input::text(ctx, s, t),
                Err(e) => return Some(Err(e)),
            },
            _ => return None,
        }
        Some(Ok(json!({})))
    }
}
