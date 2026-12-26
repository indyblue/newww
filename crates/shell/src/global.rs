//! What reaches beyond our windows: `globalShortcut` and the pointer. On X11 shortcuts work
//! anywhere; elsewhere only while the app has the focus.

use crate::main_process::MainHandle;
use crate::ui::{Accelerator, parse_accelerator};
use nw_web::Modifiers;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Shortcuts that the app's windows look for themselves, with the names they were registered by.
static LOCAL: Mutex<Vec<(Accelerator, String)>> = Mutex::new(Vec::new());

fn local() -> MutexGuard<'static, Vec<(Accelerator, String)>> {
    LOCAL.lock().unwrap_or_else(PoisonError::into_inner)
}
/// The name of the shortcut for a key pressed in one of our windows.
pub fn find(m: Modifiers, key: &str) -> Option<String> {
    local().iter().find(|s| s.0.matches(m, key)).map(|s| s.1.clone())
}

#[derive(Default)]
pub struct Shortcuts {
    #[cfg(target_os = "linux")]
    x11: Option<x11::Grabs>,
}

impl Shortcuts {
    /// Whether it worked. It does not if another program has the key.
    pub fn register(&mut self, name: &str, headless: bool, main: MainHandle) -> bool {
        let Some(a) = parse_accelerator(name) else { return false };
        #[cfg(target_os = "linux")]
        if !headless && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            if self.x11.is_none() {
                self.x11 = x11::Grabs::new(main);
            }
            if let Some(x) = &self.x11 {
                return x.grab(&a, name);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (headless, main);
        local().push((a, name.into()));
        true
    }
    pub fn unregister(&mut self, name: &str) {
        local().retain(|s| s.1 != name);
        #[cfg(target_os = "linux")]
        if let Some(x) = &self.x11 {
            x.release(name);
        }
    }
}

/// Where the pointer is on the screen, in physical pixels. Only X11 tells.
pub fn pointer() -> Option<(f64, f64)> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return x11::pointer();
    }
    None
}

/// Milliseconds since the last input. Only X11 tells.
pub fn idle() -> Option<u32> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return x11::idle();
    }
    None
}

#[cfg(target_os = "linux")]
mod x11 {
    use super::*;
    use std::sync::Arc;
    use x11rb::connection::Connection;
    use x11rb::protocol::{Event, screensaver};
    use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};
    use x11rb::rust_connection::RustConnection;

    const SHIFT: u16 = 1;
    const CTRL: u16 = 4;
    const ALT: u16 = 8;
    const SUPER: u16 = 64;
    /// Caps lock and num lock, which must not make a difference.
    const LOCKS: [u16; 4] = [0, 2, 16, 18];

    struct Grab {
        code: u8,
        modifiers: u16,
        name: String,
    }
    /// Keys the X server sends to us wherever they are pressed.
    pub struct Grabs {
        x: Arc<RustConnection>,
        root: u32,
        list: Arc<Mutex<Vec<Grab>>>,
    }

    impl Grabs {
        pub fn new(main: MainHandle) -> Option<Grabs> {
            let (x, screen) = x11rb::connect(None).ok()?;
            let root = x.setup().roots.get(screen)?.root;
            let g = Grabs { x: Arc::new(x), root, list: Arc::default() };
            let (x, list) = (g.x.clone(), g.list.clone());
            std::thread::spawn(move || {
                while let Ok(e) = x.wait_for_event() {
                    let Event::KeyPress(k) = e else { continue };
                    let held = u16::from(k.state) & (SHIFT | CTRL | ALT | SUPER);
                    let list = list.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(g) = list.iter().find(|g| g.code == k.detail && g.modifiers == held) {
                        main.emit(0, "shortcut", vec![g.name.as_str().into()]);
                    }
                }
            });
            Some(g)
        }
        /// Where a key is on the keyboard.
        fn code_of(&self, key: &str) -> Option<u8> {
            let sym = keysym(key)?;
            let setup = self.x.setup();
            let first = setup.min_keycode;
            let map = self.x.get_keyboard_mapping(first, setup.max_keycode - first + 1).ok()?.reply().ok()?;
            let i = map.keysyms.chunks(map.keysyms_per_keycode.max(1).into()).position(|syms| syms.iter().take(2).any(|s| *s == sym))?;
            Some(first + i as u8)
        }
        pub fn grab(&self, a: &Accelerator, name: &str) -> bool {
            let Some(code) = self.code_of(&a.key) else { return false };
            let m = &a.modifiers;
            let modifiers = [(m.shift, SHIFT), (m.ctrl, CTRL), (m.alt, ALT), (m.meta, SUPER)].iter().filter(|x| x.0).map(|x| x.1).sum::<u16>();
            let grab = |locks: u16| self.x.grab_key(false, self.root, ModMask::from(modifiers | locks), code, GrabMode::ASYNC, GrabMode::ASYNC);
            let ok = LOCKS.iter().all(|l| grab(*l).is_ok_and(|c| c.check().is_ok()));
            let g = Grab { code, modifiers, name: name.into() };
            if ok {
                self.list.lock().unwrap_or_else(PoisonError::into_inner).push(g);
            } else {
                self.ungrab(&g);
            }
            ok
        }
        fn ungrab(&self, g: &Grab) {
            for l in LOCKS {
                let _ = self.x.ungrab_key(g.code, self.root, ModMask::from(g.modifiers | l));
            }
            let _ = self.x.flush();
        }
        pub fn release(&self, name: &str) {
            self.list.lock().unwrap_or_else(PoisonError::into_inner).retain(|g| {
                if g.name == name {
                    self.ungrab(g);
                }
                g.name != name
            });
        }
    }

    pub fn pointer() -> Option<(f64, f64)> {
        let (x, screen) = x11rb::connect(None).ok()?;
        let at = x.query_pointer(x.setup().roots.get(screen)?.root).ok()?.reply().ok()?;
        Some((at.root_x.into(), at.root_y.into()))
    }

    pub fn idle() -> Option<u32> {
        let (x, screen) = x11rb::connect(None).ok()?;
        let info = screensaver::ConnectionExt::screensaver_query_info(&x, x.setup().roots.get(screen)?.root);
        Some(info.ok()?.reply().ok()?.ms_since_user_input)
    }

    fn keysym(key: &str) -> Option<u32> {
        let mut chars = key.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            // The same numbers as in Latin-1, with letters in lower case.
            return Some(c.to_ascii_lowercase() as u32).filter(|c| *c < 256);
        }
        if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
            return (1..=24).contains(&n).then(|| 0xffbd + n);
        }
        Some(match key {
            "Enter" => 0xff0d,
            "Tab" => 0xff09,
            "Escape" => 0xff1b,
            "Backspace" => 0xff08,
            "Delete" => 0xffff,
            "Insert" => 0xff63,
            "Home" => 0xff50,
            "ArrowLeft" => 0xff51,
            "ArrowUp" => 0xff52,
            "ArrowRight" => 0xff53,
            "ArrowDown" => 0xff54,
            "PageUp" => 0xff55,
            "PageDown" => 0xff56,
            "End" => 0xff57,
            "PrintScreen" => 0xff61,
            "MediaPlayPause" => 0x1008_ff14,
            "MediaStop" => 0x1008_ff15,
            "MediaTrackPrevious" => 0x1008_ff16,
            "MediaTrackNext" => 0x1008_ff17,
            "AudioVolumeUp" => 0x1008_ff13,
            "AudioVolumeDown" => 0x1008_ff11,
            "AudioVolumeMute" => 0x1008_ff12,
            _ => return None,
        })
    }
}
