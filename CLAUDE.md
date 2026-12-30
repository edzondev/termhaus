# Termhaus

Native Windows terminal (x86_64-pc-windows-msvc) in Rust: a GPUI window over `alacritty_terminal` and ConPTY.

- Code, comments, docs and UI in English. No telemetry: the app has no network code.
- Don't use `portable-pty` or `libghostty-vt`.
- `pwsh scripts/check.ps1` runs format, lints, tests and the release build. It must pass before a PR; CI runs it too.
- `pwsh scripts/measure-idle-ram.ps1` measures the release build: under 100 MB, around 50 MB as the target.
- `pwsh scripts/fetch-conpty.ps1` places Microsoft's `conpty.dll` and `OpenConsole.exe` beside `termhaus.exe`. `pwsh scripts/package.ps1` packs the three.
- Every child process lives in the job object created in `main`, except Microsoft Store apps and what they start. Start processes off the UI thread.
- `crates/termhaus/tests` drives the real `termhaus.exe` on a hidden desktop.
- `REVIEW.md` has the manual runs, the known problems and the decisions, such as not using gpui-kit.
