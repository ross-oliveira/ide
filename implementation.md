# ide — Implementation specification

## 1. Objective

Build `ide`, a lightweight, keyboard-only terminal multiplexer and project workspace launcher written in Rust. Running `ide` from a project directory opens predefined terminal sessions such as Neovim, Lazygit, a development server and a shell. All sessions remain interactive and continue running when hidden.

This is a pure terminal user interface (TUI), not a GUI. It must work in a normal terminal, over SSH, and on headless Linux (including NixOS) and macOS. No graphical dependencies, display server, browser runtime or mouse interaction.

## 2. Core principles

- KISS is the primary engineering principle. Implement the smallest solution that satisfies the requirements.
- Reuse existing PTY, terminal emulation and TUI libraries rather than implementing terminal protocols from scratch.
- Prefer straightforward data structures, functions and ownership. Introduce abstractions only when they solve a demonstrated problem. Avoid trivial wrappers, one-line methods that add no meaning, unnecessary variables and speculative extensibility.
- Keep the application responsive and resource-efficient. Do not redraw hidden sessions or continuously poll idle processes unnecessarily.
- Keep existing terminal applications usable without requiring plugins or modifications to them.
- Keyboard-only interaction throughout. Do not enable host mouse capture.

## 3. Scope

### Required MVP

- Start configured terminal sessions from `ide.json`.
- Display one active terminal and a sidebar listing all sessions.
- Switch sessions instantly while background processes continue running.
- Create, close and restart sessions from keyboard navigation mode.
- Toggle sidebar visibility and resize the active terminal correctly.
- Handle terminal input/output, colors, cursor movement, alternate screen, Unicode and common interactive applications.
- Restore the host terminal on normal exit and recoverable errors.

### Explicitly out of scope

Split panes, nested workspaces, mouse interaction, graphical interface, plugins, remote daemon, detach/reattach, persistence after exiting, full tmux compatibility, Windows support and a custom terminal emulator. Do not implement these preemptively.

## 4. Technology

Use stable Rust and Cargo. Target Linux and macOS first.

| Library | Responsibility |
| --- | --- |
| `portable-pty` | Spawn child processes with independent pseudoterminals; read, write and resize PTYs |
| `vt100` | Parse terminal byte streams and maintain screen state |
| `tui-term` | Render terminal screen state inside Ratatui |
| `ratatui` | Sidebar, layout, status line and rendering |
| `crossterm` | Host raw mode, terminal lifecycle, keyboard input and resize events |
| `serde`, `serde_json` | Deserialize and validate configuration |

Verify current crate APIs and compatible versions before implementation. Use the `vt100` version compatible with `tui-term`; do not create duplicate incompatible parser types. These are proposed dependencies, not an obligation to retain a library that fails required compatibility tests. Replace a library only with a documented reason. No async runtime is required initially.

## 5. Project configuration

