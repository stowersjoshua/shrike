//! A pointer and a keyboard for the headless compositor, over its Wayland protocols.
//!
//! The application cannot tell these events from a person's, so drags, shortcuts and popovers go
//! through the same code as on a desktop.

use std::io::{Seek, Write};
use std::os::fd::AsFd;

use anyhow::{Context, Result, bail};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const KEYMAP: &str = r#"xkb_keymap {
  xkb_keycodes { include "evdev+aliases(qwerty)" };
  xkb_types { include "complete" };
  xkb_compat { include "complete" };
  xkb_symbols { include "pc+us+inet(evdev)" };
};
"#;

/// Rows of an American keyboard: first key code, plain and shifted characters.
const ROWS: [(u32, &str, &str); 5] = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (57, " ", " "),
];

const NAMED: [(&str, u32); 35] = [
    ("escape", 1),
    ("backspace", 14),
    ("tab", 15),
    ("return", 28),
    ("enter", 28),
    ("space", 57),
    ("comma", 51),
    ("period", 52),
    ("minus", 12),
    ("equal", 13),
    ("f1", 59),
    ("f2", 60),
    ("f3", 61),
    ("f4", 62),
    ("f5", 63),
    ("f6", 64),
    ("f7", 65),
    ("f8", 66),
    ("f9", 67),
    ("f10", 68),
    ("f11", 87),
    ("f12", 88),
    ("home", 102),
    ("up", 103),
    ("page_up", 104),
    ("left", 105),
    ("right", 106),
    ("end", 107),
    ("down", 108),
    ("page_down", 109),
    ("insert", 110),
    ("menu", 127),
    ("delete", 111),
    ("bracketleft", 26),
    ("bracketright", 27),
];

/// Name, key code and bit in the keyboard state.
const MODIFIERS: [(&str, u32, u32); 4] =
    [("ctrl", 29, 4), ("shift", 42, 1), ("alt", 56, 8), ("super", 125, 64)];

pub const LEFT: u32 = 0x110;
pub const RIGHT: u32 = 0x111;

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

pub struct Input {
    queue: EventQueue<State>,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    size: (u32, u32),
    at: (f64, f64),
    time: u32,
}

impl Input {
    pub fn connect((width, height): (i32, i32)) -> Result<Self> {
        let connection = Connection::connect_to_env().context("no compositor")?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let handle = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ())?;
        let pointers: ZwlrVirtualPointerManagerV1 = globals.bind(&handle, 1..=2, ())?;
        let keyboards: ZwpVirtualKeyboardManagerV1 = globals.bind(&handle, 1..=1, ())?;
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let folder = std::env::var("XDG_RUNTIME_DIR")?;
        let path = std::path::Path::new(&folder).join("keymap");
        let mut file =
            std::fs::File::options().read(true).write(true).create_new(true).open(path)?;
        file.write_all(KEYMAP.as_bytes())?;
        file.write_all(&[0])?;
        file.rewind()?;
        // 1 is the usual text format of keymaps.
        keyboard.keymap(1, file.as_fd(), u32::try_from(KEYMAP.len() + 1)?);
        queue.roundtrip(&mut State)?;
        let size = (u32::try_from(width)?, u32::try_from(height)?);
        Ok(Self { queue, pointer, keyboard, size, at: (0.0, 0.0), time: 0 })
    }

    fn tick(&mut self) -> u32 {
        // Real time would make double clicks depend on how fast the machine is.
        self.time += 10;
        self.time
    }

    fn flush(&mut self) -> Result<()> {
        self.queue.roundtrip(&mut State)?;
        Ok(())
    }

    pub fn position(&self) -> (f64, f64) {
        self.at
    }

    pub fn move_to(&mut self, (x, y): (f64, f64)) -> Result<()> {
        let time = self.tick();
        let (width, height) = self.size;
        let inside = |value: f64, limit: u32| value.round().clamp(0.0, f64::from(limit) - 1.0);
        self.at = (inside(x, width), inside(y, height));
        self.pointer.motion_absolute(time, self.at.0 as u32, self.at.1 as u32, width, height);
        self.pointer.frame();
        self.flush()
    }

    pub fn button(&mut self, button: u32, down: bool) -> Result<()> {
        let time = self.tick();
        let state =
            if down { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        self.pointer.button(time, button, state);
        self.pointer.frame();
        self.flush()
    }

    /// Lets enough time pass, so that the next click is not half of a double click.
    pub fn pause(&mut self) {
        self.time += 1000;
    }

    pub fn scroll(&mut self, distance: f64) -> Result<()> {
        let time = self.tick();
        self.pointer.axis(time, wl_pointer::Axis::VerticalScroll, distance);
        self.pointer.axis_source(wl_pointer::AxisSource::Continuous);
        self.pointer.frame();
        self.flush()
    }

    /// Holds or releases modifiers such as `ctrl+shift`.
    pub fn modifiers(&mut self, names: &[&str], down: bool) -> Result<()> {
        let mut state = 0;
        for name in names {
            let known = MODIFIERS.iter().find(|(known, ..)| known.eq_ignore_ascii_case(name));
            let Some((_, code, bit)) = known else { bail!("{name} is not a modifier") };
            state |= bit;
            let time = self.tick();
            self.keyboard.key(time, *code, u32::from(down));
        }
        self.keyboard.modifiers(if down { state } else { 0 }, 0, 0, 0);
        self.flush()
    }

    fn tap(&mut self, code: u32) -> Result<()> {
        for down in [1, 0] {
            let time = self.tick();
            self.keyboard.key(time, code, down);
        }
        self.flush()
    }

    /// Presses a combination such as `ctrl+shift+Left` or `?`.
    pub fn key(&mut self, combination: &str) -> Result<()> {
        // The key itself may be a plus sign.
        let (names, key) = match combination.strip_suffix("++") {
            Some(names) => (names.split('+').collect(), "+"),
            None => {
                let mut parts: Vec<_> = combination.split('+').collect();
                let key = parts.pop().filter(|key| !key.is_empty()).unwrap_or("+");
                parts.retain(|part| !part.is_empty());
                (parts, key)
            }
        };
        let named = NAMED.iter().find(|(name, _)| name.eq_ignore_ascii_case(key));
        let (code, shift) = match (named, key.chars().next()) {
            (None, _) if key == "question" => find('?')?,
            (Some((_, code)), _) => (*code, false),
            (None, Some(c)) if key.chars().count() == 1 => find(c)?,
            _ => bail!("{key} is not a known key"),
        };
        let mut names: Vec<&str> = names;
        if shift && !names.contains(&"shift") {
            names.push("shift");
        }
        self.modifiers(&names, true)?;
        self.tap(code)?;
        self.modifiers(&names, false)
    }

    pub fn type_char(&mut self, c: char) -> Result<()> {
        let (code, shift) = find(c)?;
        let names: &[&str] = if shift { &["shift"] } else { &[] };
        self.modifiers(names, true)?;
        self.tap(code)?;
        self.modifiers(names, false)
    }
}

fn find(c: char) -> Result<(u32, bool)> {
    for (first, plain, shifted) in ROWS {
        for (row, shift) in [(plain, false), (shifted, true)] {
            if let Some(at) = row.chars().position(|key| key == c) {
                return Ok((first + u32::try_from(at)?, shift));
            }
        }
    }
    bail!("{c} is not on the keyboard; only ASCII can be typed")
}
