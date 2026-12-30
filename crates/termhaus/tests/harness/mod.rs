//! Drives the real `termhaus.exe` from the outside: window messages in, processes and files out.
//!
//! Everything runs on a hidden desktop. The windows never take the focus from whoever is using the
//! machine, and keys pressed elsewhere can never reach a test shell.

// Every file of tests compiles its own copy, and uses only a part of it.
#![allow(dead_code)]

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{
        GENERIC_ALL, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE, LPARAM, SetHandleInformation,
        WAIT_OBJECT_0,
    },
    System::{
        Console::{
            ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WRAP_AT_EOL_OUTPUT, GetStdHandle,
            STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
        },
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        StationsAndDesktops::{CreateDesktopW, SetThreadDesktop},
        Threading::{
            AttachThreadInput, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS, GetCurrentThreadId,
            GetExitCodeProcess, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{SetKeyboardState, VIRTUAL_KEY, VK_CONTROL, VK_RETURN},
        WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, WM_CHAR, WM_CLOSE, WM_KEYDOWN,
            WM_KEYUP,
        },
    },
};

/// Generous, because CI machines render in software and share few cores.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Set for the helper processes. Holds the file to write their result to.
pub const HELPER_FILE: &str = "TERMHAUS_M1_HELPER_FILE";

/// Polls until `probe` finds something.
pub fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until a command has finished writing `path`, and returns its trimmed content.
pub fn wait_for_file(path: &Path) -> String {
    wait_for(&format!("content in {}", path.display()), || {
        let content = fs::read(path).ok()?;
        // Localized texts come in the old encoding of the console.
        let content = String::from_utf8_lossy(&content);
        content.ends_with('\n').then(|| content.trim().to_owned())
    })
}

/// A scratch directory whose name has a space, like `C:\Program Files`.
pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new(test: &str) -> Self {
        let name = format!("{test} {}", std::process::id());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Installs a copy of `cmd.exe` as `<bin>\<name>`: a real shell that, unlike PowerShell, reads
    /// no profile and saves no history on the machine that runs the tests.
    pub fn install_shell(&self, bin: &str, name: &str) -> PathBuf {
        let path = self.0.join(bin).join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(system32().join("cmd.exe"), &path).unwrap();
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // A process that just ended can keep its files locked for a moment.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn system32() -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32")
}

/// The program under test.
pub fn termhaus() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_termhaus"))
}

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn path_list(dirs: &[PathBuf]) -> OsString {
    env::join_paths(dirs).unwrap()
}

