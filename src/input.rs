//! Keyboard, text, paste, focus, and mouse encoding to the PTY and configured
//! shortcut matching (`SPEC-TERM-001` FR-TERM-007/008/016).

use std::collections::BTreeMap;

use alacritty_terminal::term::TermMode;
use foxycat_ui::iced::keyboard::key::Named;
use foxycat_ui::iced::keyboard::{Key, Location, Modifiers};

use crate::config::{ChordModifiers, KNOWN_ACTIONS, parse_chord};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    NewTab,
    ClosePane,
    NextTab,
    PreviousTab,
    SplitRight,
    SplitDown,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    TogglePaneZoom,
    Copy,
    Paste,
}

impl KeyAction {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "new_tab" => Self::NewTab,
            "close_pane" => Self::ClosePane,
            "next_tab" => Self::NextTab,
            "previous_tab" => Self::PreviousTab,
            "split_right" => Self::SplitRight,
            "split_down" => Self::SplitDown,
            "focus_pane_left" => Self::FocusPaneLeft,
            "focus_pane_right" => Self::FocusPaneRight,
            "focus_pane_up" => Self::FocusPaneUp,
            "focus_pane_down" => Self::FocusPaneDown,
            "toggle_pane_zoom" => Self::TogglePaneZoom,
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            _ => return None,
        })
    }
}

/// Returns the xkbcommon-style key name used by keybinding chords.
pub fn iced_key_name(key: &Key) -> Option<String> {
    match key.as_ref() {
        Key::Named(named) => match named {
            Named::Enter => Some("Return".to_owned()),
            Named::Space => Some("Space".to_owned()),
            Named::Tab => Some("Tab".to_owned()),
            Named::Backspace => Some("BackSpace".to_owned()),
            Named::Escape => Some("Escape".to_owned()),
            Named::Delete => Some("Delete".to_owned()),
            Named::Insert => Some("Insert".to_owned()),
            Named::Home => Some("Home".to_owned()),
            Named::End => Some("End".to_owned()),
            Named::PageUp => Some("Page_Up".to_owned()),
            Named::PageDown => Some("Page_Down".to_owned()),
            Named::ArrowLeft => Some("Left".to_owned()),
            Named::ArrowRight => Some("Right".to_owned()),
            Named::ArrowUp => Some("Up".to_owned()),
            Named::ArrowDown => Some("Down".to_owned()),
            Named::F1 => Some("F1".to_owned()),
            Named::F2 => Some("F2".to_owned()),
            Named::F3 => Some("F3".to_owned()),
            Named::F4 => Some("F4".to_owned()),
            Named::F5 => Some("F5".to_owned()),
            Named::F6 => Some("F6".to_owned()),
            Named::F7 => Some("F7".to_owned()),
            Named::F8 => Some("F8".to_owned()),
            Named::F9 => Some("F9".to_owned()),
            Named::F10 => Some("F10".to_owned()),
            Named::F11 => Some("F11".to_owned()),
            Named::F12 => Some("F12".to_owned()),
            _ => None,
        },
        Key::Character(text) => Some(text.to_string()),
        Key::Unidentified => None,
    }
}

fn event_modifiers(modifiers: Modifiers) -> ChordModifiers {
    ChordModifiers {
        super_key: modifiers.logo(),
        ctrl: modifiers.control(),
        alt: modifiers.alt(),
        shift: modifiers.shift(),
    }
}

/// Matches an iced key event against configured terminal shortcuts. Returns
/// `None` when no enabled action matches or the chord text is invalid.
pub fn match_keybinding(
    keybindings: &BTreeMap<String, String>,
    key: &Key,
    modifiers: Modifiers,
) -> Option<KeyAction> {
    let action_name = KNOWN_ACTIONS
        .iter()
        .filter(|name| keybindings.contains_key(**name))
        .find(|name| {
            let chord_text = &keybindings[**name];
            if chord_text.is_empty() {
                return false;
            }
            let Ok(chord) = parse_chord(chord_text) else {
                return false;
            };
            let Some(key_name) = iced_key_name(key) else {
                return false;
            };
            chord.modifiers == event_modifiers(modifiers) && chord.matches_key(&key_name)
        })?;
    KeyAction::from_name(action_name)
}

