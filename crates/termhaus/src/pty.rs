//! A shell in a pseudo console of Windows, for the event loop of `alacritty_terminal`.
//!
//! The library has its own, but it forgets the console of a shell that doesn't start, panics if
//! Windows rejects a size, and pauses in long outputs until the user presses a key.

use std::{
    io::{self, Cursor, PipeReader, PipeWriter, Read, Write},
    mem,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::ExitStatus,
    ptr,
    sync::{Arc, OnceLock, mpsc},
    thread,
};

use alacritty_terminal::{
    event::{OnResize, WindowSize},
    tty::{ChildEvent, EventedPty, EventedReadWrite, PTY_CHILD_EVENT_TOKEN, PTY_READ_WRITE_TOKEN},
};
use polling::{
    Event, PollMode, Poller,
    os::iocp::{CompletionPacket, PollerIocpExt},
};
use windows_sys::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::{
            Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LoadLibraryExW},
            Threading::{
                CreateEventW, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
                InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                PROCESS_INFORMATION, ResetEvent, STARTF_USESTDHANDLES, STARTUPINFOEXW,
                STARTUPINFOW, SetEvent, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    },
    core::HRESULT,
    s, w,
};

use crate::{describe, limiter::Limiter};

/// How much output is read at once, in bytes.
const CHUNK: usize = 64 * 1024;
/// How many chunks can wait for the terminal. The programs that write more have to wait as well.
const MAX_CHUNKS: usize = 16;

/// Dropping it closes the console, which tells its programs to exit.
pub struct Pty {
    // Fields are dropped in order. This one goes first, because a console can take to close until
    // all its output has been read, and nobody reads the output that waits here.
    output: Output,
    input: Input,
    shell: OwnedHandle,
    console: Console,
    poller: Option<Arc<Poller>>,
}

impl Pty {
    /// Starts a program in a new console. If it fails, it leaves no console behind.
    pub fn start(program: &Path, args: &[&str], size: WindowSize) -> io::Result<Self> {
        let (console, input, output) = Console::new(size)?;
        // Before starting the program, because if that fails the console has to close.
        let output = Output::read_from(output)?;
        let input = Input::write_to(input)?;
        let shell = console.start(program, args)?;
        Ok(Self {
            output,
            input,
            shell,
            console,
            poller: None,
        })
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // The event loop has already done it, unless it panicked.
        if let Some(poller) = self.poller.take() {
            let _ = self.deregister(&poller);
        }
    }
}

impl EventedReadWrite for Pty {
    type Reader = Output;
    type Writer = Input;

    unsafe fn register(
        &mut self,
        poller: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.poller = Some(poller.clone());
        // `Level` repeats the event for as long as there is output. The event loop needs it, because
        // it pauses every 64 KiB to let others use the screen, however much is left.
        // SAFETY: `deregister` removes both handles, and dropping `self` calls it before closing
        // them.
        unsafe {
            let readable = Event::readable(PTY_READ_WRITE_TOKEN);
            poller.add_waitable(&self.output.available.0, readable, PollMode::Level)?;
            let exited = Event::readable(PTY_CHILD_EVENT_TOKEN);
            poller.add_waitable(&self.shell, exited, PollMode::Level)?;
        }
        self.reregister(poller, interest, mode)
    }

    fn reregister(&mut self, poller: &Arc<Poller>, interest: Event, _: PollMode) -> io::Result<()> {
        // There is always room for more input.
        if interest.writable {
            poller.post(CompletionPacket::new(Event::writable(PTY_READ_WRITE_TOKEN)))?;
        }
        Ok(())
    }

    fn deregister(&mut self, poller: &Arc<Poller>) -> io::Result<()> {
        self.poller = None;
        poller.remove_waitable(&self.output.available.0)?;
        poller.remove_waitable(&self.shell)
    }

    fn reader(&mut self) -> &mut Output {
        &mut self.output
    }

    fn writer(&mut self) -> &mut Input {
        &mut self.input
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        let shell = self.shell.as_raw_handle();
        let mut code = 0;
        // SAFETY: `shell` is a valid process and `code` outlives the call.
        let exited = unsafe {
            WaitForSingleObject(shell, 0) == WAIT_OBJECT_0
                && GetExitCodeProcess(shell, &mut code) != 0
        };
        exited.then(|| ChildEvent::Exited(Some(ExitStatus::from_raw(code))))
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        if let Err(error) = self.console.resize(size) {
            // The programs keep the previous size. Not `eprintln!`, which panics if it can't write,
            // and that would end the session.
            let _ = writeln!(
                io::stderr(),
                "termhaus: cannot resize the console to {} x {}: {}",
                size.num_cols,
                size.num_lines,
                describe(&error)
            );
        }
    }
}