pub fn assert_same_file(actual: &Path, expected: &Path) {
    assert_eq!(
        actual.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
}

pub fn launch_with_fake_pwsh(dir: &TestDir) -> App {
    dir.install_shell("bin", "pwsh.exe");
    App::launch(
        dir.path(),
        &path_list(&[dir.path().join("bin"), system32()]),
    )
}

/// Runs a test marked as ignored as a program in the shell, and returns what it writes to the file
/// in `HELPER_FILE`.
pub fn run_helper(app: &App, dir: &TestDir, name: &str) -> String {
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

/// For helper processes. Without this, the console host doesn't pass on escape sequences to the
/// terminal, nor its answers.
pub fn enable_escape_sequences() {
    let output = ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT;
    for (handle, mode) in [
        (
            STD_OUTPUT_HANDLE,
            output | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        ),
        (STD_INPUT_HANDLE, ENABLE_VIRTUAL_TERMINAL_INPUT),
    ] {
        // SAFETY: plain calls without pointers.
        let ok = unsafe { SetConsoleMode(GetStdHandle(handle), mode) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }
}

/// For helper processes. Asks the terminal for the size of the text and waits for the answer, however
/// long it takes. By then, the terminal has processed everything that was written before.
pub fn ask_for_the_size_in_pixels() -> String {
    enable_escape_sequences();
    io::stdout().write_all(b"\x1b[14t").unwrap();
    io::stdout().flush().unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"t") {
        let mut byte = [0];
        io::stdin().read_exact(&mut byte).unwrap();
        answer.extend(byte);
    }
    String::from_utf8(answer).unwrap()
}

/// Runs the script against the build under test, idle for just a moment.
pub fn measure_idle_ram(dir: &TestDir, arguments: &str) -> (u32, String) {
    let arguments = format!(
        "-File \"{}\" -ExePath \"{}\" -IdleSeconds 1 {arguments}",
        measure_script().display(),
        termhaus().display(),
    );
    run_powershell(dir, &arguments)
}

pub fn measure_script() -> PathBuf {
    repository().join("scripts").join("measure-idle-ram.ps1")
}

/// Runs Windows PowerShell with some arguments, and returns its exit code and what it prints. It only
/// finds the shells installed in the `bin` directory of the test.
pub fn run_powershell(dir: &TestDir, arguments: &str) -> (u32, String) {
    let log = dir.path().join("powershell.log");
    let powershell = system32().join("WindowsPowerShell\\v1.0\\powershell.exe");
    let command_line = format!(
        "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass {arguments}",
        powershell.display(),
    );
    let path = path_list(&[dir.path().join("bin"), system32()]);
    // PowerShell doesn't run scripts without a console.
    let code = spawn(&command_line, CREATE_NO_WINDOW, dir.path(), &path, &log).wait_for_exit();
    let output = fs::read(&log).unwrap();
    (code, String::from_utf8_lossy(&output).into_owned())
}

/// The value in a `name: 12.34 MB` line.
pub fn metric(output: &str, name: &str) -> f64 {
    let value = output.lines().find_map(|line| {
        let value = line.trim().strip_prefix(name)?.trim_start_matches(':');
        value.trim().strip_suffix(" MB")?.parse().ok()
    });
    value.unwrap_or_else(|| panic!("no {name} in MB:\n{output}"))
}

/// An open process. The handle keeps its identity even after it exits and its PID is reused.
pub struct Process {
    handle: OwnedHandle,
    pub pid: u32,
    pub image: PathBuf,
}

impl Process {
    pub fn open(pid: u32) -> Option<Self> {
        let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: plain call without pointers.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` was just opened and nothing else owns it.
        Self::new(unsafe { OwnedHandle::from_raw_handle(handle) }, pid)
    }

    /// Reads the image path right away, because Windows forgets it when the process exits.
    fn new(handle: OwnedHandle, pid: u32) -> Option<Self> {
        let mut buffer = [0; 1024];
        let mut len = buffer.len() as u32;
        // SAFETY: `buffer` has room for `len` UTF-16 units and both outlive the call.
        let ok = unsafe {
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut len)
        };
        (ok != 0).then(|| Self {
            handle,
            pid,
            image: OsString::from_wide(&buffer[..len as usize]).into(),
        })
    }

    pub fn image_name(&self) -> String {
        let name = self.image.file_name().unwrap_or_default();
        name.to_string_lossy().to_ascii_lowercase()
    }

    /// The one of Windows or the one of Microsoft's package.
    fn is_console_host(&self) -> bool {
        ["conhost.exe", "openconsole.exe"].contains(&self.image_name().as_str())
    }

    pub fn exit_code(&self) -> Option<u32> {
        let handle = self.handle.as_raw_handle();
        let mut code = 0;
        // SAFETY: `handle` is valid while `self` lives and `code` outlives the call.
        unsafe {
            (WaitForSingleObject(handle, 0) == WAIT_OBJECT_0
                && GetExitCodeProcess(handle, &mut code) != 0)
                .then_some(code)
        }
    }

    pub fn wait_for_exit(&self) -> u32 {
        let what = format!("process {} ({}) to exit", self.pid, self.image_name());
        wait_for(&what, || self.exit_code())
    }

    /// The most memory that it has had for itself at any moment, in bytes.
    pub fn peak_private_memory(&self) -> usize {
        let size = mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the structure is plain data, for which all zeros is valid. The call fills it, and
        // `handle` is valid while `self` lives.
        let (ok, counters) = unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = mem::zeroed();
            let handle = self.handle.as_raw_handle();
            let ok = K32GetProcessMemoryInfo(handle, &mut counters, size);
            (ok, counters)
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        counters.PeakPagefileUsage
    }

    fn terminate(&self) {
        // SAFETY: `handle` is valid while `self` lives. Failing means that it already exited.
        unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) };
    }

    /// Every living process started by this one, directly or not.
    pub fn descendants(&self) -> Vec<Process> {
        let processes = running_processes();
        let mut family = vec![self.pid];
        let mut next = 0;
        while let Some(&parent) = family.get(next) {
            let children = processes.iter().filter(|(_, ppid)| *ppid == parent);
            family.extend(children.map(|(pid, _)| *pid));
            next += 1;
        }
        family
            .into_iter()
            .skip(1)
            .filter_map(Process::open)
            .collect()
    }
}

/// The PID and the parent PID of every process.
fn running_processes() -> Vec<(u32, u32)> {
    let mut processes = Vec::new();
    // SAFETY: the entry declares its size as the API requires, and the snapshot is owned and
    // closed by `OwnedHandle`.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..mem::zeroed()
        };
        let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while more != 0 {
            processes.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
    }
    processes
}

/// Starts a process on the hidden desktop, with its output sent to `log`. The flags tell what to do
/// about its console.
pub fn spawn(
    command_line: &str,
    flags: PROCESS_CREATION_FLAGS,
    cwd: &Path,
    path: &OsStr,
    log: &Path,
) -> Process {
    // Handles made inheritable for one process must not leak into another started meanwhile.
    static SPAWNING: Mutex<()> = Mutex::new(());
    let _spawning = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);

    let mut desktop = wide(enter_hidden_desktop());
    let mut command_line = wide(command_line);
    let cwd = wide(cwd);
    let environment = environment_with_path(path);
    let log = File::create(log).unwrap();

    // SAFETY: every pointer is to a local that outlives the call, all strings end in NUL and the
    // two returned handles are owned right away.
    unsafe {
        SetHandleInformation(
            log.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        );
        let startup = STARTUPINFOW {
            cb: mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            dwFlags: STARTF_USESTDHANDLES,
            hStdOutput: log.as_raw_handle(),
            hStdError: log.as_raw_handle(),
            ..mem::zeroed()
        };
        let mut started: PROCESS_INFORMATION = mem::zeroed();
        let ok = CreateProcessW(
            ptr::null(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | flags,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            &startup,
            &mut started,
        );
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        drop(OwnedHandle::from_raw_handle(started.hThread));
        Process::new(
            OwnedHandle::from_raw_handle(started.hProcess),
            started.dwProcessId,
        )
        .expect("a process that was just started has an image")
    }
}

/// Moves the calling thread to the hidden desktop, so that it sees the windows there.
fn enter_hidden_desktop() -> &'static str {
    static DESKTOP: OnceLock<(String, usize)> = OnceLock::new();
    let (name, desktop) = DESKTOP.get_or_init(|| {
        let name = format!("termhaus-tests-{}", std::process::id());
        let name_wide = wide(&name);
        // SAFETY: the name ends in NUL and the optional arguments are null. The desktop stays open
        // until the test process exits.
        let desktop = unsafe {
            CreateDesktopW(
                name_wide.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                GENERIC_ALL,
                ptr::null(),
            )
        };
        assert!(!desktop.is_null(), "{}", io::Error::last_os_error());
        (name, desktop as usize)
    });
    // SAFETY: the desktop is never closed, and test threads own no windows or hooks.
    let ok = unsafe { SetThreadDesktop(*desktop as _) };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    name
}

fn environment_with_path(path: &OsStr) -> Vec<u16> {
    let mut block = Vec::new();
    let inherited = env::vars_os().filter(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
    for (name, value) in inherited.chain([("PATH".into(), path.to_owned())]) {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// A running `termhaus.exe`. It is killed on drop, so a failed test leaves nothing behind.
pub struct App {
    pub process: Process,
    pub window: HWND,
    cwd: PathBuf,
    log: PathBuf,
}

impl App {
    /// Starts the app in `cwd` with the given `PATH` and waits for its window, titled "Termhaus".
    pub fn launch(cwd: &Path, path: &OsStr) -> Self {
        let log = cwd.join("termhaus.log");
        let command_line = format!("\"{}\"", termhaus().display());
        // Without a console, like release builds, and with Ctrl+C disabled, which is what programs
        // in a new group get and pass on to the ones that they start.
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        let mut app = Self {
            process: spawn(&command_line, flags, cwd, path, &log),
            window: ptr::null_mut(),
            cwd: cwd.to_owned(),
            log,
        };
        app.window = wait_for("the Termhaus window", || {
            let window = find_window(app.process.pid, "Termhaus");
            if window.is_none()
                && let Some(code) = app.process.exit_code()
            {
                panic!("termhaus exited with code {code} before showing a window");
            }
            window
        });
        // Windows start with the keys that someone is holding at that moment, and on this desktop
        // they never learn that the keys were released.
        app.hold_only(&[]);
        app
    }

    /// The shell in the pane: the child that is not the console host.
    pub fn shell(&self) -> Process {
        wait_for("the shell to start", || {
            let mut children = self.process.descendants().into_iter();
            children.find(|child| !child.is_console_host())
        })
    }

    pub fn console_hosts(&self) -> Vec<Process> {
        let mut children = self.process.descendants();
        children.retain(Process::is_console_host);
        children
    }

    pub fn type_text(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.post(WM_CHAR, unit as usize, 1);
        }
    }

    pub fn press(&self, key: VIRTUAL_KEY) {
        self.post(WM_KEYDOWN, key as usize, 1);
        self.post(WM_KEYUP, key as usize, 0xC000_0001);
    }

    /// Holds Ctrl for the rest of the test.
    pub fn hold_ctrl(&self) {
        self.hold_only(&[VK_CONTROL]);
    }

    /// The app doesn't get the state of the modifiers with each key, but asks Windows for it, and
    /// threads that are attached share it.
    fn hold_only(&self, held: &[VIRTUAL_KEY]) {
        let mut keys = [0; 256];
        for &key in held {
            keys[usize::from(key)] = 0x80;
        }
        // SAFETY: `keys` has the 256 bytes that the API reads. The rest are plain calls.
        unsafe {
            let ui_thread = GetWindowThreadProcessId(self.window, ptr::null_mut());
            let ok = AttachThreadInput(GetCurrentThreadId(), ui_thread, 1);
            assert_ne!(ok, 0, "{}", io::Error::last_os_error());
            let ok = SetKeyboardState(keys.as_ptr());
            assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        }
    }

    pub fn run(&self, command: &str) {
        self.type_text(command);
        self.press(VK_RETURN);
    }

    /// The size of the shell's console, in lines and columns.
    pub fn console_size(&self) -> (u32, u32) {
        let file = self.cwd.join("size.txt");
        let _ = fs::remove_file(&file);
        self.run("mode con>size.tmp & move size.tmp size.txt");
        // The labels are localized, but the first two numbers are always the lines and the columns.
        let report = wait_for_file(&file);
        let mut numbers = report
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|number| number.parse().ok());
        (numbers.next().unwrap(), numbers.next().unwrap())
    }

    pub fn resize(&self, width: i32, height: i32) {
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER;
        // SAFETY: plain call without pointers.
        let ok = unsafe { SetWindowPos(self.window, ptr::null_mut(), 0, 0, width, height, flags) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }

    pub fn close(&self) {
        self.post(WM_CLOSE, 0, 0);
    }

    pub fn kill(&self) {
        self.process.terminate();
    }

    fn post(&self, message: u32, wparam: usize, lparam: LPARAM) {
        // SAFETY: plain call; these messages carry no pointers.
        let ok = unsafe { PostMessageW(self.window, message, wparam, lparam) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.process.terminate();
        if thread::panicking() {
            let log = fs::read_to_string(&self.log).unwrap_or_default();
            eprintln!("--- termhaus output ---\n{log}-----------------------");
        }
    }
}

/// Finds a visible window of a process by its title. There can be others that the process knows
/// nothing about: on this kind of desktop, Windows adds its own indicators of the input language.
fn find_window(pid: u32, title: &str) -> Option<HWND> {
    struct Search<'a> {
        pid: u32,
        title: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> i32 {
        // SAFETY: `search` is the pointer passed to `EnumWindows` below, alive during the call.
        let search = unsafe { &mut *(search as *mut Search) };
        let mut pid = 0;
        let mut title = [0; 64];
        // SAFETY: `window` comes from the enumeration, and `pid` and `title`, which has room for the
        // length passed, outlive the calls.
        let (visible, len) = unsafe {
            GetWindowThreadProcessId(window, &mut pid);
            let len = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
            (IsWindowVisible(window) != 0, len as usize)
        };
        if visible && pid == search.pid && String::from_utf16_lossy(&title[..len]) == search.title {
            search.found = Some(window);
        }
        i32::from(search.found.is_none())
    }

    let mut search = Search {
        pid,
        title,
        found: None,
    };
    // SAFETY: the callback only uses the pointer during this call. It reports an error when the
    // callback stops early, which is expected.
    unsafe { EnumWindows(Some(visit), (&raw mut search) as LPARAM) };
    search.found
}