fn modifier_parameter(modifiers: Modifiers) -> u8 {
    1 + u8::from(modifiers.shift())
        + 2 * u8::from(modifiers.alt())
        + 4 * u8::from(modifiers.control())
}

fn csi_sequence(final_char: char, modifiers: Modifiers) -> Vec<u8> {
    let modifier = modifier_parameter(modifiers);
    format!("\x1b[1;{modifier}{final_char}").into_bytes()
}

fn csi_tilde(number: u8, modifiers: Modifiers) -> Vec<u8> {
    let modifier = modifier_parameter(modifiers);
    if modifier > 1 {
        format!("\x1b[{number};{modifier}~").into_bytes()
    } else {
        format!("\x1b[{number}~").into_bytes()
    }
}

fn cursor_key(
    final_normal: char,
    final_app: char,
    modifiers: Modifiers,
    app_cursor: bool,
) -> Vec<u8> {
    if modifier_parameter(modifiers) > 1 {
        csi_sequence(final_normal, modifiers)
    } else if app_cursor {
        format!("\x1bO{final_app}").into_bytes()
    } else {
        format!("\x1b[{final_normal}").into_bytes()
    }
}

fn encode_named(
    named: Named,
    location: Location,
    modifiers: Modifiers,
    app_cursor: bool,
    app_keypad: bool,
    alt_sends_escape: bool,
) -> Option<Vec<u8>> {
    let alt_prefix = modifiers.alt() && alt_sends_escape;
    match named {
        Named::Enter if location == Location::Numpad && app_keypad => Some(b"\x1bOM".to_vec()),
        Named::Enter => Some(prefixed(vec![b'\r'], alt_prefix)),
        Named::Tab if modifiers.shift() => Some(b"\x1b[Z".to_vec()),
        Named::Tab => Some(prefixed(vec![b'\t'], alt_prefix)),
        Named::Backspace => Some(prefixed(
            vec![if modifiers.control() { 0x08 } else { 0x7f }],
            alt_prefix,
        )),
        Named::Escape => Some(vec![0x1b]),
        Named::Space => Some(prefixed(vec![b' '], alt_prefix)),
        Named::ArrowUp => Some(cursor_key('A', 'A', modifiers, app_cursor)),
        Named::ArrowDown => Some(cursor_key('B', 'B', modifiers, app_cursor)),
        Named::ArrowRight => Some(cursor_key('C', 'C', modifiers, app_cursor)),
        Named::ArrowLeft => Some(cursor_key('D', 'D', modifiers, app_cursor)),
        Named::Home => Some(cursor_key('H', 'H', modifiers, app_cursor)),
        Named::End => Some(cursor_key('F', 'F', modifiers, app_cursor)),
        Named::Insert => Some(csi_tilde(2, modifiers)),
        Named::Delete => Some(csi_tilde(3, modifiers)),
        Named::PageUp => Some(csi_tilde(5, modifiers)),
        Named::PageDown => Some(csi_tilde(6, modifiers)),
        Named::F1 | Named::F2 | Named::F3 | Named::F4 => {
            let final_char = match named {
                Named::F1 => 'P',
                Named::F2 => 'Q',
                Named::F3 => 'R',
                _ => 'S',
            };
            if modifier_parameter(modifiers) > 1 {
                Some(format!("\x1b[1;{}{final_char}", modifier_parameter(modifiers)).into_bytes())
            } else {
                Some(format!("\x1bO{final_char}").into_bytes())
            }
        }
        Named::F5
        | Named::F6
        | Named::F7
        | Named::F8
        | Named::F9
        | Named::F10
        | Named::F11
        | Named::F12 => {
            let number = match named {
                Named::F5 => 15,
                Named::F6 => 17,
                Named::F7 => 18,
                Named::F8 => 19,
                Named::F9 => 20,
                Named::F10 => 21,
                Named::F11 => 23,
                _ => 24,
            };
            Some(csi_tilde(number, modifiers))
        }
        _ => None,
    }
}

