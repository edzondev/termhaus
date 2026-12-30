//! Limits what programs can make the terminal remember.
//!
//! `alacritty_terminal` collects a title until it ends and every combining mark in its cell, however
//! many there are. A few lines of output would be enough to fill the memory.

use unicode_width::UnicodeWidthChar;

/// The longest sequence of numbers, such as a color. In bytes. The terminal ignores the ones with
/// more than 32 numbers, of up to 5 digits.
const MAX_SEQUENCE: usize = 256;
/// The longest command, such as a link. In bytes.
const MAX_COMMAND: usize = 4096;
/// The longest title. In bytes. The terminal can remember thousands of them.
const MAX_TITLE: usize = 1024;
/// Combining marks per character. No language comes close.
const MAX_MARKS: usize = 9;
/// The digits of how many times a character can be repeated. No screen has a thousand columns.
const MAX_REPEAT: usize = 3;

const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1A;
const ESC: u8 = 0x1B;

/// Passes on the output of programs, except what goes over the limits.
///
/// The output can be split anywhere. What is not complete waits here for the rest, so the terminal
/// always gets whole characters and sequences.
#[derive(Default)]
pub struct Limiter {
    state: State,
    /// The start of a sequence or, between sequences, of a character.
    held: Vec<u8>,
    /// How many marks fit in the character that the next one goes to.
    marks_left: usize,
    /// Whether the last character is a mark, even if it didn't fit.
    ends_in_mark: bool,
    /// Whether the lines don't wrap.
    no_wrap: bool,
    /// Whether the cursor has ever gone back by tabs.
    went_back: bool,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Text,
    /// After ESC, which starts all sequences.
    Escape,
    /// A control sequence (CSI): numbers up to a letter.
    Control,
    /// An operating system command (OSC): text up to a terminator.
    Command,
    /// Other sequences with text (DCS, SOS, PM and APC). The terminal has no use for them.
    Unused,
}

impl Limiter {
    pub fn pass(&mut self, input: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(self.held.len() + input.len());
        let joined;
        let mut input = input;
        if matches!(self.state, State::Text) && !self.held.is_empty() {
            joined = [&self.held, input].concat();
            input = &joined;
            self.held.clear();
        }
        while let [byte, rest @ ..] = input {
            if matches!(self.state, State::Text) && *byte != ESC {
                let end = input.iter().position(|&byte| byte == ESC);
                let (mut text, rest) = input.split_at(end.unwrap_or(input.len()));
                if rest.is_empty() {
                    let incomplete;
                    (text, incomplete) = split_incomplete(text);
                    self.held.extend_from_slice(incomplete);
                }
                self.pass_text(text, &mut output);
                input = rest;
            } else {
                self.pass_sequence(*byte, &mut output);
                input = rest;
            }
        }
        output
    }

