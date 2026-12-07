# Plan: popups and scripts

Status: implemented (unreleased), except section 6. Where the build differs
from the first draft, this plan was updated to match; see "Decisions made
while building" at the end.

Two related features that share one launcher:

- **Popups**: commands defined in `ide.json`, typically opened in a floating
  window for a quick, throwaway job (open nvim, paste text, edit, quit, gone).
- **Scripts**: executable files in `.ide/scripts/` that `ide` lists and runs,
  asking for the variables they declare before running them.

Both produce the same thing: a command to run, either in a **float** or as a
normal tab in a **folder**. Nothing here adds a new kind of tab.

## 1. Run targets

Every launch goes to one of two places:

| `run` | What happens |
| --- | --- |
| `float` | A large window centered over the current tab. When the program exits, the float closes by itself. |
| `folder` | A new, ordinary terminal in the scripts folder (see below). Every run opens a new terminal. |

There is no "lifetime" or "close" setting: each target has one fixed,
predictable behaviour.

Defaults: popups run in a `float`, scripts in the `folder`. A popup's `run` field
or a script's `# @run` annotation changes the default, and the launch form can
override it for a single run.

### 1.1 The scripts folder

Terminals that runs create go into a folder named by the config's
`scriptsFolder` setting:

```json
"scriptsFolder": "Scripts"   // the default when the setting is omitted
"scriptsFolder": ""          // no folder: new terminals go at the end of the config, next to the others
```

- The folder is created the first time it is needed, at the end of the config.
  If a folder with that name already exists (for example because it was saved),
  runs are added to it.
- The run goes into the config of the current selection (or of the active tab
  when started from Terminal mode), and that config's `scriptsFolder` applies.
- These terminals are ordinary sessions: `r`, `x`, `e`, `d`/`y`/`p` and saving all
  work. To clean up, `x` on the folder closes all of them (asking first if any are
  running), and collapsing it hides them.
- They are created with `lazy: true`. They still start immediately when created,
  but if they are saved, they will not run again the next time `ide` starts until
  they are opened. This prevents a saved deploy from running at startup.
- Tab name: the popup name, or the script file name without its extension
  (`deploy`). Duplicate names are fine; the info panel shows the full command.

### 1.2 Floats

- Size: 90% of the width and 85% of the height of the area above the status
  line, with a border that shows the name. The float's PTY is sized to the inner
  area and resized with the window.
- Only one float exists at a time (see Open questions).
- **The program exits with status 0:** the float closes at once and you are back
  where you were.
- **The program exits with a non-zero status:** the float stays, with the exit
  status in its border, so the error can be read. Any key closes it.
- **While the program runs**, Terminal mode sends every key to it, Esc included
  (nvim needs it).
- **The navigation key** enters Navigation mode with the float still shown:
  - `x` closes the float and asks for confirmation first, since the program is
    still running. This is the same key and confirmation as closing a tab.
  - `Esc` or the navigation key goes back into the float.
  - `m` moves it into the scripts folder as a normal terminal, for a long task
    that was started as a float. The process keeps running.
  - Moving to another tab (`j`/`k`, `Enter`, digits) **hides** the float. The
    process keeps running and the status line shows that a float is hidden.
    The popup's key, or choosing it again in the Run window, shows it again.
- Select mode and Click mode work on the float like on any screen.
- Quitting `ide` stops a float's process like every other session.

## 2. Popups (config)

A new top-level list in each config file:

```json
{
  "popups": [
    { "name": "scratch", "command": "nvim {tmpfile}", "key": "alt+e" },
    { "name": "htop", "command": "htop" },
    { "name": "tests", "command": "cargo test", "run": "folder", "cwd": "." }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `name` | Required. Shown in the Run window, the float border and the tab name. |
| `command` | Required. Run through the user's shell with `-c`, like tab commands. |
| `key` | Optional. Runs the popup from any mode. Without a key, the popup is only started from the Run window. |
| `run` | `float` (default) or `folder`. |
| `cwd` | Optional, relative to the project, like tabs. Default: the project directory. |

- `{tmpfile}` in `command` is replaced by the path of a new empty temporary
  file, which is deleted when the session ends.
- Keys are validated like the existing keys: a popup key that collides with the
  navigation, select or click key, or with another popup's key, is a config error.
- When a popup's key is pressed while its float is hidden, the float is shown
  again rather than started a second time.

## 3. Scripts

### 3.1 Discovery

- Every file directly in `<project>/.ide/scripts/` is listed, sorted by name.
  Any language works; the file is run directly, so its shebang chooses the
  interpreter.
- Files that are not executable are listed, but dimmed with the hint
  `chmod +x`, and cannot be run.
- The directory is read again every time the Run window opens, so new scripts
  show up without restarting `ide`.

### 3.2 Annotations

`ide` reads only the comment block at the top of the file: the lines that start
with `#`, after an optional shebang, up to the first line that does not. Lines
of the form `# @name ...` are annotations; other comments are ignored.

```sh
#!/usr/bin/env bash
# @description Deploy a branch to an environment
# @key alt+d
# @run folder
# @var BRANCH  "Branch to deploy"  default=main
# @var TARGET  "Environment"       choices=staging,prod
# @var DRY_RUN "Dry run"           type=bool default=true
set -euo pipefail
echo "Deploying ${BRANCH:?} to ${TARGET:?}"
```

| Annotation | Meaning |
| --- | --- |
| `@description <text>` | Shown in the Run window's info panel and the launch form. |
| `@key <key>` | Same as a popup's `key`. |
| `@run float\|folder` | The default target. Default: `folder`. |
| `@var NAME "Label" [options]` | A variable to ask for. `NAME` must be a valid shell variable name. |

`@var` options:

| Option | Meaning |
| --- | --- |
| `default=<value>` | A literal default value. Defaults are never evaluated as shell code. |
| `choices=a,b,c` | The value is one of these; the field cycles. The first one is the default unless `default=` is set. |
| `type=bool` | A toggle; passed as `true` / `false`. |

An annotation that cannot be parsed is shown as an error on that script in the
Run window, and the script cannot be run until it is fixed. Misspelled
variables are not silently ignored.

### 3.3 How values are passed

Variables are passed as **environment variables**. They are never substituted
into the script text. `ide` builds the command

```
env BRANCH='main' TARGET='staging' DRY_RUN='true' ./.ide/scripts/deploy.sh
```

with each value single-quoted for the shell, and runs it from the project
directory, like any tab command. Using `env` keeps this working in shells
without `VAR=value cmd` syntax, such as older fish. Because the values are part
of the command:

- the session window shows exactly what ran,
- `r` restarts with the same values,
- saving the tab saves them.

The script stays runnable outside `ide`: `BRANCH=main TARGET=prod ./deploy.sh`.

The last values entered for each script are remembered while `ide` runs
(not saved), so running it again is usually just Enter.

## 4. The Run window

Opened with `o` in Navigation mode. It lists the popups of every open config,
then the scripts, each with its key, if it has one.

```
 Run
 ─────────────────────────────
  Popups
   scratch          alt+e
   htop
  Scripts
 > deploy           alt+d
   seed-db
   build-docs       (chmod +x)
```

- `j`/`k` move, `/` starts a filter by name (typed; ↑/↓ or Ctrl+N/P move
  meanwhile, Esc clears it), `Enter` opens the launch form, and `Esc` goes back.
- The info panel shows the description, the command or path, and the variables.

### 4.1 The launch form

Always shown when a popup or script is started from the Run window, even
with no variables, because it is also where the target is chosen. It reuses the
existing window form fields (text, toggle, cycle):

```
 deploy — Deploy a branch to an environment
 ─────────────────────────────────────────────
 BRANCH    main
 TARGET    ‹staging›
 DRY_RUN   [x]
 ─────────────────────────────────────────────
 Run in    ‹Folder›
 ─────────────────────────────────────────────
 [r] Run    [Esc] Cancel
```