Look for `ide.json` in the directory from which `ide` is launched. Resolve relative paths against that directory (not against a tab's working directory). Do not search parent directories automatically in the MVP.

Example:

```json
{
  "navigationKey": "ctrl+space",
  "sidebarVisible": true,
  "tabs": [
    { "name": "Editor", "command": "nvim ." },
    { "name": "Git", "command": "lazygit" },
    { "name": "Server", "command": "pnpm dev", "cwd": "./apps/web" },
    { "name": "Shell", "command": "zsh" }
  ]
}
```

- `tabs`: ordered array; each tab has a nonempty `name` and `command`, plus optional `cwd` (defaults to project root).
- `navigationKey`: configurable host key combination; default `ctrl+space` (often encoded as NUL). Document terminal-dependent limitations and provide an alternative such as `ctrl+g`.
- `sidebarVisible`: optional boolean, defaults to `true`.
- Run configured command strings using the user's shell with `-c` so quoting and shell syntax work normally. A new ad hoc shell should launch the user's shell directly and interactively; fall back to `/bin/sh` if `$SHELL` is unavailable.
- If configuration is missing, start one interactive shell. If configuration is invalid, print an actionable error before entering raw mode. An empty tabs array also starts one shell.
- Preserve the inherited environment and set an honest child `TERM` value supported by the emulator. Do not blindly advertise capabilities that are not implemented.
- Security: configuration runs arbitrary commands. Document that users should only launch trusted project configurations. Do not silently auto-discover or execute other project files.

## 6. UI

```text
┌─ ide / project ─┬─ Editor ──────────────────────┐
│ > Editor        │  1  fn main() {               │
│   Git           │  2      println!("Hi");        │
│   Server ●      │  3  }                         │
│   Shell         │  ~                            │
│                 │                               │
├─────────────────┴───────────────────────────────┤
│ TERMINAL · Ctrl+Space: Navigate                 │
└─────────────────────────────────────────────────┘
```

This is illustrative; use terminal-native characters and colors. The sidebar should have a modest fixed width, truncated labels and clear active/selected indicators. Show running, exited or failed states without relying solely on colors. The content area is a real interactive terminal, not captured plain-text output. The status line shows the current mode and relevant shortcuts. In small terminal windows, hide or shrink the sidebar as needed and avoid zero-sized PTYs. When the sidebar is hidden, give the active session the full available content width. A status line may remain.

## 7. Keyboard navigation

There are exactly two primary modes: Terminal and Navigation. Start in Terminal mode with the first tab active.

### Terminal mode

Forward keyboard input to the active session, except the single configured navigation toggle. Do not intercept ordinary Vim bindings, Ctrl+C, Ctrl+D, Escape, arrows or Alt combinations merely for IDE convenience. The configured toggle is intentionally reserved and cannot simultaneously be sent to the child as an ordinary key.

### Navigation mode

The same toggle enters/exits this mode. Consume navigation keys locally; do not send them to child processes. On entry, initialize sidebar selection to the active session. Moving selection does not change the active session until confirmed.

| Key | Action |
| --- | --- |
| `j` / `k`, Down / Up | Move selection down/up, clamped at ends |
| `Enter` | Activate selected session and return to Terminal mode |
| `1`–`9` | Activate corresponding existing tab and return to Terminal mode |
| `n` | Create a new interactive shell in project root, activate it, return to Terminal mode |
| `x` | Close selected session after confirmation if running |
| `r` | Restart selected session after confirmation if running |
| `b` | Toggle sidebar visibility |
| `q` | Quit IDE after confirmation if sessions are running |
| `Esc` / navigation toggle | Cancel selection and return to Terminal mode |

Confirmation prompts are temporary UI states, not additional primary navigation modes. Use `y` to confirm, `n` or Esc to cancel. Never forward confirmation keystrokes to the child. Unknown navigation keys do nothing. When the sidebar is hidden, entering Navigation mode temporarily reveals it; exiting restores the user's persistent visibility preference. Closing an active tab selects the nearest remaining tab; closing the last tab opens a new shell. A failed or exited tab remains visible and can be restarted. Exiting the final shell does not automatically quit the IDE.

## 8. Architecture

```text
Host terminal
    │ keyboard / resize events
    ▼
Main UI loop (Ratatui + Crossterm)
    │ input routing + session lifecycle
    ├── Session A: PTY ↔ Neovim   + screen parser
    ├── Session B: PTY ↔ Lazygit  + screen parser
    └── Session C: PTY ↔ server   + screen parser
           ▲
           └── PTY reader threads → event channel → UI loop
```

Each session owns its identity, display name, launch specification, PTY master, writer, child handle, screen parser and lifecycle state. Use stable session IDs for events rather than tab indices (indices change when tabs are removed). Associate events with a session generation so delayed output from a restarted process cannot affect its replacement.

Suggested modules (adjust if simpler):

```text
src/
  main.rs       entrypoint, startup and terminal restoration
  config.rs     configuration and validation
  app.rs        app state, event loop, navigation and lifecycle
  session.rs    PTY creation, process handling, output and resizing
  input.rs      key encoding and input routing
  ui.rs         Ratatui layout and rendering
```

Use a main UI loop as the owner of application state. A blocking reader thread per PTY is adequate for the MVP. Reader threads send raw byte chunks through a bounded channel; the main loop feeds them into the correct parser, including hidden sessions. Handle channel shutdown and EOF explicitly. Use a bounded per-iteration output-processing budget so a busy server cannot starve keyboard input. Coalesce redraws, redraw only when visible state changes and cap excessive frame rates (e.g. 60 FPS). Do not hold a lock during blocking I/O. If PTY writes can block the UI, use a bounded writer queue or another simple nonblocking design. Never discard terminal bytes merely to keep the display fast.

## 9. Terminal compatibility (critical)

PTY multiplexing is relatively straightforward. Correct emulation and input translation are the main technical risks.

- Read raw bytes from the PTY, not lines or independently decoded UTF-8 chunks. Let the parser handle fragmented control sequences and multibyte characters.
- Route keys using terminal-compatible encodings, not textual key names. Support printable Unicode, Enter, Backspace, Tab, Escape, control keys, arrows, Home/End, Insert/Delete, Page keys, function keys and common modifiers.
- Account for application cursor/keypad modes and other child-requested input modes where supported. Forward bracketed paste appropriately; pasted content must never trigger IDE navigation shortcuts.
- Render cursor position/visibility, styling, colors, wide characters and alternate screens as supported by the emulator. Prevent child output from being written directly to the host terminal.
- Evaluate terminal query/response support (e.g. device status and cursor position reports). If the chosen parser does not handle a required query or mode, implement narrowly scoped support or replace it with an appropriate emulator library. Do not claim complete xterm compatibility.
- Do not forward arbitrary child OSC/DCS sequences directly to the host. Clipboard integration and advanced protocols are non-goals unless needed for basic functionality; document limitations.
- On host resize or sidebar visibility changes, compute the content dimensions, resize the active PTY and its parser coherently. Hidden sessions may retain their previous dimensions until activation; resize them to current dimensions before displaying them. Avoid resizing every session on each tab switch.
- Keep host input in raw mode, avoid host mouse capture, and ensure Ctrl+C reaches the active child as terminal input rather than shutting down `ide`.
- Do not promise perfect behavior for every terminal application; validate the applications listed in acceptance tests first.

## 10. Process lifecycle and shutdown

Spawn tabs in configuration order without waiting for an application to finish. A failed spawn must not prevent other tabs from starting. Show the error in that tab and allow restart.

When a process exits, record its exit status and retain the screen contents. Reap exited children. On restart, stop the old session and create a fresh PTY/parser. On close or IDE shutdown, clean up session processes and PTY resources. Handle descendant processes using appropriate Unix PTY/process-group lifecycle mechanisms; do not assume killing a shell necessarily kills every subprocess. Use bounded graceful shutdown and forced termination where necessary. Detached descendants may escape normal cleanup; document that limitation and test common server subprocess trees. Ensure reader threads can terminate when sessions close; do not join a blocked reader indefinitely.

Use an RAII terminal guard to restore raw mode, alternate screen, cursor visibility and other host modes changed by the application. Handle normal errors and panics where practical, plus SIGTERM/SIGHUP if supported. SIGKILL and some crashes cannot be recovered from; document `reset` or `stty sane` as recovery options.

No daemon: closing `ide` ends its managed sessions. SSH disconnection does not provide tmux-style persistence.

## 11. Implementation sequence

1. **Compatibility spike:** create one PTY, render its output in Ratatui, forward keys, resize it, and run Neovim and Lazygit. Verify input modes, colors and alternate screens before building the sidebar.
2. **Multiplexing:** manage multiple sessions, independent parsers, output routing, stable IDs and background processing. Implement tab switching and lifecycle handling.
3. **UI and navigation:** sidebar, mode toggle, selection, key map, status line, visibility and confirmations.
4. **Configuration:** parse `ide.json`, validate paths and commands, launch tabs and support default shell behavior.
5. **Reliability:** cleanup, failure handling, bounded event processing, terminal restoration and resize edge cases.
6. **Verification and packaging:** automated tests, manual compatibility matrix, release build and README with install/run instructions and known limitations. Keep Cargo.lock committed for reproducibility. Provide Nix build support only if needed; do not overcomplicate the initial distribution.

## 12. Acceptance criteria

- `cargo build --release`, `cargo test`, `cargo fmt --check` and `cargo clippy -- -D warnings` succeed.
- Running `ide` with the example configuration launches independent sessions and displays the first configured tab.
- Neovim can open, edit and save files; insert/normal mode, Escape, navigation keys, Unicode and terminal resize work.
- Lazygit can navigate its UI and exit normally. Its alternate screen does not corrupt other sessions.
- A development server continues producing output while hidden, and a later tab switch shows its current state. A high-output session does not make navigation unresponsive.
- Ctrl+C interrupts the active foreground process without terminating IDE. Ctrl+D is forwarded correctly.
- Navigation commands never leak to child sessions; ordinary typing does not switch tabs. Paste is not interpreted as navigation.
- Sidebar toggle and host resize produce correct terminal dimensions and no stale layout artifacts.
- New, close, restart and quit actions work; late events from closed/restarted sessions are ignored.
- Missing/invalid config, missing executables, invalid working directories, process exits and tiny terminal sizes are handled without crashing.
- Host terminal is restored after normal exit and simulated recoverable failures; managed server processes are cleaned up.
- Test on Linux and macOS, including an SSH session where available. Clearly distinguish verified results from untested platforms or features.
- No mouse handling or graphical dependencies are introduced.

## 13. Testing and deliverables

Unit-test config validation, navigation state transitions, key encoding, layout dimensions and stale event rejection. Integration-test PTY spawning, byte output, resizing, exits and shutdown using deterministic shell commands. Manually test interactive applications, actual host terminal keyboard encoding and SSH behavior. Record any unsupported escape sequences or application features discovered.

Deliver a working Rust repository, `Cargo.toml`, `Cargo.lock`, source, tests, example `ide.json` and concise README. The README must describe setup, key bindings, trusted configuration, process lifecycle, supported environments and limitations.

The coding agent should implement and test the project, not merely generate a plan. Prefer a small working implementation over speculative features. If a dependency cannot provide a required behavior, explain the issue and choose the simplest reliable alternative. Report actual test results and outstanding limitations; do not assert unverified compatibility.