fn prefixed(mut bytes: Vec<u8>, prefix: bool) -> Vec<u8> {
    if prefix {
        bytes.insert(0, 0x1b);
    }
    bytes
}

fn encode_control_char(character: char) -> Option<u8> {
    let lower = character.to_ascii_lowercase();
    Some(match lower {
        '@' | ' ' => 0x00,
        'a'..='z' => (lower as u8) - b'a' + 1,
        '[' => 0x1b,
        '\\' => 0x1c,
        ']' => 0x1d,
        '^' => 0x1e,
        '_' => 0x1f,
        '?' => 0x7f,
        _ => return None,
    })
}

fn encode_keypad_character(character: &str) -> Option<Vec<u8>> {
    let final_char = match character {
        "0" => 'p',
        "1" => 'q',
        "2" => 'r',
        "3" => 's',
        "4" => 't',
        "5" => 'u',
        "6" => 'v',
        "7" => 'w',
        "8" => 'x',
        "9" => 'y',
        "." => 'n',
        "*" => 'j',
        "+" => 'k',
        "-" => 'm',
        "/" => 'o',
        _ => return None,
    };
    Some(format!("\x1bO{final_char}").into_bytes())
}

/// Encodes an iced key press for the PTY (`None` for unknown or unhandled keys).
pub fn encode_key(
    key: &Key,
    location: Location,
    modifiers: Modifiers,
    text: Option<&str>,
    modes: TermMode,
    alt_sends_escape: bool,
) -> Option<Vec<u8>> {
    if modifiers.logo() {
        return None;
    }
    let app_cursor = modes.contains(TermMode::APP_CURSOR);
    let app_keypad = modes.contains(TermMode::APP_KEYPAD);
    match key.as_ref() {
        Key::Named(named) => encode_named(
            named,
            location,
            modifiers,
            app_cursor,
            app_keypad,
            alt_sends_escape,
        ),
        Key::Character(character) => {
            if location == Location::Numpad
                && app_keypad
                && let Some(bytes) = encode_keypad_character(character)
            {
                return Some(bytes);
            }
            let base = match text {
                Some(text) if !text.is_empty() => text,
                _ => character,
            };
            if modifiers.control() {
                let first = base.chars().next()?;
                let control = encode_control_char(first)?;
                let mut bytes = vec![control];
                if modifiers.alt() && alt_sends_escape {
                    bytes.insert(0, 0x1b);
                }
                return Some(bytes);
            }
            let mut bytes = base.as_bytes().to_vec();
            if modifiers.alt() && alt_sends_escape {
                bytes.insert(0, 0x1b);
            }
            Some(bytes)
        }
        Key::Unidentified => None,
    }
}

/// Encodes committed text (including IME commits) as UTF-8 to the PTY.
pub fn encode_text(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() {
        None
    } else {
        Some(text.as_bytes().to_vec())
    }
}

/// Encodes clipboard paste contents, optionally wrapped in bracketed-paste
/// markers when DEC mode 2004 is active.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut bytes = Vec::with_capacity(text.len() + 12);
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        bytes
    } else {
        text.as_bytes().to_vec()
    }
}

