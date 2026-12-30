//! Acceptance tests for Milestone 1: one working terminal pane, clean teardown and the RAM gate.

mod harness;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process, thread,
    time::Duration,
};

use harness::{App, Process, TestDir, spawn, system32, wait_for, wait_for_file};
use windows_sys::Win32::{
    System::{
        Console::{
            ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, FreeConsole, GetStdHandle, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE, SetConsoleMode,
        },
        Threading::CREATE_NO_WINDOW,
    },
    UI::Input::KeyboardAndMouse::{VK_BACK, VK_C},
};

/// Set for the helper processes. Holds the file to write their result to.
const HELPER_FILE: &str = "TERMHAUS_M1_HELPER_FILE";

#[test]
fn opens_a_window_running_pwsh_by_default() {
    let dir = TestDir::new("default shell");
    dir.install_shell("windows powershell", "powershell.exe");
    let pwsh = dir.install_shell("powershell 7", "pwsh.exe");
    // `powershell.exe` comes first in PATH: `pwsh.exe` wins by preference, not by position.
    let path = path_list(&[
        dir.path().join("windows powershell"),
        dir.path().join("powershell 7"),
    ]);

    let app = App::launch(dir.path(), &path);

    assert_same_file(&app.shell().image, &pwsh);
}

#[test]
fn falls_back_to_windows_powershell_when_pwsh_is_missing() {
    let dir = TestDir::new("missing pwsh");
    let powershell = dir.install_shell("bin", "powershell.exe");

    let app = App::launch(dir.path(), dir.path().join("bin").as_os_str());

    assert_same_file(&app.shell().image, &powershell);
}

#[test]
fn falls_back_to_windows_powershell_when_pwsh_does_not_start() {
    let dir = TestDir::new("broken pwsh");
    let powershell = dir.install_shell("bin", "powershell.exe");
    fs::write(dir.path().join("bin").join("pwsh.exe"), "not a program").unwrap();

    let app = App::launch(dir.path(), dir.path().join("bin").as_os_str());

    assert_same_file(&app.shell().image, &powershell);
}

#[test]
fn typed_text_and_keys_reach_the_shell() {
    let dir = TestDir::new("typing");
    let app = launch_with_fake_pwsh(&dir);

    // Makes `echo` write UTF-8.
    app.run("chcp 65001");
    app.type_text("echo ñ € donX");
    app.press(VK_BACK);
    app.run("e>typed.tmp & move typed.tmp typed.txt");

    assert_eq!(wait_for_file(&dir.path().join("typed.txt")), "ñ € done");
}

#[test]
fn ctrl_c_interrupts_the_running_program() {
    let dir = TestDir::new("ctrl c");
    let app = launch_with_fake_pwsh(&dir);
    app.run("ping -n 600 127.0.0.1>nul");
    let ping = wait_for("ping to start", || {
        let mut children = app.process.descendants().into_iter();
        children.find(|child| child.image_name() == "ping.exe")
    });

    app.hold_ctrl();

    wait_for("ping to be interrupted", || {
        // Again and again, because ping misses it while it is starting.
        app.press(VK_C);
        ping.exit_code()
    });
}

#[test]
fn resizing_the_window_resizes_the_console() {
    let dir = TestDir::new("resize");
    let app = launch_with_fake_pwsh(&dir);

    let initial = app.console_size();

    // Windows doesn't let a window outgrow the screen, which is small in CI.
    app.resize(600, 400);
    let small = wait_for_console_size(&app, |size| size.0 < initial.0 && size.1 < initial.1);
    app.resize(1000, 700);
    let large = wait_for_console_size(&app, |size| size.0 > small.0 && size.1 > small.1);

    // The window grew by 400 x 300 px, and a cell takes about 8 x 18 px.
    let (lines, columns) = (large.0 - small.0, large.1 - small.1);
    assert!((12..=21).contains(&lines), "{small:?} -> {large:?}");
    assert!((40..=60).contains(&columns), "{small:?} -> {large:?}");
}

#[test]
fn programs_can_ask_for_the_size_in_pixels() {
    let dir = TestDir::new("size in pixels");
    let app = launch_with_fake_pwsh(&dir);
    let cell_size = || {
        let (lines, columns) = app.console_size();
        let (height, width) = size_in_pixels(&app, &dir);
        assert_eq!((height % lines, width % columns), (0, 0));
        (height / lines, width / columns)
    };

    let initial = app.console_size();
    let (height, width) = cell_size();
    // About 18 x 8 px, and up to five times as much if Windows enlarges the text.
    assert!((14..=100).contains(&height), "{height} x {width}");
    assert!((7..=45).contains(&width), "{height} x {width}");

    app.resize(600, 400);
    wait_for_console_size(&app, |size| size.0 < initial.0 && size.1 < initial.1);
    assert_eq!(cell_size(), (height, width));
}

