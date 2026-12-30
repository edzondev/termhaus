//! Termhaus, a native Windows terminal.

// Without a console window of its own, except in debug builds to see errors and panics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod job;
mod keys;
mod pty;
mod session;
mod shell;
mod terminal_view;
mod theme;

use std::{cell::Cell, io, process::ExitCode, rc::Rc, time::Duration};

use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use windows_sys::Win32::System::{
    Console::SetConsoleCtrlHandler,
    LibraryLoader::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories},
};

use crate::{job::Job, terminal_view::TerminalView};

/// How long the programs of a closed terminal have to exit on their own.
const EXIT_GRACE: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let job = prepare_process();
    let failure = job
        .as_ref()
        .err()
        .map(|error| format!("Termhaus could not start safely: {}", describe(error)));

    let has_window = Rc::new(Cell::new(true));
    gpui_platform::application().run({
        let has_window = has_window.clone();
        move |cx| open_window(failure, has_window, cx)
    });

    // The window is gone and the programs have been told to exit. Let them do it cleanly: when this
    // process ends, the job kills those that remain.
    if let Ok(job) = job {
        job.wait_for_children(EXIT_GRACE);
    }
    if has_window.get() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Must run before anything loads a DLL by name or starts a process. If it fails, no shell starts.
fn prepare_process() -> io::Result<Job> {
    // The terminal loads `conpty.dll` by name. Accept the one next to `termhaus.exe`, but not one
    // that happens to be in the working directory or in PATH.
    // SAFETY: plain call without pointers.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Programs can be started with Ctrl+C disabled, and they pass it on to the ones that they
    // start. In the shell it has to work, whoever started Termhaus.
    // SAFETY: plain call; without a handler it only changes that setting.
    if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Job::enclose_current_process()
}

fn open_window(failure: Option<String>, has_window: Rc<Cell<bool>>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(960.), px(600.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(240.), px(120.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Termhaus".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| {
        cx.new(|cx| TerminalView::new(failure, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = window.await {
            eprintln!("termhaus: cannot open a window: {error:#}");
            has_window.set(false);
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Describes an error in English. The messages of Windows come in the language of the system.
fn describe(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("Windows error {code}"),
        None => error.to_string(),
    }
}
