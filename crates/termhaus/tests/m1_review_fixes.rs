//! Acceptance tests for what the review of Milestone 1 asked to fix.

mod harness;

use std::{
    env, fs,
    io::{self, Write},
};

use harness::{
    App, HELPER_FILE, TestDir, ask_for_the_size_in_pixels, assert_same_file,
    enable_escape_sequences, launch_with_fake_pwsh, measure_idle_ram, measure_script, path_list,
    repository, run_helper, run_powershell, system32, wait_for, wait_for_file,
};

const MB: usize = 1 << 20;

#[test]
fn a_huge_title_does_not_fill_the_memory() {
    assert_little_memory_for("huge title", "writes_a_huge_title");
}

#[test]
fn an_endless_sequence_does_not_fill_the_memory() {
    assert_little_memory_for("endless sequence", "writes_an_endless_sequence");
}

#[test]
fn millions_of_combining_marks_do_not_fill_the_memory() {
    assert_little_memory_for("combining marks", "writes_millions_of_combining_marks");
}

/// Runs a helper that writes far more than what the terminal may keep, and then asks it something.
/// The answer proves that it has got over all the output, without anyone pressing a key.
fn assert_little_memory_for(test: &str, helper: &str) {
    let dir = TestDir::new(test);
    let app = launch_with_fake_pwsh(&dir);
    app.console_size();
    let before = app.process.peak_private_memory();

    let answer = run_helper(&app, &dir, helper);

    assert!(answer.starts_with("\x1b[4;"), "{answer:?}");
    let growth = app.process.peak_private_memory() - before;
    assert!(growth < 16 * MB, "it took {} MB more", growth / MB);
}

#[test]
fn a_long_and_fast_output_arrives_without_stalls() {
    let dir = TestDir::new("long output");
    let app = launch_with_fake_pwsh(&dir);

    let answer = run_helper(&app, &dir, "writes_many_lines");

    assert!(answer.starts_with("\x1b[4;"), "{answer:?}");
}

#[test]
fn a_shell_that_does_not_start_leaves_no_console_behind() {
    let dir = TestDir::new("leftover console");
    let powershell = dir.install_shell("bin", "powershell.exe");
    fs::write(dir.path().join("bin").join("pwsh.exe"), "not a program").unwrap();

    let app = App::launch(
        dir.path(),
        &path_list(&[dir.path().join("bin"), system32()]),
    );

    assert_same_file(&app.shell().image, &powershell);
    wait_for("the console of the failed start to end", || {
        (app.console_hosts().len() == 1).then_some(())
    });
    // The one that is left is the one of the shell.
    app.console_size();
}

#[test]
fn uses_the_console_host_beside_termhaus_if_there_is_one() {
    let dir = TestDir::new("console host");
    let app = launch_with_fake_pwsh(&dir);
    app.shell();

    let beside = harness::termhaus().with_file_name("OpenConsole.exe");
    let expected = if beside.exists() {
        beside
    } else {
        system32().join("conhost.exe")
    };

    let hosts = app.console_hosts();
    assert_eq!(hosts.len(), 1);
    assert_same_file(&hosts[0].image, &expected);
}

#[test]
fn programs_know_what_the_terminal_supports() {
    let dir = TestDir::new("environment");
    let app = launch_with_fake_pwsh(&dir);

    app.run("echo %TERM% %COLORTERM%>env.tmp & move env.tmp env.txt");

    assert_eq!(
        wait_for_file(&dir.path().join("env.txt")),
        "xterm-256color truecolor"
    );
}

#[test]
fn idle_ram_script_lists_the_shell_and_the_console_host() {
    let dir = TestDir::new("idle ram processes");
    let shell = dir.install_shell("bin", "pwsh.exe");

    let (code, output) = measure_idle_ram(&dir, "-LimitMB 4096");

    assert_eq!(code, 0, "{output}");
    let line_of = |label: &str| {
        let line = output.lines().find(|line| line.starts_with(label));
        line.unwrap_or_else(|| panic!("no {label} in:\n{output}"))
    };
    let termhaus = line_of("termhaus.exe:");
    let pid = termhaus.split("PID ").nth(1).unwrap();
    let pid = pid.split(',').next().unwrap();
    assert!(pid.parse::<u32>().is_ok(), "{termhaus}");
    let (shell_line, host_line) = (line_of("Shell:"), line_of("Console host:"));
    for line in [shell_line, host_line] {
        assert!(line.contains(&format!("child of {pid},")), "{line}");
    }
    let path = shell.canonicalize().unwrap();
    let path = path.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(shell_line.ends_with(path), "{shell_line}");
    let host = host_line.to_lowercase();
    assert!(
        [r"\conhost.exe", r"\openconsole.exe"]
            .iter()
            .any(|name| host.ends_with(name)),
        "{host}"
    );
}

