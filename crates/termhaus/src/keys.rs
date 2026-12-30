//! Translates key presses into the bytes that a terminal sends to its programs, following xterm.

use gpui::{Keystroke, Modifiers};

/// Returns the bytes for a key press, or `None` if it isn't for the shell: plain text arrives later
/// as characters, and the rest belongs to the window or to Windows.
pub fn encode(keystroke: &Keystroke, application_cursor: bool) -> Option<Vec<u8>> {
    let Modifiers {
        control,
        alt,
        shift,
        platform,
        ..
    } = keystroke.modifiers;
    if platform {
        return None;
    }

    let key = keystroke.key.as_str();
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
    let plain = modifier == 1;
    // `ESC [ 1 ; modifier final`, whose short form depends on the key.
    let letter = |short: &str, last: char| {
        Some(if plain {
            format!("\x1b{short}{last}").into_bytes()
        } else {
            format!("\x1b[1;{modifier}{last}").into_bytes()
        })
    };
    let cursor = |last| letter(if application_cursor { "O" } else { "[" }, last);
    let number = |number: u8| {
        Some(if plain {
            format!("\x1b[{number}~").into_bytes()
        } else {
            format!("\x1b[{number};{modifier}~").into_bytes()
        })
    };
    let with_alt = |byte: u8| Some(if alt { vec![0x1b, byte] } else { vec![byte] });

    match key {
        // Close the window and open its menu.
        "f4" | "space" if alt && !control => None,
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "end" => cursor('F'),
        "home" => cursor('H'),
        "f1" => letter("O", 'P'),
        "f2" => letter("O", 'Q'),
        "f3" => letter("O", 'R'),
        "f4" => letter("O", 'S'),
        "insert" => number(2),
        "delete" => number(3),
        "pageup" => number(5),
        "pagedown" => number(6),
        "f5" => number(15),
        "f6" => number(17),
        "f7" => number(18),
        "f8" => number(19),
        "f9" => number(20),
        "f10" => number(21),
        "f11" => number(23),
        "f12" => number(24),
        "enter" => with_alt(b'\r'),
        "escape" => with_alt(0x1b),
        // PSReadLine and most line editors delete a word with Ctrl+W, and don't tell
        // Ctrl+Backspace from Backspace.
        "backspace" => with_alt(if control { 0x17 } else { 0x7f }),
        "tab" if control => None,
        "tab" if shift => Some(b"\x1b[Z".to_vec()),
        "tab" => with_alt(b'\t'),
        "space" if control => with_alt(0),
        _ if control => {
            // Ctrl+Shift+letter must not act like Ctrl+letter: whoever tries to copy with
            // Ctrl+Shift+C doesn't want to interrupt the program.
            let byte = if shift { None } else { control_code(key) };
            with_alt(byte?)
        }
        _ if alt => {
            let text = keystroke.key_char.as_deref().unwrap_or(key);
            // Longer names are keys without text, such as the one that opens the context menu.
            (text.chars().count() == 1).then(|| format!("\x1b{text}").into_bytes())
        }
        _ => None,
    }
}

/// The control character of Ctrl plus a key.
fn control_code(key: &str) -> Option<u8> {
    match key.as_bytes() {
        &[letter @ b'a'..=b'z'] => Some(letter & 0x1f),
        b"@" => Some(0x00),
        b"[" => Some(0x1b),
        b"\\" => Some(0x1c),
        b"]" => Some(0x1d),
        b"^" => Some(0x1e),
        b"_" | b"/" => Some(0x1f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses `ctrl-shift-a`, with the text of the key after `->` if it has one.
    fn press(keystroke: &'static str) -> Option<String> {
        press_in(keystroke, false)
    }

    fn press_in(keystroke: &'static str, application_cursor: bool) -> Option<String> {
        let keystroke = Keystroke::parse(keystroke).unwrap();
        let bytes = encode(&keystroke, application_cursor)?;
        Some(String::from_utf8(bytes).unwrap())
    }

    fn sends(expected: &str) -> Option<String> {
        Some(expected.to_owned())
    }

    #[test]
    fn leaves_plain_text_to_the_character_input() {
        for key in ["a", "shift-a", "1", "space", "shift-space", "ñ"] {
            assert_eq!(press(key), None, "{key}");
        }
    }

    #[test]
    fn leaves_system_shortcuts_to_windows() {
        for key in ["alt-f4", "alt-space", "win-v", "win-left"] {
            assert_eq!(press(key), None, "{key}");
        }
    }

    #[test]
    fn encodes_editing_keys() {
        assert_eq!(press("enter"), sends("\r"));
        assert_eq!(press("alt-enter"), sends("\x1b\r"));
        assert_eq!(press("backspace"), sends("\x7f"));
        assert_eq!(press("ctrl-backspace"), sends("\x17"));
        assert_eq!(press("tab"), sends("\t"));
        assert_eq!(press("shift-tab"), sends("\x1b[Z"));
        assert_eq!(press("escape"), sends("\x1b"));
        assert_eq!(press("delete"), sends("\x1b[3~"));
        assert_eq!(press("ctrl-delete"), sends("\x1b[3;5~"));
        assert_eq!(press("shift-insert"), sends("\x1b[2;2~"));
        assert_eq!(press("pageup"), sends("\x1b[5~"));
        assert_eq!(press("pagedown"), sends("\x1b[6~"));
    }

    #[test]
    fn encodes_cursor_keys_in_both_modes() {
        assert_eq!(press("up"), sends("\x1b[A"));
        assert_eq!(press("home"), sends("\x1b[H"));
        assert_eq!(press_in("up", true), sends("\x1bOA"));
        assert_eq!(press_in("end", true), sends("\x1bOF"));
        // With modifiers there is a single form.
        assert_eq!(press("ctrl-left"), sends("\x1b[1;5D"));
        assert_eq!(press_in("ctrl-left", true), sends("\x1b[1;5D"));
        assert_eq!(press("ctrl-alt-shift-right"), sends("\x1b[1;8C"));
    }

    #[test]
    fn encodes_function_keys() {
        assert_eq!(press("f1"), sends("\x1bOP"));
        assert_eq!(press("shift-f1"), sends("\x1b[1;2P"));
        assert_eq!(press("f4"), sends("\x1bOS"));
        assert_eq!(press("f5"), sends("\x1b[15~"));
        assert_eq!(press("f12"), sends("\x1b[24~"));
        assert_eq!(press("ctrl-f5"), sends("\x1b[15;5~"));
    }

    #[test]
    fn encodes_control_characters() {
        assert_eq!(press("ctrl-c"), sends("\x03"));
        assert_eq!(press("ctrl-z"), sends("\x1a"));
        assert_eq!(press("ctrl-space"), sends("\0"));
        assert_eq!(press("ctrl-["), sends("\x1b"));
        assert_eq!(press("ctrl-alt-c"), sends("\x1b\x03"));
        assert_eq!(press("ctrl-1"), None);
    }

    #[test]
    fn does_not_interrupt_on_the_copy_shortcut() {
        assert_eq!(press("ctrl-shift-c"), None);
        assert_eq!(press("ctrl-shift-v"), None);
    }

    #[test]
    fn prefixes_alt_with_escape() {
        assert_eq!(press("alt-b"), sends("\x1bb"));
        assert_eq!(press("alt-."), sends("\x1b."));
        let shifted = Keystroke {
            key_char: Some("B".into()),
            ..Keystroke::parse("alt-shift-b").unwrap()
        };
        assert_eq!(encode(&shifted, false), Some(b"\x1bB".to_vec()));
        assert_eq!(press("alt-menu"), None);
    }
}