/// Encodes focus in/out reporting when mode 1004 is enabled.
pub fn encode_focus(focused: bool, modes: TermMode) -> Option<Vec<u8>> {
    if modes.contains(TermMode::FOCUS_IN_OUT) {
        Some(if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReport {
    pub col: usize,
    pub row: usize,
    pub button: Option<MouseButton>,
    pub pressed: bool,
    pub motion: bool,
}

impl MouseReport {
    fn button_code(self) -> u8 {
        match self.button {
            Some(MouseButton::Left) => 0,
            Some(MouseButton::Middle) => 1,
            Some(MouseButton::Right) => 2,
            Some(MouseButton::WheelUp) => 64,
            Some(MouseButton::WheelDown) => 65,
            None => 3,
        }
    }
}

fn mouse_modifier_code(modifiers: Modifiers) -> u8 {
    u8::from(modifiers.shift()) * 4
        + u8::from(modifiers.alt()) * 8
        + u8::from(modifiers.control()) * 16
}

/// Encodes a mouse press/release/motion/wheel event according to the active
/// terminal mouse mode (SGR 1006, UTF-8 1005, or classic X10-style reporting).
pub fn encode_mouse(modes: TermMode, report: MouseReport, modifiers: Modifiers) -> Option<Vec<u8>> {
    if !modes.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    if report.motion {
        let motion_allowed = modes.contains(TermMode::MOUSE_MOTION)
            || (modes.contains(TermMode::MOUSE_DRAG) && report.pressed && report.button.is_some());
        if !motion_allowed {
            return None;
        }
    }
    let sgr = modes.contains(TermMode::SGR_MOUSE);
    let mut code = if !sgr && !report.pressed && !report.motion {
        3
    } else {
        report.button_code()
    };
    if report.motion {
        code += 32;
    }
    code += mouse_modifier_code(modifiers);
    let col = report.col.saturating_add(1);
    let row = report.row.saturating_add(1);

    if sgr {
        let final_char = if report.pressed { 'M' } else { 'm' };
        Some(format!("\x1b[<{code};{col};{row}{final_char}").into_bytes())
    } else {
        if report.motion {
            return None;
        }
        let mut bytes = b"\x1b[M".to_vec();
        let encode_value = |value: usize, bytes: &mut Vec<u8>| {
            if modes.contains(TermMode::UTF8_MOUSE)
                && value > 0x7f
                && let Ok(character) = char::try_from(value as u32)
            {
                let mut buffer = [0u8; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
                return;
            }
            bytes.push((value.min(0xff)) as u8);
        };
        bytes.push(32u8.saturating_add(code));
        encode_value(col.saturating_add(32), &mut bytes);
        encode_value(row.saturating_add(32), &mut bytes);
        Some(bytes)
    }
}

/// Formats a window size request response callback or tests helper; kept
/// public for encoding tests involving application cursor modes.
pub fn mode_cursor_sequence(
    modes: TermMode,
    modifiers: Modifiers,
    named: Named,
) -> Option<Vec<u8>> {
    encode_named(
        named,
        Location::Standard,
        modifiers,
        modes.contains(TermMode::APP_CURSOR),
        modes.contains(TermMode::APP_KEYPAD),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_keybindings;

    fn key(value: &str) -> Key {
        Key::Character(value.into())
    }

    fn encode(key_value: &Key, modifiers: Modifiers) -> Option<Vec<u8>> {
        encode_key(
            key_value,
            Location::Standard,
            modifiers,
            None,
            TermMode::default(),
            true,
        )
    }

    /// REQ: FR-TERM-007/013 — control/alt/utf8/IME input encoding and -e
    /// no-shell semantics are pure byte encodings.
    #[test]
    fn encodes_characters_and_controls() {
        assert_eq!(encode(&key("a"), Modifiers::NONE), Some(b"a".to_vec()));
        assert_eq!(
            encode_key(
                &key("a"),
                Location::Standard,
                Modifiers::SHIFT,
                Some("A"),
                TermMode::default(),
                true
            ),
            Some(b"A".to_vec())
        );
        assert_eq!(
            encode(&key("あ"), Modifiers::NONE),
            Some("あ".as_bytes().to_vec())
        );
        assert_eq!(encode(&key("a"), Modifiers::CTRL), Some(vec![0x01]));
        assert_eq!(
            encode(&key("c"), Modifiers::CTRL | Modifiers::SHIFT),
            Some(vec![0x03])
        );
        assert_eq!(encode(&key("["), Modifiers::CTRL), Some(vec![0x1b]));
        assert_eq!(encode(&key("あ"), Modifiers::CTRL), None);
        assert_eq!(encode(&key("a"), Modifiers::ALT), Some(b"\x1ba".to_vec()));
        assert_eq!(
            encode_key(
                &key("a"),
                Location::Standard,
                Modifiers::ALT,
                Some("a"),
                TermMode::default(),
                false
            ),
            Some(b"a".to_vec())
        );
        assert_eq!(
            encode_key(
                &key("x"),
                Location::Standard,
                Modifiers::LOGO,
                Some("x"),
                TermMode::default(),
                true
            ),
            None
        );
        assert_eq!(encode_text("日本語"), Some("日本語".as_bytes().to_vec()));
        assert_eq!(encode_text(""), None);
        assert_eq!(
            encode(&key("x"), Modifiers::CTRL | Modifiers::ALT),
            Some(vec![0x1b, 0x18])
        );
    }

    /// REQ: FR-TERM-007 — named keys, DECCKM application cursor mode, keypad
    /// application mode, F1-F12 modifiers, and BackTab.
    #[test]
    fn encodes_named_keys_and_modes() {
        assert_eq!(
            encode_key(
                &Key::Named(Named::Enter),
                Location::Standard,
                Modifiers::NONE,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::ArrowUp),
                Location::Standard,
                Modifiers::NONE,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::ArrowUp),
                Location::Standard,
                Modifiers::NONE,
                None,
                TermMode::APP_CURSOR | TermMode::SHOW_CURSOR,
                true
            ),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::ArrowLeft),
                Location::Standard,
                Modifiers::CTRL,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::Home),
                Location::Standard,
                Modifiers::NONE,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[H".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::PageDown),
                Location::Standard,
                Modifiers::SHIFT,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[6;2~".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::F5),
                Location::Standard,
                Modifiers::NONE,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::F12),
                Location::Standard,
                Modifiers::CTRL,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[24;5~".to_vec())
        );
        assert_eq!(
            encode_key(
                &Key::Named(Named::Tab),
                Location::Standard,
                Modifiers::SHIFT,
                None,
                TermMode::default(),
                true
            ),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            encode_key(
                &key("7"),
                Location::Numpad,
                Modifiers::NONE,
                Some("7"),
                TermMode::APP_KEYPAD,
                true
            ),
            Some(b"\x1bOw".to_vec())
        );
        assert_eq!(
            encode_key(
                &key("7"),
                Location::Numpad,
                Modifiers::NONE,
                Some("7"),
                TermMode::default(),
                true
            ),
            Some(b"7".to_vec())
        );
        let _ = mode_cursor_sequence;
    }

    /// REQ: FR-TERM-007/008 — paste bracket markers, focus reporting, and
    /// mouse SGR/UTF-8/classic modes.
    #[test]
    fn encodes_paste_focus_and_mouse() {
        assert_eq!(encode_paste("hi", false), b"hi".to_vec());
        assert_eq!(encode_paste("hi", true), b"\x1b[200~hi\x1b[201~".to_vec());
        assert_eq!(
            encode_focus(true, TermMode::FOCUS_IN_OUT),
            Some(b"\x1b[I".to_vec())
        );
        assert_eq!(
            encode_focus(false, TermMode::FOCUS_IN_OUT),
            Some(b"\x1b[O".to_vec())
        );
        assert_eq!(encode_focus(true, TermMode::default()), None);

        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let press = MouseReport {
            col: 4,
            row: 2,
            button: Some(MouseButton::Left),
            pressed: true,
            motion: false,
        };
        assert_eq!(
            encode_mouse(sgr, press, Modifiers::NONE),
            Some(b"\x1b[<0;5;3M".to_vec())
        );
        let release = MouseReport {
            pressed: false,
            ..press
        };
        assert_eq!(
            encode_mouse(sgr, release, Modifiers::CTRL),
            Some(b"\x1b[<16;5;3m".to_vec())
        );
        let wheel = MouseReport {
            button: Some(MouseButton::WheelUp),
            ..press
        };
        assert_eq!(
            encode_mouse(sgr, wheel, Modifiers::NONE),
            Some(b"\x1b[<64;5;3M".to_vec())
        );
        let motion = MouseReport {
            motion: true,
            button: None,
            pressed: true,
            ..press
        };
        assert_eq!(
            encode_mouse(sgr | TermMode::MOUSE_MOTION, motion, Modifiers::NONE),
            Some(b"\x1b[<35;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(sgr | TermMode::MOUSE_REPORT_CLICK, motion, Modifiers::NONE),
            None
        );
        let drag_motion = MouseReport {
            motion: true,
            button: Some(MouseButton::Left),
            pressed: true,
            ..press
        };
        assert_eq!(
            encode_mouse(sgr | TermMode::MOUSE_DRAG, drag_motion, Modifiers::NONE),
            Some(b"\x1b[<32;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(
                sgr | TermMode::MOUSE_DRAG,
                MouseReport {
                    pressed: false,
                    ..drag_motion
                },
                Modifiers::NONE
            ),
            None
        );

        let classic = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(
            encode_mouse(classic, press, Modifiers::NONE),
            Some(b"\x1b[M\x20\x25\x23".to_vec())
        );
        assert_eq!(
            encode_mouse(classic, release, Modifiers::NONE),
            Some(b"\x1b[M\x23\x25\x23".to_vec())
        );
        assert_eq!(
            encode_mouse(TermMode::default(), press, Modifiers::NONE),
            None
        );
        assert_eq!(
            encode_mouse(
                classic | TermMode::UTF8_MOUSE,
                MouseReport { col: 200, ..press },
                Modifiers::NONE
            ),
            {
                let mut expected = b"\x1b[M\x20".to_vec();
                let mut buffer = [0u8; 4];
                let ch = char::from_u32(200 + 1 + 32).unwrap();
                expected.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
                expected.extend_from_slice(b"\x23");
                Some(expected)
            }
        );
    }

    /// REQ: FR-TERM-016 — default configured shortcuts match case-insensitive
    /// keys with exact modifiers, and empty disabled chords are ignored.
    #[test]
    fn matches_configured_shortcuts() {
        let bindings = default_keybindings();
        assert_eq!(
            match_keybinding(&bindings, &key("T"), Modifiers::CTRL | Modifiers::SHIFT),
            Some(KeyAction::NewTab)
        );
        assert_eq!(
            match_keybinding(&bindings, &Key::Named(Named::PageDown), Modifiers::CTRL),
            Some(KeyAction::NextTab)
        );
        assert_eq!(
            match_keybinding(
                &bindings,
                &Key::Named(Named::ArrowLeft),
                Modifiers::CTRL | Modifiers::SHIFT
            ),
            Some(KeyAction::FocusPaneLeft)
        );
        assert_eq!(
            match_keybinding(&bindings, &key("c"), Modifiers::CTRL),
            None
        );
        let mut disabled = bindings;
        disabled.insert("copy".to_owned(), String::new());
        assert_eq!(
            match_keybinding(&disabled, &key("C"), Modifiers::CTRL | Modifiers::SHIFT),
            None
        );
        assert_eq!(
            match_keybinding(&disabled, &key("V"), Modifiers::CTRL | Modifiers::SHIFT),
            Some(KeyAction::Paste)
        );
    }
}