#[test]
fn idle_ram_script_fails_without_a_shell() {
    let dir = TestDir::new("idle ram without shell");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    // Termhaus opens its window anyway, to explain what happens.
    for shell in ["pwsh.exe", "powershell.exe"] {
        fs::write(bin.join(shell), "not a program").unwrap();
    }

    let (code, output) = measure_idle_ram(&dir, "-LimitMB 4096 -ShellSeconds 5");

    assert_ne!(code, 0, "it measured a terminal without a shell:\n{output}");
    assert!(output.contains("has no shell"), "{output}");
}

#[test]
fn idle_ram_script_fails_at_exactly_the_limit() {
    let dir = TestDir::new("idle ram limit");
    let under_limit = |bytes: u32| {
        let command = format!(
            "-Command \". '{}'; Test-UnderLimit {bytes} 100\"",
            measure_script().display()
        );
        let (code, output) = run_powershell(&dir, &command);
        assert_eq!(code, 0, "{output}");
        output.trim().to_owned()
    };

    assert_eq!(under_limit(104_857_599), "True");
    assert_eq!(under_limit(104_857_600), "False");
}

#[test]
fn repository_follows_the_review() {
    let read = |path: &str| {
        let path = repository().join(path);
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    };
    let assert_mentions = |path: &str, expected: &[&str]| {
        let content = read(path);
        for expected in expected {
            assert!(content.contains(expected), "{path} lacks {expected}");
        }
    };

    assert_mentions(
        ".github/workflows/ci.yml",
        &[
            "scripts/fetch-conpty.ps1 -Configuration debug",
            "scripts/fetch-conpty.ps1 -Configuration release",
            "scripts/measure-idle-ram.ps1",
            "scripts/package.ps1",
            "actions/upload-artifact",
            "idle-ram-${{ github.event.pull_request.head.sha || github.sha }}",
        ],
    );
    assert_mentions("REVIEW.md", &["claude", "codex", "agent", "gpui-kit"]);
}

#[test]
#[ignore = "helper process of the test about a huge title"]
fn writes_a_huge_title() {
    write_repeated("\x1b]0;", "title ", 64 * MB, "\x07");
}

#[test]
#[ignore = "helper process of the test about an endless sequence"]
fn writes_an_endless_sequence() {
    // A link, up to the start of the next sequence.
    write_repeated("\x1b]8;;https://", "link", 64 * MB, "");
}

#[test]
#[ignore = "helper process of the test about combining marks"]
fn writes_millions_of_combining_marks() {
    write_repeated("e", "\u{301}", 16 * MB, "\r\n");
}

#[test]
#[ignore = "helper process of the test about a long and fast output"]
fn writes_many_lines() {
    let line = "The quick brown fox jumps over the lazy dog: \x1b[32mñandú\x1b[m 漢字\r\n";
    write_repeated("", line, 16 * MB, "");
}

/// Writes some text over and over to the terminal, and then the answer to a question to the file.
fn write_repeated(start: &str, text: &str, bytes: usize, end: &str) {
    let Some(file) = env::var_os(HELPER_FILE) else {
        return;
    };
    enable_escape_sequences();
    let block = text.repeat(1024);
    let mut console = io::stdout().lock();
    console.write_all(start.as_bytes()).unwrap();
    for _ in 0..bytes / block.len() {
        console.write_all(block.as_bytes()).unwrap();
    }
    console.write_all(end.as_bytes()).unwrap();
    drop(console);
    fs::write(file, ask_for_the_size_in_pixels() + "\n").unwrap();
}
