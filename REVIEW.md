# Review of Milestone 1

What was tried by hand before Milestone 2, what is still wrong, and what was decided.

## Coding agents inside Termhaus

On 2026-12-30, with the package that `scripts/package.ps1` makes (Microsoft's ConPTY 1.25.261218001), on
Windows 11 build 26300 with PowerShell 7.7.1 from the Microsoft Store as the shell. The window was real,
but on a hidden desktop like the one of the tests: a script sent the keys and the changes of size, and
the results were judged on screenshots. Nobody has used them for a day's work yet.

| Program | What was done | Result |
|---|---|---|
| `claude` 2.1.358 | Start, trust the folder, ask for a table with accents, Japanese, Thai and emoji, resize the window while it wrote a long answer, interrupt it with Esc, leave with Ctrl+C | Works |
| `codex` 0.180.0 | The same requests, started with `-c windows.sandbox=unelevated` to skip the setup of its sandbox | Works |
| `agent` 2026.12.29-c9d2c23 (Cursor) | Without an account: `--help`, `status`, the login screen, resize it, leave with Ctrl+C | Works, but no conversation was tried |

After each one, the prompt of the shell came back.

Still to do: a conversation with `agent`, which needs a Cursor account.

## What is still wrong

- **Programs that outlive the window.** Windows starts Microsoft Store apps outside of the job object of
  Termhaus, and whatever they start is outside too. With PowerShell from the Store, closing the window
  ends the shell and what runs in its console, but not the programs that are hidden or have their own
  window. The background server of `codex` is one of them. If Termhaus is killed, a command that was
  running goes on too. Shells that are ordinary programs, such as Windows PowerShell, are not affected.
  Windows has a policy for new processes that keeps them all in a job
  (`PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY`), but every program started from the shell would then run
  with the identity of the PowerShell package. This needs a decision.
- **More memory than the target of around 50 MB.** Idle, with an NVIDIA RTX 4060, it takes 57 to 66 MB
  (WorkingSet64) and 70 to 74 MB (PrivateMemorySize64). Most of the second comes with the driver of the
  card: with the software renderer of Windows it takes 54 MB and 26 MB. The machines of CI have no graphics
  card, so CI doesn't tell how much it takes with one. That has to be measured on a real computer.
- **Joined emoji.** `alacritty_terminal` gives each part its own cells: 👩‍🚀 looks like a woman and a rocket
  in `codex`, and like only a woman in `claude`.
- **Lines with characters from another font**, such as Japanese, Thai or emoji, are drawn one pixel lower.
  It shows as small gaps in the borders of tables.

## gpui-kit: dropped

[gpui-kit](https://github.com/longbridge/gpui-kit) 1.2.0 is a set of widgets for GPUI. A copy of this
milestone got its window, its title bar and two tabs around the terminal, to compare it with the original.
Memory is the average of three runs of `scripts/measure-idle-ram.ps1`:

| | Without | With | Difference |
|---|---|---|---|
| Crates it depends on | 264 | 357 | +93 |
| `termhaus.exe` | 10.99 MB | 16.90 MB | +54 % |
| WorkingSet64 | 63.58 MB | 69.14 MB | +5.56 MB |
| PrivateMemorySize64 | 73.74 MB | 80.54 MB | +6.80 MB |

- Termhaus is already above its target of around 50 MB, and this goes the other way.
- Most of what it brings is for other programs: HTML and Markdown parsers, the types of the Language Server
  Protocol, text editing, file watching, a time zone database.
- The tabs that come next are little work with the elements of GPUI itself.

What is lost are its text fields, menus and dialogs. It uses the same GPUI 0.3 as Termhaus, so it can be
added later if the settings need them.
