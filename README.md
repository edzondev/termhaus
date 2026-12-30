# Termhaus

A native terminal for Windows, written in Rust with [GPUI](https://www.gpui.rs) and
[`alacritty_terminal`](https://crates.io/crates/alacritty_terminal). No telemetry.

It is at its first milestone: a window with one pane that runs PowerShell 7 (`pwsh.exe`) or, if it is
not installed, Windows PowerShell. Scrolling back, selecting, copying and pasting with the mouse, tabs
and settings are still to come.

## Build

It needs 64-bit Windows 10 or 11, [Rust](https://rustup.rs) and the C++ build tools of Visual Studio
with a Windows SDK.

```powershell
cargo build --release
.\target\release\termhaus.exe
```

Optionally, use the latest console host from Microsoft instead of the one included in Windows. This
downloads `conpty.dll` and `OpenConsole.exe`, checks them and places them beside `termhaus.exe`:

```powershell
pwsh scripts/fetch-conpty.ps1
```

## Develop

```powershell
pwsh scripts/check.ps1             # Format, lints, tests and release build
pwsh scripts/measure-idle-ram.ps1  # Memory of the idle release build: 100 MB at most
```

Closing Termhaus ends everything that was started from its shell, including programs with their own
window.