- `Run in` cycles between `Folder` and `Float`. It starts at the remembered
  choice for this item, otherwise at its default (section 1).
- `Enter` on the last field, or `r`, runs it.

### 4.2 Running with a key

A popup or script key runs it **without the form**, using the remembered or
default values and target. If a variable has neither a remembered value nor a
default, the form opens instead.

## 5. Implementation outline

Each step should be usable and tested on its own.

1. **Float infrastructure** (`app.rs`, `ui.rs`).
   - `App` gets `float: Option<Float>` next to `mode`, not a new `Mode` variant,
     so Select and Click work on top of it unchanged. `Float` holds a
     `Session`, its name, whether it is hidden, and where it came from (so its
     key can show it again).
   - Input routing: in Terminal mode, keys go to the visible float's session,
     and otherwise to the active tab.
   - Rendering: draw the active tab, then the bordered float on top; resize its
     PTY with the window.
   - Exit handling: close on exit 0, keep it with the status on failure, any key
     closes.
   - Navigation mode with a float: `x` (confirm while running), `Esc`, `m`, and
     hide when another tab is chosen. Show the hidden float in the status line.
   - Process cleanup reuses `session::stop_all`.
2. **Popups in config** (`config.rs`): `RawPopup`, `scriptsFolder`, key
   validation, saving them back unchanged. Global popup keys in `input.rs`.
   `{tmpfile}` creation and removal.
3. **Run into folder**: find or create the scripts folder in the right config,
   add a lazy session, and start it.
4. **Script discovery and annotations** (new `src/scripts.rs`): list the
   directory, parse the header, report errors per script. Unit tests for the
   parser.
5. **Run window and launch form** (`app.rs`, `ui.rs`): a new mode for the list
   and filter, and the form built on the existing `Edit` fields; remembered
   values and targets.
6. **Script keys**: register `@key` keys the same way as popup keys. Rescan
   when the Run window opens, and at startup, to pick up keys.
7. **Docs**: README sections for popups, scripts, the Run window and floats;
   `examples/ide.json`; CHANGELOG.

PTY tests in `tests/pty.rs` should cover these: float opens and closes on exit 0,
stays on failure, `x` asks while running, hide and show, a script run with
variables ends up with the right environment, and repeated runs land in one
folder.

## 6. Later

- `"output": "clipboard"` on a popup: when the session ends, copy the contents
  of `{tmpfile}` to the clipboard. This turns the scratch popup into
  "paste, edit, `:wq`, paste anywhere".
- Configurable float size.
- Global scripts shared by all projects (for example `~/.config/ide/scripts/`).

## 7. Open questions

- **More than one float.** One at a time. Starting a different float while
  one runs shows the running one with a hint to close it (`x`) first; a
  finished one is replaced. Should hidden floats stack instead?
- **Successful output in a float.** A script that prints a result and exits
  with 0 closes before the result can be read. Should it use `@run folder`, or
  should there be an annotation to keep the float open after any exit?
- **Script keys and rescanning.** A script's key only works once `ide` has read
  the script, at startup or the next time the Run window opens. Is that
  acceptable, or should `.ide/scripts/` be watched?

## 8. Decisions made while building

- **Filtering uses `/`.** Typing to filter right away would conflict with `j`/`k`
  moving, so the filter starts with `/`, as in Vim and less.
- **A second float doesn't ask.** Rather than a confirmation that replaces the
  running float, `ide` shows the running one in Navigation mode, where `x`
  closes it (with the usual confirmation).
- **The info panel is left out while a float is shown in Navigation mode**,
  because `x` and `m` act on the float there, not on the selected row. The
  status line lists the float's keys instead.
- **Keys of other configs' popups are active too.** The first popup with a
  key wins. Within one config, a duplicate key is a config error. A script
  key that is already taken (by ide, a popup or an earlier script) shows as
  that script's problem. Changing the navigation, select or click key to a
  popup's or script's key is refused.
- **Popup and script keys don't fire while text is being typed** (prompts,
  the edit window, the form's text fields, the Run window's filter).