/// What the programs write, within the limits of the terminal.
///
/// It is read in a thread, because reading from a pipe blocks.
pub struct Output {
    chunks: mpsc::Receiver<Vec<u8>>,
    /// The last one that arrived, up to where it has been read.
    chunk: Cursor<Vec<u8>>,
    /// Set if there may be something to read.
    available: Arc<Signal>,
}

impl Output {
    fn read_from(mut pipe: PipeReader) -> io::Result<Self> {
        let (sender, chunks) = mpsc::sync_channel(MAX_CHUNKS);
        let available = Arc::new(Signal::new()?);
        let signal = available.clone();
        let read = move || {
            let mut limiter = Limiter::default();
            let mut buffer = vec![0; CHUNK];
            let mut wanted = true;
            // The pipe ends when the console closes, which can take until everything has been read.
            // So it goes on even if nobody wants the output any more.
            while let Ok(read @ 1..) = pipe.read(&mut buffer) {
                let chunk = limiter.pass(&buffer[..read]);
                if wanted && !chunk.is_empty() {
                    wanted = sender.send(chunk).is_ok();
                    signal.set();
                }
            }
        };
        thread::Builder::new()
            .name("PTY output".to_owned())
            .spawn(read)?;
        Ok(Self {
            chunks,
            chunk: Cursor::default(),
            available,
        })
    }

    fn next_chunk(&self) -> Option<Vec<u8>> {
        // In this order, what arrives in the meantime sets it again.
        self.available.reset();
        let chunk = self.chunks.try_recv().ok()?;
        self.available.set();
        Some(chunk)
    }
}

/// Fails with `WouldBlock` if there is nothing yet, or if there will be nothing more.
impl Read for Output {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.chunk.position() == self.chunk.get_ref().len() as u64 {
            let next = self.next_chunk().ok_or(io::ErrorKind::WouldBlock)?;
            self.chunk = Cursor::new(next);
        }
        self.chunk.read(buffer)
    }
}

/// What the programs read.
///
/// It is written in a thread, because writing to a pipe blocks until the console reads it.
pub struct Input(mpsc::Sender<Vec<u8>>);

impl Input {
    fn write_to(mut pipe: PipeWriter) -> io::Result<Self> {
        let (sender, chunks) = mpsc::channel::<Vec<u8>>();
        let write = move || {
            for chunk in chunks {
                // It fails when the console is gone.
                if pipe.write_all(&chunk).is_err() {
                    break;
                }
            }
        };
        thread::Builder::new()
            .name("PTY input".to_owned())
            .spawn(write)?;
        Ok(Self(sender))
    }
}

/// Never fails. If the console is gone, so is the shell, and that already ends the session.
impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.0.send(bytes.to_vec());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An event of Windows that stays set until it is reset.
struct Signal(OwnedHandle);

impl Signal {
    fn new() -> io::Result<Self> {
        // SAFETY: the attributes and the name are optional.
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle was just created and nothing else owns it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    fn set(&self) {
        // SAFETY: the handle is a valid event while `self` lives.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    fn reset(&self) {
        // SAFETY: the handle is a valid event while `self` lives.
        unsafe { ResetEvent(self.0.as_raw_handle()) };
    }
}

/// A pseudo console. A process of its own serves it: the console host.
struct Console {
    api: &'static Api,
    handle: HPCON,
}

impl Console {
    /// Returns it with the pipes to write its input and to read its output.
    fn new(size: WindowSize) -> io::Result<(Self, PipeWriter, PipeReader)> {
        let (console_input, input) = io::pipe()?;
        let (output, console_output) = io::pipe()?;
        let api = Api::get();
        let mut handle = 0;
        // SAFETY: the pipes and `handle` outlive the call.
        check(unsafe {
            (api.create)(
                coordinates(size),
                console_input.as_raw_handle(),
                console_output.as_raw_handle(),
                0,
                &mut handle,
            )
        })?;
        // The console host has its own copies of its ends of the pipes. These close here, so that
        // the output ends when it exits.
        Ok((Self { api, handle }, input, output))
    }