#[test]
fn closing_the_window_ends_the_whole_process_tree() {
    let dir = TestDir::new("close");
    let app = launch_with_fake_pwsh(&dir);
    let tree = process_tree_with_detached_grandchild(&app, &dir);

    app.close();

    assert_eq!(app.process.wait_for_exit(), 0);
    assert_all_exit(&tree);
}

#[test]
fn killing_termhaus_ends_the_whole_process_tree() {
    let dir = TestDir::new("kill");
    let app = launch_with_fake_pwsh(&dir);
    let tree = process_tree_with_detached_grandchild(&app, &dir);

    app.kill();

    app.process.wait_for_exit();
    assert_all_exit(&tree);
}

#[test]
fn exiting_the_shell_closes_the_window() {
    let dir = TestDir::new("exit");
    let app = launch_with_fake_pwsh(&dir);

    app.run("exit 3");

    assert_eq!(app.process.wait_for_exit(), 0);
}

/// The terminal loads `conpty.dll` by name, and the working directory can be anything: a downloaded
/// project, for example.
#[test]
fn ignores_a_conpty_dll_in_the_working_directory_or_in_path() {
    let dir = TestDir::new("planted dll");
    dir.install_shell("bin", "pwsh.exe");
    let planted = ["conpty.dll", r"bin\conpty.dll"].map(|dll| dir.path().join(dll));
    for dll in &planted {
        fs::copy(system32().join("version.dll"), dll).unwrap();
    }

    let app = App::launch(dir.path(), dir.path().join("bin").as_os_str());
    app.shell();

    for dll in &planted {
        // Windows doesn't let anyone write to a DLL that is loaded.
        fs::write(dll, "").unwrap_or_else(|error| panic!("{} is loaded: {error}", dll.display()));
    }
}

/// The only test that starts the PowerShell installed on the machine. `pwsh.exe` can be a Microsoft
/// Store package, which Windows starts in a container of its own.
#[test]
fn the_installed_powershell_starts_and_is_torn_down() {
    let dir = TestDir::new("installed shell");
    let path = env::var_os("PATH").unwrap();
    let has_pwsh =
        env::split_paths(&path).any(|dir| dir.join("pwsh.exe").symlink_metadata().is_ok());

    let app = App::launch(dir.path(), &path);
    let shell = app.shell();
    let expected = if has_pwsh {
        "pwsh.exe"
    } else {
        "powershell.exe"
    };
    assert_eq!(shell.image_name(), expected);
    // Long enough for a shell that can't work with the console to give up.
    thread::sleep(Duration::from_secs(2));
    assert_eq!(shell.exit_code(), None);
    let tree = app.process.descendants();

    app.close();

    assert_eq!(app.process.wait_for_exit(), 0);
    assert_all_exit(&tree);
}

#[test]
fn idle_ram_script_prints_both_metrics_and_enforces_the_limit() {
    let dir = TestDir::new("idle ram");
    dir.install_shell("bin", "pwsh.exe");

    let (code, output) = measure_idle_ram(&dir, 1);
    assert_ne!(code, 0, "1 MB must be over the limit:\n{output}");
    assert!(metric(&output, "WorkingSet64") > 1.0, "{output}");
    assert!(metric(&output, "PrivateMemorySize64") > 1.0, "{output}");

    let (code, output) = measure_idle_ram(&dir, 4096);
    assert_eq!(code, 0, "4096 MB must be under the limit:\n{output}");
}

#[test]
fn repository_follows_the_milestone_rules() {
    let read = |path: &str| {
        let path = repository().join(path);
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    };

    assert!(read("rust-toolchain.toml").contains("channel = \"stable\""));
    assert!(read("CLAUDE.md").lines().count() < 20);
    assert!(read(".gitignore").lines().any(|line| line == "/target/"));

    let ci = read(".github/workflows/ci.yml");
    for expected in ["pull_request", "windows-latest", "scripts/check.ps1"] {
        assert!(ci.contains(expected), "ci.yml lacks {expected}");
    }

    let lock = read("Cargo.lock");
    for forbidden in ["portable-pty", "libghostty-vt"] {
        assert!(!lock.contains(forbidden), "{forbidden} must not be used");
    }
}

/// Not a test: the process that the teardown tests start from the shell. It leaves the console, so
/// closing the console doesn't end it. Only the job object can.
#[test]
#[ignore = "helper process of the teardown tests"]
fn detached_grandchild() {
    let Some(pid_file) = env::var_os(HELPER_FILE) else {
        return;
    };
    // SAFETY: plain call without arguments.
    unsafe { FreeConsole() };
    fs::write(pid_file, format!("{}\n", process::id())).unwrap();
    thread::sleep(Duration::from_secs(300));
}

