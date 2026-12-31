<p align="center">
  <img src="icon.svg" width="104" alt="Termhaus" />
</p>

<h1 align="center">Termhaus</h1>

<p align="center">
  <strong>A native Windows terminal that opens straight into PowerShell.</strong><br>
  One pane, no telemetry. Built with Rust, GPUI and ConPTY.
</p>

<p align="center">
  <a href="REVIEW.md">Milestone review</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="README.es.md">Leer en español</a>
</p>

<p align="center">
  <img src="demo.svg" width="1000" alt="Illustrated PowerShell session. Try the same loop in a fresh window." /><br>
  <sub>Illustrated PowerShell session. Try the same loop in a fresh window.</sub>
</p>

Termhaus starts PowerShell 7 when it finds `pwsh.exe` and falls back to Windows PowerShell. The first milestone covers a single resizable window and keyboard input. Tabs, settings, scrollback, mouse selection and clipboard support are still ahead.

## Try it

After building, type this line into the shell. Resize the window while a longer command is printing to see how the text wraps.

```powershell
1..3 | ForEach-Object { "Hello, $_" }
```

The [first milestone review](REVIEW.md) covers interactive sessions with Codex and Claude Code on Windows 11. It also records two rendering issues you may notice in terminal apps. Some joined emoji split into separate characters, and fallback fonts can leave gaps in table borders.

## Build from source

Use Windows 10 or 11 x64, [stable Rust](https://rustup.rs) with the MSVC target and Visual Studio C++ Build Tools with a Windows SDK. The helper scripts use PowerShell 7.

```powershell
git clone https://github.com/edzondev/termhaus.git
cd termhaus
cargo build --release --locked
.\target\release\termhaus.exe
```

Windows supplies the default console host. For a newer Microsoft ConPTY build, run `pwsh scripts/fetch-conpty.ps1`. It downloads and verifies `conpty.dll` and `OpenConsole.exe` and puts them next to the executable.

To share a build, run `pwsh scripts/package.ps1`. The ZIP in `target\dist` includes the licenses. Keep the executable, DLL and console host together.

## What runs where

[GPUI](https://www.gpui.rs) draws the window. [alacritty_terminal](https://crates.io/crates/alacritty_terminal) keeps the terminal grid, and ConPTY connects it to PowerShell.

Closing the window normally ends the shell and its child processes. Windows can put Microsoft Store apps outside the terminal’s job object. With PowerShell from the Store, a hidden server or an app with its own window may keep running. Stop those processes explicitly when you are done.

## Checks and memory

```powershell
pwsh scripts/check.ps1
pwsh scripts/measure-idle-ram.ps1
```

The first script checks formatting, lints, tests and the release build. The second measures `termhaus.exe` alone after the shell starts. Both the working set and private memory must stay below 100 MiB. The shell and console host are excluded.

On the [Windows 11 test machine](REVIEW.md) with an RTX 4060, the idle working set was **57–66 MiB** and private memory was **70–74 MiB**. Graphics drivers affect both figures.

## License

[MIT](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) for bundled components.