    /// Starts a program inside, and returns its process.
    fn start(&self, program: &Path, args: &[&str]) -> io::Result<OwnedHandle> {
        // Windows doesn't allow quotes in paths, so there is nothing to escape.
        let mut command_line: Vec<u16> = [u16::from(b'"')]
            .into_iter()
            .chain(program.as_os_str().encode_wide())
            .chain([u16::from(b'"')])
            .collect();
        for arg in args {
            command_line.push(u16::from(b' '));
            command_line.extend(arg.encode_utf16());
        }
        command_line.push(0);

        let mut size = 0;
        // SAFETY: without a list, it only tells the size that one needs. It always reports an error.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        // Not in bytes, because it holds pointers and they have to be aligned.
        let mut attributes = vec![0_usize; size.div_ceil(mem::size_of::<usize>())];
        let attributes = attributes.as_mut_ptr().cast();
        // SAFETY: `attributes` has the size that Windows asked for.
        if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: both structures are plain data, for which all zeros is valid.
        let (mut startup, mut started): (STARTUPINFOEXW, PROCESS_INFORMATION) =
            unsafe { mem::zeroed() };
        startup.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;
        // Without this, it would get the standard handles of Termhaus instead of the console.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes;
        // SAFETY: every pointer is to a local that outlives the calls, the command line is mutable
        // and ends in NUL, and the console is open while `self` lives. The list is deleted once.
        let result = unsafe {
            let ok = UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                self.handle as *const _,
                mem::size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            ) != 0
                && CreateProcessW(
                    ptr::null(),
                    command_line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    EXTENDED_STARTUPINFO_PRESENT,
                    ptr::null(),
                    ptr::null(),
                    (&raw const startup).cast::<STARTUPINFOW>(),
                    &mut started,
                ) != 0;
            let result = if ok {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
            DeleteProcThreadAttributeList(attributes);
            result
        };
        result?;
        // SAFETY: both handles were just created and nothing else owns them.
        unsafe {
            drop(OwnedHandle::from_raw_handle(started.hThread));
            Ok(OwnedHandle::from_raw_handle(started.hProcess))
        }
    }

    fn resize(&self, size: WindowSize) -> io::Result<()> {
        // SAFETY: the console is open while `self` lives.
        check(unsafe { (self.api.resize)(self.handle, coordinates(size)) })
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: the console is open, and nothing can use it after this.
        unsafe { (self.api.close)(self.handle) };
    }
}

fn coordinates(size: WindowSize) -> COORD {
    COORD {
        X: size.num_cols as i16,
        Y: size.num_lines as i16,
    }
}

fn check(result: HRESULT) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::from_raw_os_error(result))
    } else {
        Ok(())
    }
}

type Create = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> HRESULT;
type Resize = unsafe extern "system" fn(HPCON, COORD) -> HRESULT;
type Close = unsafe extern "system" fn(HPCON);

/// The functions of pseudo consoles.
struct Api {
    create: Create,
    resize: Resize,
    close: Close,
}