/// Not a test: a program that waits for the answer of the terminal, however long it takes.
#[test]
#[ignore = "helper process of the test about the size in pixels"]
fn asks_for_the_size_in_pixels() {
    let Some(file) = env::var_os(HELPER_FILE) else {
        return;
    };
    // Without these modes, the console host doesn't pass on the question or the answer.
    let modes = [
        (
            STD_OUTPUT_HANDLE,
            ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        ),
        (STD_INPUT_HANDLE, ENABLE_VIRTUAL_TERMINAL_INPUT),
    ];
    for (handle, mode) in modes {
        // SAFETY: plain calls without pointers.
        let ok = unsafe { SetConsoleMode(GetStdHandle(handle), mode) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }

    io::stdout().write_all(b"\x1b[14t").unwrap();
    io::stdout().flush().unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"t") {
        let mut byte = [0];
        io::stdin().read_exact(&mut byte).unwrap();
        answer.extend(byte);
    }
    answer.push(b'\n');
    fs::write(file, answer).unwrap();
}

fn launch_with_fake_pwsh(dir: &TestDir) -> App {
    dir.install_shell("bin", "pwsh.exe");
    App::launch(
        dir.path(),
        &path_list(&[dir.path().join("bin"), system32()]),
    )
}

/// Runs one of the helper processes above in the shell, and returns what it writes to its file.
fn run_helper(app: &App, dir: &TestDir, name: &str) -> String {
    let file = dir.path().join("helper.txt");
    let _ = fs::remove_file(&file);
    let script = format!(
        "@set {HELPER_FILE}={}\r\n@\"{}\" --ignored --exact {name}\r\n",
        file.display(),
        env::current_exe().unwrap().display(),
    );
    fs::write(dir.path().join("helper.cmd"), script).unwrap();
    app.run(r".\helper");
    wait_for_file(&file)
}

/// The console host, the shell and a grandchild that detached from the console.
fn process_tree_with_detached_grandchild(app: &App, dir: &TestDir) -> Vec<Process> {
    let pid = run_helper(app, dir, "detached_grandchild").parse().unwrap();
    let grandchild = Process::open(pid).expect("the grandchild is running");
    assert_same_file(&grandchild.image, &env::current_exe().unwrap());

    let tree = app.process.descendants();
    assert!(tree.iter().any(|process| process.pid == pid));
    assert!(
        tree.iter()
            .any(|process| process.image_name() == "pwsh.exe")
    );
    tree
}

fn assert_all_exit(tree: &[Process]) {
    for process in tree {
        process.wait_for_exit();
    }
}

/// In lines and columns.
fn wait_for_console_size(app: &App, accept: impl Fn((u32, u32)) -> bool) -> (u32, u32) {
    wait_for("the console to follow the window", || {
        Some(app.console_size()).filter(|size| accept(*size))
    })
}

/// The height and the width of the text, as the terminal tells them to a program in the shell.
fn size_in_pixels(app: &App, dir: &TestDir) -> (u32, u32) {
    let answer = run_helper(app, dir, "asks_for_the_size_in_pixels");
    let size = answer.strip_prefix("\x1b[4;").and_then(|size| {
        let (height, width) = size.strip_suffix('t')?.split_once(';')?;
        Some((height.parse().ok()?, width.parse().ok()?))
    });
    size.unwrap_or_else(|| panic!("unexpected answer: {answer:?}"))
}

/// Runs the script against the build under test, with a short wait and the given limit.
fn measure_idle_ram(dir: &TestDir, limit_mb: u32) -> (u32, String) {
    let log = dir.path().join("measure.log");
    let script = repository().join("scripts").join("measure-idle-ram.ps1");
    let powershell = system32().join("WindowsPowerShell\\v1.0\\powershell.exe");
    let command_line = format!(
        "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" \
         -ExePath \"{}\" -IdleSeconds 1 -LimitMB {limit_mb}",
        powershell.display(),
        script.display(),
        env!("CARGO_BIN_EXE_termhaus"),
    );
    let path = path_list(&[dir.path().join("bin"), system32()]);
    // PowerShell doesn't run scripts without a console.
    let code = spawn(&command_line, CREATE_NO_WINDOW, dir.path(), &path, &log).wait_for_exit();
    let output = fs::read(&log).unwrap();
    (code, String::from_utf8_lossy(&output).into_owned())
}

/// The value in a `name: 12.34 MB` line.
fn metric(output: &str, name: &str) -> f64 {
    let value = output.lines().find_map(|line| {
        let value = line.trim().strip_prefix(name)?.trim_start_matches(':');
        value.trim().strip_suffix(" MB")?.parse().ok()
    });
    value.unwrap_or_else(|| panic!("no {name} in MB:\n{output}"))
}

fn assert_same_file(actual: &Path, expected: &Path) {
    assert_eq!(
        actual.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
}

fn path_list(dirs: &[PathBuf]) -> OsString {
    env::join_paths(dirs).unwrap()
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
