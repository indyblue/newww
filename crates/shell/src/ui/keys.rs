//! Key names: from winit to the DOM, and accelerator strings such as `CmdOrCtrl+Shift+Z`.

use nw_web::Modifiers;
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

/// DOM `key` of a pressed key.
pub fn dom_key(k: &Key) -> String {
    match k {
        Key::Character(s) => s.to_string(),
        Key::Named(NamedKey::Space) => " ".into(),
        // winit names keys as the DOM does.
        Key::Named(NamedKey::Super) => "Meta".into(),
        Key::Named(n) => format!("{n:?}"),
        Key::Dead(_) => "Dead".into(),
        Key::Unidentified(_) => "Unidentified".into(),
    }
}
/// DOM `code` of a physical key.
pub fn dom_code(k: &PhysicalKey) -> String {
    match k {
        PhysicalKey::Code(KeyCode::SuperLeft) => "MetaLeft".into(),
        PhysicalKey::Code(KeyCode::SuperRight) => "MetaRight".into(),
        PhysicalKey::Code(c) => format!("{c:?}"),
        PhysicalKey::Unidentified(_) => String::new(),
    }
}

/// `code` for a key given only by `key`, for synthetic input.
pub fn code_for(key: &str) -> String {
    let mut c = key.chars();
    match (c.next(), c.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        (Some(c), None) if c.is_ascii_digit() => format!("Digit{c}"),
        (Some(' '), None) => "Space".into(),
        (Some(_), None) => String::new(),
        _ => key.into(),
    }
}
/// DOM `key` for Electron's `keyCode` names and the ones used in accelerators.
pub fn key_named(name: &str) -> String {
    let named = match name.to_ascii_lowercase().as_str() {
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "return" | "enter" => "Enter",
        "esc" | "escape" => "Escape",
        "space" => " ",
        "plus" => "+",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "volumeup" => "AudioVolumeUp",
        "volumedown" => "AudioVolumeDown",
        "volumemute" => "AudioVolumeMute",
        "medianexttrack" => "MediaTrackNext",
        "mediaprevioustrack" => "MediaTrackPrevious",
        _ => return name.into(),
    };
    named.into()
}

/// A parsed accelerator.
#[derive(Clone, PartialEq, Debug)]
pub struct Accelerator {
    pub modifiers: Modifiers,
    pub key: String,
}

pub fn parse_accelerator(s: &str) -> Option<Accelerator> {
    let mut m = Modifiers::default();
    let mut key = None;
    // A trailing "+" means the plus key itself.
    let s = s.strip_suffix("++").map_or_else(|| s.to_string(), |a| format!("{a}+Plus"));
    for part in s.split('+') {
        match part.to_ascii_lowercase().as_str() {
            "cmdorctrl" | "commandorcontrol" if cfg!(target_os = "macos") => m.meta = true,
            "cmdorctrl" | "commandorcontrol" | "ctrl" | "control" => m.ctrl = true,
            "cmd" | "command" | "super" | "meta" => m.meta = true,
            "alt" | "option" | "altgr" => m.alt = true,
            "shift" => m.shift = true,
            _ => key = Some(key_named(part)),
        }
    }
    Some(Accelerator { modifiers: m, key: key? })
}

impl Accelerator {
    pub fn matches(&self, m: Modifiers, key: &str) -> bool {
        // Shift is part of how symbols such as "+" are typed, so it only counts for others.
        let symbol = self.key.len() == 1 && !self.key.chars().all(|c| c.is_ascii_alphanumeric());
        let own = &self.modifiers;
        own.ctrl == m.ctrl
            && own.alt == m.alt
            && own.meta == m.meta
            && (own.shift == m.shift || symbol)
            && self.key.eq_ignore_ascii_case(key)
    }
    /// As shown in menus.
    pub fn label(&self) -> String {
        let m = &self.modifiers;
        let mut out = String::new();
        for (on, name) in [(m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+"), (m.meta, "Super+")] {
            if on {
                out.push_str(name);
            }
        }
        let key = self.key.strip_prefix("Arrow").unwrap_or(&self.key);
        out + &if key == " " { "Space".into() } else if key.len() == 1 { key.to_uppercase() } else { key.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerators() {
        let a = parse_accelerator("CmdOrCtrl+Shift+Z").unwrap();
        let held = Modifiers { ctrl: true, shift: true, ..Default::default() };
        assert!(a.matches(held, "Z") && a.matches(held, "z"));
        assert!(!a.matches(Modifiers { ctrl: true, ..Default::default() }, "z"));
        assert_eq!(a.label(), "Ctrl+Shift+Z");
        for s in ["Ctrl++", "Ctrl+Plus"] {
            let a = parse_accelerator(s).unwrap();
            assert!(a.matches(held, "+"), "{s}");
        }
        assert_eq!(parse_accelerator("F11").unwrap().key, "F11");
        assert_eq!(parse_accelerator("Alt+Left").unwrap().label(), "Alt+Left");
        assert_eq!(parse_accelerator("Ctrl"), None);
    }
}