impl Api {
    /// The ones of Microsoft's `conpty.dll` if it is beside `termhaus.exe`, because they are newer
    /// than the ones of Windows.
    fn get() -> &'static Self {
        static API: OnceLock<Api> = OnceLock::new();
        API.get_or_init(|| {
            Self::from_library().unwrap_or(Self {
                create: CreatePseudoConsole,
                resize: ResizePseudoConsole,
                close: ClosePseudoConsole,
            })
        })
    }

    fn from_library() -> Option<Self> {
        type Function = unsafe extern "system" fn() -> isize;
        // Only from there. The working directory, for example, can be a downloaded project.
        // SAFETY: all names end in NUL, the library is never unloaded, and its functions have the
        // same signatures as the ones of Windows.
        unsafe {
            let library = LoadLibraryExW(
                w!("conpty.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_APPLICATION_DIR,
            );
            if library.is_null() {
                return None;
            }
            let create = GetProcAddress(library, s!("CreatePseudoConsole"))?;
            let resize = GetProcAddress(library, s!("ResizePseudoConsole"))?;
            let close = GetProcAddress(library, s!("ClosePseudoConsole"))?;
            Some(Self {
                create: mem::transmute::<Function, Create>(create),
                resize: mem::transmute::<Function, Resize>(resize),
                close: mem::transmute::<Function, Close>(close),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::Duration};

    use alacritty_terminal::{
        event::VoidListener,
        grid::Dimensions,
        index::{Column, Line, Point},
        term::{Config, Term, test::TermSize},
        vte::ansi::{Processor, StdSyncHandler},
    };
    use polling::Events;

    use super::*;
    use crate::job::enclose_tests;

    const SIZE: WindowSize = WindowSize {
        num_lines: 24,
        num_cols: 80,
        cell_width: 0,
        cell_height: 0,
    };

    fn start_cmd(args: &[&str]) -> Pty {
        enclose_tests();
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        Pty::start(&windows.join(r"System32\cmd.exe"), args, SIZE).unwrap()
    }

    /// Reads like the event loop of the terminal: only when there is something, and not all of it.
    struct Reader {
        pty: Pty,
        poller: Arc<Poller>,
        events: Events,
    }

    impl Reader {
        fn new(mut pty: Pty) -> Self {
            let poller = Arc::new(Poller::new().unwrap());
            // SAFETY: dropping `pty` deregisters it.
            unsafe { pty.register(&poller, Event::readable(0), PollMode::Level) }.unwrap();
            Self {
                pty,
                poller,
                events: Events::new(),
            }
        }

        fn read(&mut self, most: usize) -> Vec<u8> {
            self.events.clear();
            let announced = self
                .poller
                .wait(&mut self.events, Some(Duration::from_secs(60)));
            assert_ne!(announced.unwrap(), 0, "no output in a minute");
            let mut output = vec![0; most];
            let read = self.pty.reader().read(&mut output).unwrap_or(0);
            output.truncate(read);
            output
        }
    }

    #[test]
    fn announces_the_output_that_is_left() {
        let mut reader = Reader::new(start_cmd(&["/d"]));

        // The whole greeting arrives at once, but it must be possible to read it in small parts.
        let mut greeting = Vec::new();
        while greeting.len() < 16 {
            greeting.extend(reader.read(1));
        }
    }

    #[test]
    fn reads_a_long_and_fast_output_to_the_end() {
        let lines = (0..20_000).map(|number| format!("{number:05}{}", "-".repeat(70)));
        let lines: Vec<String> = lines.collect();
        let path = std::env::temp_dir().join(format!("termhaus {}.txt", std::process::id()));
        fs::write(&path, lines.join("\r\n")).unwrap();
        let mut reader = Reader::new(start_cmd(&[
            "/d",
            "/k",
            &format!("type \"{}\"", path.display()),
        ]));
        // Time for the output to fill all the room that there is, so that the program has to wait.
        assert!(fs::metadata(&path).unwrap().len() > (CHUNK * MAX_CHUNKS) as u64);
        thread::sleep(Duration::from_millis(500));

        // The console host doesn't write the lines as they are, but what draws them on a screen.
        let config = Config {
            scrolling_history: lines.len(),
            ..Config::default()
        };
        let size = TermSize::new(SIZE.num_cols.into(), SIZE.num_lines.into());
        let mut screen = Term::new(config, &size, VoidListener);
        let mut parser = Processor::<StdSyncHandler>::new();
        let text_from = |screen: &Term<_>, line| {
            let end = Point::new(screen.bottommost_line(), screen.last_column());
            screen.bounds_to_string(Point::new(line, Column(0)), end)
        };
        while !text_from(&screen, Line(0)).contains(lines.last().unwrap()) {
            let output = reader.read(usize::from(u16::MAX));
            parser.advance(&mut screen, &output);
        }

        let text = text_from(&screen, screen.topmost_line());
        let drawn = text.lines().skip_while(|line| line.is_empty());
        for (actual, expected) in drawn.zip(&lines) {
            assert_eq!(actual, expected);
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_size_that_windows_rejects_changes_nothing() {
        let mut pty = start_cmd(&["/d"]);
        // Negative for Windows, which uses signed numbers.
        let rejected = WindowSize {
            num_lines: u16::MAX,
            num_cols: u16::MAX,
            ..SIZE
        };
        assert!(pty.console.resize(rejected).is_err());

        pty.on_resize(rejected);

        assert!(pty.console.resize(SIZE).is_ok());
    }
}