    fn pass_text(&mut self, text: &[u8], output: &mut Vec<u8>) {
        // Invalid text is replaced here. If the terminal got it as it is, two pieces around a
        // sequence that is left out could add up to a mark that nobody counted.
        for character in String::from_utf8_lossy(text).chars() {
            if self.admits(character) {
                output.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }

    /// Whether there is room for a character, which is then taken.
    fn admits(&mut self, character: char) -> bool {
        match character.width() {
            // A control. It can move the cursor to a character that already has marks.
            None => self.marks_left = 0,
            Some(0) => {
                self.ends_in_mark = true;
                if self.marks_left == 0 {
                    return false;
                }
                self.marks_left -= 1;
            }
            Some(width) => {
                // Marks can go to another character if the line has ended and doesn't wrap: when the
                // terminal ignores a wide one, and after going back by tabs from there.
                let misplaced = self.no_wrap && (width > 1 || self.went_back);
                self.marks_left = if misplaced { 0 } else { MAX_MARKS };
                self.ends_in_mark = false;
            }
        }
        true
    }

    /// Takes a byte of a sequence, by the same rules as the terminal.
    fn pass_sequence(&mut self, byte: u8, output: &mut Vec<u8>) {
        match (self.state, byte) {
            (State::Command, BEL | CAN | SUB) => {
                self.finish_command(&[byte], output);
                self.state = State::Text;
            }
            (state, ESC) => {
                if matches!(state, State::Command) {
                    // The usual terminator is ESC and a backslash, but the terminal doesn't wait
                    // for the second.
                    self.finish_command(b"\x1b\\", output);
                }
                self.held.clear();
                self.held.push(ESC);
                self.state = State::Escape;
            }
            (_, CAN | SUB) => {
                self.held.clear();
                self.state = State::Text;
            }
            (State::Command, _) => self.hold(byte, MAX_COMMAND),
            (State::Unused, _) => {}
            // Controls take effect even in the middle of a sequence.
            (_, 0x00..=0x1F) => {
                self.marks_left = 0;
                output.push(byte);
            }
            // These are ignored there.
            (_, 0x7F..) => {}
            (State::Escape, b'[') if self.held.len() == 1 => {
                self.held.push(byte);
                self.state = State::Control;
            }
            (State::Escape, b']') if self.held.len() == 1 => {
                self.held.push(byte);
                self.state = State::Command;
            }
            (State::Escape, b'P' | b'X' | b'^' | b'_') if self.held.len() == 1 => {
                self.held.clear();
                self.state = State::Unused;
            }
            (State::Escape, 0x20..=0x2F) | (State::Control, 0x20..=0x3F) => {
                self.hold(byte, MAX_SEQUENCE);
            }
            _ => {
                self.hold(byte, MAX_SEQUENCE);
                self.finish_sequence(output);
                self.state = State::Text;
            }
        }
    }

    /// Goes over the limit by one byte at most, to know that it has been exceeded.
    fn hold(&mut self, byte: u8, max: usize) {
        if self.held.len() <= max {
            self.held.push(byte);
        }
    }

    fn finish_command(&mut self, terminator: &[u8], output: &mut Vec<u8>) {
        if let [ESC, b']', b'0' | b'2', b';', title @ ..] = &self.held[..] {
            let start = self.held.len() - title.len();
            self.held.truncate(start + cut(title, MAX_TITLE));
        }
        if self.held.len() <= MAX_COMMAND {
            output.extend_from_slice(&self.held);
            output.extend_from_slice(terminator);
        }
        self.held.clear();
    }

    fn finish_sequence(&mut self, output: &mut Vec<u8>) {
        if self.held.len() <= MAX_SEQUENCE && self.admits_sequence() {
            output.extend_from_slice(&self.held);
        }
        self.held.clear();
    }

    fn admits_sequence(&mut self) -> bool {
        match &self.held[..] {
            // The end of a command, which has already been passed on with it.
            b"\x1b\\" => return false,
            // Repeats the last character, up to 65535 times. A few of these would keep the terminal
            // busy for seconds.
            [ESC, b'[', count @ .., b'b'] if self.ends_in_mark || count.len() > MAX_REPEAT => {
                return false;
            }
            // These don't move the cursor, and some programs write them between a character and its
            // marks: the colors, what erases the rest of the line and what hides the cursor.
            [ESC, b'[', .., b'm' | b'K'] | b"\x1b[?25l" | b"\x1b[?25h" => return true,
            [ESC, b'[', b'?', modes @ .., b'l'] => {
                let mut modes = modes.split(|byte| b";:".contains(byte));
                self.no_wrap |= modes.any(|mode| number(mode) == Some(7));
            }
            b"\x1b[?7h" => self.no_wrap = false,
            [ESC, b'[', .., b'Z'] => self.went_back = true,
            // Resets the terminal.
            b"\x1bc" => (self.no_wrap, self.went_back) = (false, false),
            _ => {}
        }
        // After any other, the next mark can go to a character that already has some.
        self.marks_left = 0;
        true
    }
}

/// Separates the last character of a text if it is not complete.
fn split_incomplete(text: &[u8]) -> (&[u8], &[u8]) {
    let tail = text.len().saturating_sub(3);
    let last = text[tail..].iter().rposition(|&byte| byte >= 0xC0);
    let (before, last) = text.split_at(last.map_or(text.len(), |last| tail + last));
    match std::str::from_utf8(last) {
        Err(error) if error.error_len().is_none() => (before, last),
        _ => (text, &[]),
    }
}

/// The length of a text without what goes over a limit. It doesn't split characters.
fn cut(text: &[u8], max: usize) -> usize {
    if text.len() <= max {
        return text.len();
    }
    // All the bytes of a character but the first look like this.
    let continues = |index: &usize| text[*index] & 0xC0 == 0x80;
    (0..=max).rev().find(|index| !continues(index)).unwrap_or(0)
}

fn number(digits: &[u8]) -> Option<u16> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term, test::TermSize},
        vte::ansi::{Processor, StdSyncHandler},
    };

    use super::*;

    const COLUMNS: usize = 20;

    fn pass<'a>(pieces: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
        let mut limiter = Limiter::default();
        let output = pieces.into_iter().flat_map(|piece| limiter.pass(piece));
        output.collect()
    }

    /// The screen of a terminal without limits.
    fn screen(output: &[u8]) -> Term<VoidListener> {
        let size = TermSize::new(COLUMNS, 4);
        let mut screen = Term::new(Config::default(), &size, VoidListener);
        Processor::<StdSyncHandler>::new().advance(&mut screen, output);
        screen
    }

    fn most_marks_in_a_cell(screen: &Term<VoidListener>) -> usize {
        let cells = screen.grid().display_iter();
        let marks = cells.map(|cell| cell.zerowidth().map_or(0, <[char]>::len));
        marks.max().unwrap()
    }

    fn assert_unchanged(output: &[u8]) {
        assert_eq!(pass([output]), output);
        assert_eq!(pass(output.chunks(1)), output);
        for middle in 1..output.len() {
            let (start, end) = output.split_at(middle);
            assert_eq!(pass([start, end]), output, "split at {middle}");
        }
    }

    #[test]
    fn leaves_normal_output_as_it_is_however_it_is_split() {
        let output = concat!(
            "\x1b[38;2;10;20;30mñandú 漢字 😀\x1b[m\r\n\t\x07",
            // Marks, also with what some programs write before them.
            "e\u{301}\x1b[31m\u{302}\x1b[K\x1b[?25l\u{303}\x1b[?25h👩\u{200d}👧",
            "\x1b]0;título\x07\x1b]2;another\x1b\\",
            "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\",
            "\x1b[2;3H\x1b[?1049h\x1b(0q\x1b(B\x1b7\x1b8\x1bM-\x1b[80b",
        );
        assert_unchanged(output.as_bytes());
    }

    #[test]
    fn does_not_put_together_what_was_apart() {
        // The two bytes of a mark, around a sequence that the terminal doesn't get.
        assert_eq!(
            pass([&b"\xcc\x1bPdata\x1b\\\x81"[..]]),
            "\u{fffd}\u{fffd}".as_bytes()
        );
    }

    #[test]
    fn cuts_long_titles_between_characters() {
        let title = |repeated| format!("\x1b]0;a{}\x07", "ñ".repeat(repeated)).into_bytes();
        let cut = title((MAX_TITLE - 1) / 2);

        for repeated in [MAX_TITLE / 2, MAX_COMMAND, 100 * MAX_COMMAND] {
            let title = title(repeated);
            assert_eq!(pass([&title[..]]), cut);
            assert_eq!(pass(title.chunks(1000)), cut);
        }
    }

    #[test]
    fn forgets_what_does_not_end_in_time() {
        for (start, content, end) in [
            ("\x1b]8;;", "link", "\x1b\\"),
            ("\x1b]52;c;", "text", "\x07"),
            ("\x1b[", "1;", "m"),
            ("\x1b(", "  ", "0"),
            // These don't get to the terminal, however long they are.
            ("\x1bP", "data", "\x1b\\"),
            ("\x1bX", "data", "\x1b\\"),
            ("\x1b^", "data", "\x1b\\"),
            ("\x1b_", "data", "\x1b\\"),
        ] {
            let mut limiter = Limiter::default();
            assert_eq!(limiter.pass(start.as_bytes()), b"");
            for _ in 0..100 {
                assert_eq!(limiter.pass(content.repeat(1000).as_bytes()), b"");
                assert!(limiter.held.capacity() <= 2 * MAX_COMMAND);
            }
            let rest = format!("{end}after");
            assert_eq!(limiter.pass(rest.as_bytes()), b"after", "{start:?}");
        }
    }

    #[test]
    fn limits_how_many_times_a_character_is_repeated() {
        assert_unchanged(b"x\x1b[999b");
        assert_eq!(pass([&b"x\x1b[1000b"[..]]), b"x");
    }

    #[test]
    fn there_is_no_way_to_pile_up_marks() {
        let marks = |count| "\u{301}".repeat(count);
        for output in [
            format!("e{}", marks(100)),
            format!("e{}", "\u{301}\x1b[m\x1b[K\x1b]0;\x07".repeat(100)),
            format!("e{}", "\u{301}\x18\x1b[1\x1a".repeat(100)),
            // The terminal repeats the last character.
            format!("e{}\x1b[100b", marks(1)),
            format!("e{}\x1b[100b", marks(MAX_MARKS)),
            // Back to the same one.
            format!("e\x1b[1;2H{}", marks(MAX_MARKS)).repeat(2),
            format!("e{0}\x1b[D\x1b[C{0}", marks(MAX_MARKS)),
            format!("e{0}\x08\t\x1b[1;2H{0}", marks(MAX_MARKS)),
            format!("e{0}\x1b7\x1b8{0}", marks(MAX_MARKS)),
            format!("e{0}\x1b[1\r;2H{0}", marks(MAX_MARKS)),
            // A wide character that doesn't fit is not written.
            format!("\x1b[?7l\x1b[1;{COLUMNS}He{0}漢{0}", marks(MAX_MARKS)),
            format!("\x1b[?25;7l\x1b[1;{COLUMNS}He{0}漢{0}", marks(MAX_MARKS)),
            // After this, marks go to the cell that follows their character.
            format!(
                "\x1b[?7l\x1b[1;{COLUMNS}He{0}{0}",
                format!("\x1b[Ze{}", marks(MAX_MARKS))
            ),
            format!(
                "\x1b[1;{COLUMNS}He\x1b[Z\x1b[?7l\x1b7{0}{0}",
                format!("e{}\x1b8", marks(MAX_MARKS))
            ),
        ] {
            let unlimited = most_marks_in_a_cell(&screen(output.as_bytes()));
            let limited = most_marks_in_a_cell(&screen(&pass([output.as_bytes()])));
            assert!(unlimited > MAX_MARKS, "{output:?} is no way to do it");
            assert!(limited <= MAX_MARKS, "{limited} marks after {output:?}");
        }
    }

    #[test]
    fn changes_nothing_but_the_marks_of_random_outputs() {
        // Separated by spaces.
        const PIECES: &[u8] =
            b"a bc \r \n \t \x08 \x07 \x18 \x1a \x7f \x1b \x1b\\ \\ [ ] ( P X ? ; \
            : 0 7 25 b m K l h H \x1b[C \x1b[D \x1b[99C \x1b[3b \x1b[?7l \x1b[?7h \x1b[32m \x1b[J \
            \x1b[4h \x1b]0; \x1b]8;;a \x1b_ \x1bc \x1bD \x1bM \x1b7 \x1b8 \x1b(0 \x1b(B \xcc\x81 \
            \xcc\x81\xcc\x82\xcc\x83\xcc\x84\xcc\x85 \xc2\x85 \xc3\xb1 \xe6\xbc\xa2 \
            \xf0\x9f\x98\x80 \xcc \xf0\x9f \xe6\xbc \xff";
        let pieces: Vec<&[u8]> = PIECES.split(|&byte| byte == b' ').collect();
        // They are the same ones every time.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        for _ in 0..3000 {
            let output = (0..random(60)).flat_map(|_| pieces[random(pieces.len())]);
            let output: Vec<u8> = output.copied().collect();
            let mut parts = Vec::new();
            let mut rest = &output[..];
            while !rest.is_empty() {
                let part;
                (part, rest) = rest.split_at(1 + random(rest.len()));
                parts.push(part);
            }

            let limited = pass([&output[..]]);

            let (expected, actual) = (screen(&output), screen(&limited));
            let output = output.escape_ascii();
            assert_eq!(pass(parts), limited, "{output}");
            assert_eq!(contents(&actual), contents(&expected), "{output}");
            assert!(most_marks_in_a_cell(&actual) <= MAX_MARKS, "{output}");
        }
    }

    /// Everything that a screen has, except for the marks.
    fn contents(screen: &Term<VoidListener>) -> impl Debug + PartialEq {
        let grid = screen.grid();
        let cells = grid.display_iter().map(|cell| {
            let link = cell.hyperlink().map(|link| link.uri().to_owned());
            (cell.c, cell.fg, cell.flags, link)
        });
        let cursor = (grid.cursor.point, grid.cursor.input_needs_wrap);
        (cells.collect::<Vec<_>>(), cursor, *screen.mode())
    }
}
