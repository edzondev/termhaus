//! A shell in a pseudo console, and the screen that its output draws.

use std::{
    io, mem, panic,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::Dimensions,
    sync::FairMutex,
    term::{self, Osc52, Term, color::Colors},
    tty,
};
use gpui::{Pixels, Size};

use crate::{describe, pty::Pty, theme};

/// How many queries can wait for an answer. A program can ask for the 256 colors of the palette at
/// once, but whoever sends many more is not going to read the answers.
const MAX_QUERIES: usize = 1024;

/// The size of the screen in cells, always within what the terminal and Windows accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    columns: u16,
    lines: u16,
    /// In device pixels, like the height.
    cell_width: u16,
    cell_height: u16,
}

impl GridSize {
    /// The cells that fit in an area. Every pixel takes `scale` device pixels.
    pub fn fit(area: Size<Pixels>, cell: Size<Pixels>, scale: f32) -> Self {
        let (columns, cell_width) = fit(area.width, cell.width, scale, term::MIN_COLUMNS);
        let (lines, cell_height) = fit(area.height, cell.height, scale, term::MIN_SCREEN_LINES);
        Self {
            columns,
            lines,
            cell_width,
            cell_height,
        }
    }
}

/// How many cells fit in a length, and the device pixels that each one takes.
fn fit(length: Pixels, cell: Pixels, scale: f32, min: usize) -> (u16, u16) {
    const MAX: u16 = i16::MAX as u16;
    // These conversions saturate, so any length is fine.
    let cells = (length / cell) as u16;
    let pixels = f32::from(cell * scale).round() as u16;
    let pixels = pixels.clamp(1, MAX);
    // The terminal multiplies both with 16 bits, to tell programs the size in pixels.
    let max = MAX.min(u16::MAX / pixels);
    (cells.clamp(min as u16, max), pixels)
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.lines.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

impl From<GridSize> for WindowSize {
    fn from(size: GridSize) -> Self {
        Self {
            num_lines: size.lines,
            num_cols: size.columns,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        }
    }
}

/// Gets a message when there is output, and closes when the session ends for any reason.
pub type Updates = async_channel::Receiver<()>;

/// Dropping it closes the pseudo console, which tells its programs to exit.
pub struct Session {
    screen: Arc<FairMutex<Term<Listener>>>,
    pty: EventLoopSender,
    queries: mpsc::Receiver<Event>,
    size: GridSize,
}

impl Session {
    /// Starts the first shell that works, or explains why none did.
    pub fn start_first(shells: &[PathBuf], size: GridSize) -> Result<(Self, Updates), String> {
        let mut failure = "Termhaus could not start PowerShell.".to_owned();
        for shell in shells {
            match Self::start(shell, &[], size) {
                Ok(session) => return Ok(session),
                // The console host of a failed start lives on, but the job ends it with Termhaus.
                Err(error) => {
                    failure += &format!("\n{}: {}", shell.display(), describe(&error));
                }
            }
        }
        Err(failure)
    }

    fn start(program: &Path, args: &[&str], size: GridSize) -> io::Result<(Self, Updates)> {
        let options = tty::Options {
            shell: Some(tty::Shell::new(
                quote(program)?,
                args.iter().map(|&arg| arg.to_owned()).collect(),
            )),
            env: [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
            ..Default::default()
        };
        // It panics if Windows refuses to create the pseudo console.
        let pty = panic::catch_unwind(|| tty::new(&options, size.into(), 0))
            .unwrap_or_else(|_| Err(io::Error::other("Windows refused the pseudo console")))?;

        let config = term::Config {
            // There is no way to scroll yet, so the lines that leave the screen are not kept.
            scrolling_history: 0,
            // Programs must not read or replace the clipboard on their own.
            osc52: Osc52::Disabled,
            ..Default::default()
        };
        let (asked, queries) = mpsc::sync_channel(MAX_QUERIES);
        let screen = Term::new(config, &size, Listener::Screen(asked));
        let screen = Arc::new(FairMutex::new(screen));
        // One pending message is enough: the UI always reads the latest screen.
        let (wakeups, updates) = async_channel::bounded(1);
        let event_loop = EventLoop::new(
            screen.clone(),
            Listener::EventLoop(wakeups),
            Pty::new(pty),
            false,
            false,
        )?;
        let pty = event_loop.channel();
        // The thread owns the pseudo console and closes it when it ends. Nobody waits for it,
        // because closing can block for as long as the programs take to exit.
        drop(event_loop.spawn());
        let session = Self {
            screen,
            pty,
            queries,
            size,
        };
        Ok((session, updates))
    }

    /// Reads the screen. Its output waits meanwhile, so `read` has to be quick.
    pub fn read_screen<R>(&self, read: impl FnOnce(&Term<Listener>) -> R) -> R {
        read(&self.screen.lock())
    }

    /// Answers what programs have asked, such as the position of the cursor. It has to be called
    /// after every update, because they wait.
    pub fn answer_queries(&self) {
        let mut queries = self.queries.try_iter().peekable();
        if queries.peek().is_some() {
            // It ends, because no query can arrive while the screen is being read.
            let answers = self.read_screen(|screen| answers(queries, screen.colors(), self.size));
            self.input(answers.into_bytes());
        }
    }

    pub fn resize(&mut self, size: GridSize) {
        let previous = mem::replace(&mut self.size, size);
        // The pseudo console knows nothing about pixels, and would only draw everything again.
        if (previous.columns, previous.lines) != (size.columns, size.lines) {
            self.screen.lock().resize(size);
            self.send(Msg::Resize(size.into()));
        }
    }

    pub fn input(&self, bytes: Vec<u8>) {
        // The event loop would wait forever to finish writing nothing.
        if !bytes.is_empty() {
            self.send(Msg::Input(bytes.into()));
        }
    }

    fn send(&self, message: Msg) {
        // It fails when the event loop has ended, and then `Updates` closes as well.
        let _ = self.pty.send(message);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.send(Msg::Shutdown);
    }
}

/// Quotes a program, because `CreateProcessW` gets it as the start of a command line. Windows
/// doesn't allow quotes in paths, so there is nothing to escape.
fn quote(program: &Path) -> io::Result<String> {
    match program.to_str() {
        Some(program) => Ok(format!("\"{program}\"")),
        None => Err(io::Error::other("the path is not valid Unicode")),
    }
}

/// Receives the events of the terminal. The same type serves its two sources.
pub enum Listener {
    /// Passes on the queries that programs send to the screen. They can't be answered right here,
    /// because the screen is busy and some answers depend on its colors or on the size of its cells.
    /// The rest wait in line too: programs ask for a color and then for something that every
    /// terminal answers, to find out if the answer about the color is ever going to come.
    Screen(mpsc::SyncSender<Event>),
    /// Wakes up the UI. The event loop drops it when it ends, also after an error or a panic, and
    /// that closes `Updates`.
    EventLoop(async_channel::Sender<()>),
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match (self, event) {
            (
                Self::Screen(asked),
                query @ (Event::PtyWrite(_)
                | Event::ColorRequest(..)
                | Event::TextAreaSizeRequest(_)),
            ) => {
                // Fails if too many are waiting or the session is gone. Both are fine.
                let _ = asked.try_send(query);
            }
            (Self::EventLoop(wakeups), Event::Wakeup) => {
                // Fails if there is a pending message or the UI is gone. Both are fine.
                let _ = wakeups.try_send(());
            }
            (Self::EventLoop(wakeups), Event::ChildExit(_)) => {
                wakeups.close();
            }
            // Nothing else needs an answer, because programs can't read the clipboard.
            _ => {}
        }
    }
}

fn answers(queries: impl Iterator<Item = Event>, colors: &Colors, size: GridSize) -> String {
    queries
        .map(|query| match query {
            Event::PtyWrite(answer) => answer,
            Event::ColorRequest(index, format) => format(theme::current_color(index, colors)),
            Event::TextAreaSizeRequest(format) => format(size.into()),
            _ => String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{
        thread,
        time::{Duration, Instant},
    };

    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    use gpui::{px, size};

    use super::*;
    use crate::job::enclose_tests;

    const SIZE: GridSize = GridSize {
        columns: 80,
        lines: 24,
        cell_width: 8,
        cell_height: 16,
    };

    /// A shell that starts fast. Every test that starts one gets it here.
    fn cmd() -> PathBuf {
        enclose_tests();
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe")
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn text(session: &Session) -> String {
        session.read_screen(|screen| {
            let cells = screen.renderable_content().display_iter;
            cells.map(|cell| cell.c).collect()
        })
    }

    #[test]
    fn shows_the_output_and_ends_when_dropped() {
        let (session, updates) =
            Session::start(&cmd(), &["/d", "/k", "echo hello^ there"], SIZE).unwrap();

        wait_until("the output", || text(&session).contains("hello there"));
        assert!(!updates.is_closed());

        drop(session);
        wait_until("the event loop to end", || updates.is_closed());
    }

    #[test]
    fn sends_the_input_and_ends_with_the_shell() {
        let (session, updates) = Session::start(&cmd(), &["/d"], SIZE).unwrap();
        session.input(Vec::new());
        session.input(b"set /a 6*7\r".to_vec());
        wait_until("the result", || text(&session).contains("42"));

        session.input(b"exit\r".to_vec());

        wait_until("the session to end", || updates.is_closed());
        // The UI may still draw or send something before it gets to know.
        text(&session);
        session.input(b"late".to_vec());
    }

    #[test]
    fn falls_back_to_the_next_shell_and_explains_failures() {
        let missing = PathBuf::from(r"C:\termhaus tests\missing.exe");

        let shells = [missing.clone(), cmd()];
        assert!(Session::start_first(&shells, SIZE).is_ok());

        let Err(failure) = Session::start_first(&[missing], SIZE) else {
            panic!("a missing shell can't start");
        };
        assert_eq!(
            failure,
            "Termhaus could not start PowerShell.\n\
             C:\\termhaus tests\\missing.exe: Windows error 2"
        );
    }

    #[test]
    fn answers_queries_in_order_and_with_the_current_colors() {
        let (asked, queries) = mpsc::sync_channel(MAX_QUERIES);
        let mut screen = Term::new(term::Config::default(), &SIZE, Listener::Screen(asked));
        let mut parser = Processor::<StdSyncHandler>::new();
        let mut answers_to = |output: &str| {
            parser.advance(&mut screen, output.as_bytes());
            answers(queries.try_iter(), screen.colors(), SIZE)
        };

        assert_eq!(
            answers_to("ab\x1b]11;?\x07\x1b[6n"),
            "\x1b]11;rgb:0c0c/0c0c/0c0c\x07\x1b[1;3R"
        );
        assert_eq!(
            answers_to("\x1b]11;#ffeedd\x07\x1b]11;?\x07"),
            "\x1b]11;rgb:ffff/eeee/dddd\x07"
        );
        // A flood of queries doesn't pile up.
        let answers = answers_to(&"\x1b[6n".repeat(MAX_QUERIES * 2));
        assert_eq!(answers, "\x1b[1;3R".repeat(MAX_QUERIES));
    }

    #[test]
    fn answers_with_the_size_in_pixels() {
        let answer_with = |size| {
            let (asked, queries) = mpsc::sync_channel(MAX_QUERIES);
            let mut screen = Term::new(term::Config::default(), &SIZE, Listener::Screen(asked));
            Processor::<StdSyncHandler>::new().advance(&mut screen, b"\x1b[14t\x1b[18t");
            answers(queries.try_iter(), screen.colors(), size)
        };

        assert_eq!(answer_with(SIZE), "\x1b[4;384;640t\x1b[8;24;80t");
        // The terminal calculates it with 16 bits.
        let largest = GridSize::fit(size(px(1e9), px(1e9)), size(px(8.), px(16.)), 1.);
        assert_eq!(answer_with(largest), "\x1b[4;65520;65528t\x1b[8;24;80t");
    }

    #[test]
    fn follows_the_scale_even_if_the_grid_stays_the_same() {
        let (mut session, _updates) = Session::start(&cmd(), &["/d"], SIZE).unwrap();
        let scaled = GridSize {
            cell_width: 12,
            cell_height: 26,
            ..SIZE
        };

        session.resize(scaled);

        assert_eq!(session.size, scaled);
    }

    #[test]
    fn quotes_the_program() {
        let program = Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(
            quote(program).unwrap(),
            r#""C:\Program Files\PowerShell\7\pwsh.exe""#
        );
    }

    #[test]
    fn keeps_the_size_within_limits() {
        let cell = size(px(8.), px(16.));
        let fit = |width, height| {
            let size = GridSize::fit(size(px(width), px(height)), cell, 1.);
            assert_eq!((size.cell_width, size.cell_height), (8, 16));
            (size.columns, size.lines)
        };

        assert_eq!(fit(640., 384.), (80, 24));
        assert_eq!(fit(647.9, 399.9), (80, 24));
        assert_eq!(fit(0., 0.), (2, 1));
        assert_eq!(fit(-20., -20.), (2, 1));
        assert_eq!(fit(1e9, 1e9), (8191, 4095));
        assert_eq!(fit(f32::NAN, f32::NAN), (2, 1));
    }

    #[test]
    fn measures_the_cells_in_device_pixels() {
        let area = size(px(640.), px(384.));
        // What takes 12 x 26 px in a monitor scaled to 150 %.
        let cell = size(px(12. / 1.5), px(26. / 1.5));

        assert_eq!(
            GridSize::fit(area, cell, 1.5),
            GridSize {
                columns: 80,
                lines: 22,
                cell_width: 12,
                cell_height: 26,
            }
        );
    }
}
