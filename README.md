# ide

## Why

`ide` grew out of how I used to organize my work in tmux. Every project got
the same few windows: Neovim, lazygit and a coding agent, plus whatever that
project needs, such as a Vite, Bun or Node.js server or a Sanity CMS studio.

Opening all of that by hand every time got old, so I started keeping an
`ide.sh` in each project that launched tmux with the right windows. It
worked, but tmux's keybindings are awkward for this: there is no easy way
to jump past the ninth window, and no folders or nesting. `ide.sh` was also
just my own convention, not something anyone else could pick up.

So I built `ide`: a simple terminal multiplexer that reads its layout from
an `ide.json` in the project, with Neovim-inspired navigation.

## What it is

A small, keyboard-only terminal multiplexer and project launcher. Run `ide` in
a project directory and it opens the terminal sessions listed in `ide.json`
(editor, git UI, dev server, shell, …) as tabs in a bar along the bottom (or
a sidebar, see [Layouts](#layouts)). Every
session is a real interactive terminal and keeps running while hidden.

`ide` has four modes: **Terminal** (keys go to the active session),
**Navigation** (manage tabs, folders and configs), **Select** (freeze the
screen and copy from it with Vim's keys) and **Click** (open the links on the
screen from the keyboard). See [Keys](#keys).

Besides tabs, `ide` runs one-off commands: [popups and scripts](#popups-and-scripts),
in a large floating window that closes when the program ends (a quick edit
in Neovim, say) or as a new tab in a `Scripts` folder. Scripts in
`.ide/scripts/` can declare variables that `ide` asks for before running them.

It is a plain TUI: it works in any terminal, over SSH and on headless Linux
and macOS. There is no daemon, mouse support, splits or detach/reattach.

![ide running Neovim with the bottom layout: a tab bar listing Editor, Git, a Web folder with Server and Tests, and Shell; below, smaller windows show the top, left and right layouts](https://raw.githubusercontent.com/ross-oliveira/ide/main/docs/screenshot.png)

## Install

Supported on macOS and Linux.

**Homebrew** (macOS and Linux):

```sh
brew install ross-oliveira/tap/ide
```

**Prebuilt binary** (macOS and Linux, installs to `~/.cargo/bin`):

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/ross-oliveira/ide/releases/latest/download/ide-installer.sh | sh
```

Binaries for each platform are also on the
[releases page](https://github.com/ross-oliveira/ide/releases).

**Cargo** (needs Rust 1.88+):

```sh
cargo install ide
```

**Nix**:

```sh
nix run github:ross-oliveira/ide                 # try it
nix profile install github:ross-oliveira/ide     # install
```

Or add `github:ross-oliveira/ide` as a flake input and use
`inputs.ide.packages.${system}.default`.

**From source**, with the included script. It builds a release binary,
installs it to `~/.local/bin` (or `$IDE_INSTALL_DIR`), and adds that directory
to `PATH` in your shell's startup file if needed:

```sh
git clone https://github.com/ross-oliveira/ide && cd ide
./install.sh                # ./install.sh --uninstall removes the binary
```

## Configure

`ide` reads `ide.json` from the directory it is started in (parent
directories are not searched), then every `ide.<name>.json` there, in name
order (see [Several configs](#several-configs)). `ide other.json` reads only
that file (relative to the current directory, which stays the project
directory). Everything below can also be set up from inside `ide` (`n`, `f`, `e`
and `c` while navigating, then Save in the config window), so you never have
to write the JSON by hand.
See [`examples/ide.json`](examples/ide.json):

```json
{
  "navigationKey": "ctrl+space",
  "sidebarVisible": true,
  "tabs": [
    { "name": "Editor", "command": "nvim ." },
    { "name": "Git", "command": "lazygit" },
    {
      "name": "Web",
      "collapsed": false,
      "tabs": [
        { "name": "Server", "command": "pnpm dev", "cwd": "./apps/web" },
        { "name": "Tests", "command": "pnpm test --watch", "cwd": "./apps/web" }
      ]
    },
    { "name": "Shell" }
  ],
  "popups": [
    { "name": "Scratch", "command": "nvim {tmpfile}", "key": "alt+e" },
    { "name": "Tests", "command": "pnpm test", "run": "folder" }
  ]
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `tabs` | one shell | Ordered list of tabs and folders. A tab has a non-empty `name`, an optional `command` (omitted: an interactive shell), an optional `cwd`, relative to the project directory, and `lazy` (default `false`): a lazy tab's command only starts when the tab is first opened. |
| folder | | An entry with `tabs` is a folder: a non-empty `name`, its own `tabs` (folders do not nest) and `collapsed` (default `false`). Folders take no `command`, `cwd` or `lazy`. |
| `navigationKey` | `ctrl+space` | Key that toggles Navigation mode: `ctrl+`/`alt+`/`shift+` plus a character, `space` or `f1`–`f12`. A bare printable key is rejected. |
| `selectKey` | `ctrl+alt+space` | Key that starts (and ends) [Select mode](#select-mode) from any mode, written like `navigationKey`. |
| `clickKey` | `alt+o` | Key that starts (and ends) [Click mode](#click-mode) from any mode, written like `navigationKey`. The three keys must differ. |
| `layout` | `bottom` | Where the tabs are listed: `bottom` or `top` (a one-line bar showing one config at a time), `left` or `right` (a sidebar). See [Layouts](#layouts). |
| `sidebarVisible` | `true` | Whether the tab list (sidebar or bar) is shown at startup. |
| `icons` | `auto` | Nerd Font folder and terminal icons in the sidebar: `on`, `off`, or `auto`, which shows them in terminals that bundle the Nerd Font symbols (kitty, WezTerm, Ghostty). Use `on` if your terminal font is a Nerd Font. |
| `override` | `false` | Open this config on its own, ignoring the others (see below). |
| `popups` | none | Commands to run on demand, from the Run window (`o`) or with their own key. See [Popups and scripts](#popups-and-scripts). |
| `scriptsFolder` | `Scripts` | The folder that popups and scripts run as tabs go into. `""`: no folder, they go at the end of the config. |

### Several configs

Besides `ide.json`, every `ide.<name>.json` in the project directory is
opened too, for example a personal, git-ignored `ide.local.json`. Its tabs
and folders come below those of `ide.json`, under a divider showing its name
(`local`). `ide.json` is the main config: its `navigationKey`, `layout`,
`sidebarVisible` and `icons` apply. If there is no `ide.json`, the main config starts empty and
is saved to `ide.json`.

A config with `"override": true` is opened alone, and its own key, layout,
tab list and icon settings apply. If several configs set `override`, `ide` asks at startup
which one to open (`j`/`k`, Enter; Esc quits) before starting anything.

Without any configuration, or when no config has a tab, a single shell is
opened.

Each `command` runs as `$SHELL -c '<command>'` (or `/bin/sh` if `$SHELL` is
unset), so quoting, pipes and `&&` work as usual. New ad hoc shells run
`$SHELL` interactively. Children inherit the environment with
`TERM=xterm-256color`.

An invalid file (bad JSON, unknown fields, empty names) doesn't stop `ide`:
it is listed in a notice at startup and left out (a broken `ide.json` is
replaced by an empty main config), so everything else still opens. Press any
key to continue or Esc to quit. Saving over a broken file asks first. Only a
file named on the command line (`ide <file>`) must be valid; otherwise `ide`
exits with status 2.

**Security:** `ide.json` and `ide.<name>.json` run arbitrary commands as you.
Only run `ide` in projects whose configuration you trust, just as with a
`Makefile` or `package.json` scripts. `ide` never reads or runs any other
project file.

## Keys

`ide` has four modes:

| Mode | Enter with | What it is for |
| --- | --- | --- |
| **Terminal** | (start), `Esc` or the navigation key from Navigation mode | Using the active session: every key goes to it |
| **Navigation** | navigation key (default Ctrl+Space) | Switching, adding, moving, closing and configuring tabs, folders and configs |
| **Select** | select key (default Ctrl+Alt+Space), from any mode | Selecting and copying text anywhere on the screen, the way you would in Neovim |
| **Click** | click key (default Alt+O), from any mode | Opening the links on the screen: step through them with `j`/`k`, open one with Enter |

`ide` starts in **Terminal mode**: every key goes to the active session except
the navigation, select and click keys. Ctrl+C, Ctrl+D, Esc, arrows, Alt combinations and Vim keys
all reach the program unchanged. Pasted text always goes to the program and
never triggers navigation.

Press the navigation key to enter **Navigation mode**. Keys there are consumed
by `ide` and never reach a session:

| Key | Action |
| --- | --- |
| `j` / `k`, Down / Up | Move the selection |
| `h` / `l`, Left / Right | Jump to the start of this config (or else the previous one) / to the next config |
| | In a `top` or `bottom` bar, `h`/`l` and `j`/`k` swap and digits differ (see [Layouts](#layouts)) |
| `Enter` | Open the selected session, collapse / expand the selected folder, or open the selected config's window |
| `1`–`9` | Open that row's session, or collapse / expand that row's folder |
| `n` | New shell in the project directory: inside the selected folder if it is expanded, otherwise at the end of the selected config |
| `f` | New folder at the end of the selected config (type a name, Enter; an empty name gives `Folder`) |
| `s` | Save the selected config to its file, like Save in its window (see below) |
| `x` | Close the selected session, a folder with all its sessions, or a config with all of its (asks first if any is running). Closing a config only affects this run; its file stays |
| `r` | Restart the selected session (asks first if it is running) |
| `e` | Open the window of the selected session or folder (on a config divider: that config's) |
| `c` | Open the window of the config the selection belongs to, including the main one: its settings, Save as, New config |
| `d` | Cut the selected session or folder (marks it dimmed; `d` again cancels) |
| `y` | Copy the selected session or folder |
| `p` / `P` | Paste below / above the selection |
| `b` | Toggle the tab list |
| `o` | Open the Run window: popups and scripts (see [Popups and scripts](#popups-and-scripts)) |
| `q` | Quit (asks first if sessions are running) |
| `Esc` / navigation key | Back to Terminal mode |

**Info and windows:** while navigating, a panel next to the sidebar shows the
selected row: for a session its command, directory, lazy setting, status and
config file; for a folder its sessions; for a config its file and settings.
Below that it lists the keys that act on that row (`e`, `r`, `x`, `d`/`y`,
`p`/`P`), so the status line only shows the general ones.
`e` (or `c` for the config) turns the panel into that row's window: its
settings, then its buttons. `j`/`k` choose a setting or button, Enter (or
Space) changes the setting or presses the button, Esc goes back. Each button
also has a key, shown in brackets, such as `x` for Close. Text
settings (names, command, directory and the three keys) are typed in: Enter
applies, Esc cancels. The rest toggle or cycle.

| Window | Settings | Buttons |
| --- | --- | --- |
| Session | Name, Command (empty: an interactive shell), Directory (relative to the project; `.` is the project), Lazy | `r` Restart, `x` Close |
| Folder | Name | `n` New terminal in it, `x` Close |
| Config | Name (not for `ide.json`; renaming `local` to `mine` saves to `ide.mine.json`, the old file stays), Override, Navigation key, Select key, Click key, Layout, Tab list, Icons | `s` Save (as `s` while navigating), `a` Save as…, `N` New config, `x` Close (not the main config) |

A button closes the window and does its job, asking first where `x` or `r`
would. New config asks for the name of `ide.<name>.json` and adds it at the
end. The config window is for its settings; its terminals and folders are
changed in the list (`n`, `f`, `x`, `d`/`p`, `e`).

A new command or directory applies when the session next starts (`r`).
Key, layout, tab list and icon changes to the main config apply at once;
`override` applies the next time `ide` starts. Nothing is written until you
save.

**Moving and copying:** `d` then `p` moves a session or folder without
stopping it, so this is how you reorder the sidebar and move sessions into
or out of folders and between configs (`h`/`l` jump there). A paste below a
config's divider puts it at the start of that config, `P` above a divider at
the end of the previous one. A paste below an expanded folder puts a session at the
top of that folder, and a paste next to a session inside a folder keeps it
in that folder. To take a session out of a folder, paste it next to a
top-level session or a collapsed folder, or with `P` above the folder.
Folders do not nest, so a folder always lands at the top level. `y` copies
only the configuration: each `p` starts a new session with the same name,
command and directory, or a new folder of them.

**Lazy sessions** (`"lazy": true`, or Lazy in the session's window) wait for their first opening before
running their command, which keeps rarely used servers or builds from
starting with `ide`. The session shown at startup always starts. Turning lazy
off on a session that has not started yet starts it; turning it on for a
running session only changes how it starts next time (once saved).

`1`–`9` number the visible sessions and folders (config dividers have no
number), so expanding or
collapsing a folder renumbers the rows below it, and sessions in a collapsed
folder have no number. Picking a folder by number keeps Navigation mode, so
you can then pick one of its sessions. Confirmations take `y`, or `n`/`Esc`
to cancel. In text prompts, Backspace deletes, Ctrl+U clears, Enter accepts
and Esc cancels. When the sidebar is hidden it
is shown as an overlay while navigating. If the window is too narrow (under 42
columns) the sidebar is hidden automatically.

Sidebar glyphs: `>` active session (on a collapsed folder: it is inside),
`─ name ─` start of a config, `▾`/`▸` expanded/collapsed folder (with icons: an open/closed folder icon), `◌` lazy, not started yet, `●` running, `○` exited, `✗` failed to
start. The status line shows the mode, shortcuts and why a session stopped.

### Popups and scripts

Popups and scripts are commands you run now and then, rather than tabs
that are always open. Each one runs in one of two places:

| Run in | What happens |
| --- | --- |
| **Float** | A large window over the current tab. When the program exits with status 0, the float closes by itself. If it fails, it stays with the exit status in its border until you press a key. |
| **Folder** | A new tab in the scripts folder (`Scripts` unless `scriptsFolder` says otherwise), created when first needed. Every run is a new tab. |

**Popups** are defined in the config:

```json
"popups": [
  { "name": "scratch", "command": "nvim {tmpfile}", "key": "alt+e" },
  { "name": "htop", "command": "htop" },
  { "name": "tests", "command": "cargo test", "run": "folder" }
]
```

| Field | Meaning |
| --- | --- |
| `name` | Required. Shown in the Run window, the float's border and the tab name. |
| `command` | Required. Runs through `$SHELL -c`, like a tab's command. `{tmpfile}` is replaced by a new empty temporary file, removed when the session ends. |
| `key` | Optional. Runs it from any mode, written like `navigationKey`. Without a key, it only runs from the Run window. |
| `run` | `float` (default) or `folder`. |
| `cwd` | Optional directory, relative to the project, like a tab's. |

**Scripts** are the files in `.ide/scripts/` (any language, run directly, so
the shebang picks the interpreter, and they must be executable). The comment
block at the top of a script can tell `ide` about it:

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
| `@description <text>` | Shown in the Run window and the form. |
| `@key <key>` | Like a popup's `key`. |
| `@run float` / `@run folder` | Where it runs by default. Scripts default to `folder`. |
| `@var NAME "Label" …` | A variable to ask for. Options: `default=<value>` (literal, never run), `choices=a,b,c` (cycled), `type=bool` (a toggle passed as `true`/`false`). A label with spaces goes in double quotes. |

Only the lines starting with `#` at the top count (after the shebang), up to
the first line that does not. An unknown or malformed annotation is shown as
the script's problem in the Run window, and the script can't run until it is
fixed.

Variables reach the script as **environment variables**, never pasted into
its text. `ide` runs `env BRANCH=main TARGET=prod … ./.ide/scripts/deploy.sh`
from the project directory, quoting the values for the shell, so the
script still runs on its own (`BRANCH=x TARGET=y ./deploy.sh`). As the values
are part of the tab's command, the tab's window shows exactly what ran, `r`
reruns it with the same values, and saving keeps them.

**The Run window** (`o` while navigating) lists the popups of every open
config, then the scripts (read again each time it opens). `j`/`k` move, `/`
filters by name, and Enter opens the form. The form has a field per
variable, then **Run in** (Float or Folder), then the Run button; the
command it would run is shown below. `j`/`k` choose, Enter or Space changes
a field (text is typed, then Enter), and `r` runs. The form starts with the
values and target of the last run, or else with the defaults.

A popup's or script's **key** runs it at once, the way it last ran. Only if
a variable has no value yet does the form open first.

**Floats in Navigation mode:** while a float is shown, the navigation key
keeps it on screen, and:

| Key | Action |
| --- | --- |
| `x` | Close the float (asks first while its program runs) |
| `m` | Move it into the scripts folder as an ordinary tab, still running |
| `Esc` / navigation key | Back into the float |
| `Enter`, `1`–`9`, `n` | Open a tab, which hides the float. It keeps running; its key (or choosing it in the Run window) shows it again |

There is one float at a time. Starting another float while one still runs
shows the running one, so you can close it with `x` first.

Tabs made by runs are ordinary tabs: move, rename, restart, close or save
them as usual (`x` on the scripts folder closes them all). They are created
`lazy`, so a saved run doesn't run again when `ide` starts until you open it.

**Security:** scripts are code in the project, like its configs. `ide`
reads their header to list them but only runs one when you ask.

### Select mode

Select mode replicates the selection features of Neovim's normal and visual
modes: its motions, counts, search, visual character, line and block
selection, text objects, yank and put, with the whole screen as the buffer.
Editing commands are left out, since the screen is read-only.

The select key (default Ctrl+Alt+Space) works in every mode. It freezes the
whole screen as it is, and you move around it and copy from it with the same
keys as in Neovim. Sessions keep
running behind it; the screen updates again when you leave. The status line
shows `SELECT` (`VISUAL`, `V-LINE` or `V-BLOCK` while selecting) and the
keys. The cursor starts where the active terminal's cursor is.

| Key | Action |
| --- | --- |
| `h` `j` `k` `l`, arrows | Move (counts work: `5j`) |
| `w` `b` `e` `ge`, `W` `B` `E` `gE` | Words and WORDs, across lines |
| `0` `^` `$` `g_` | Start, first non-blank, end of the line |
| `f` `t` `F` `T` + character, `;` `,` | Find in the line, repeat |
| `gg` `G` (`5G`), `H` `M` `L`, `{` `}`, Ctrl+D / Ctrl+U | Lines, top / middle / bottom of the screen, paragraphs, half a screen |
| `/` `?` + text + Enter, `n` `N`, `*` `#` | Search (lowercase: any case), next / previous, the word under the cursor |
| `v` / `V` / Ctrl+V | Select characters / lines / a block (Neovim's visual block: only the marked columns, so text inside one window of a TUI copies without its neighbours); the same key again stops; `o` (`O` in a block) jumps to the other end; `gv` selects the last selection again |
| `iw` `aw` `iW` `aW` `i"` `a'` `` i` `` `i(` `a[` `i{` `a<` … | While selecting: select a word, quotes or brackets |
| `y` | Copy the selection (`Y`: its whole lines) |
| `yy` / `Y`, `y` + motion or object | Copy lines (`3yy`), or as far as the motion goes: `yw`, `y$`, `yiw`, `yi(`, `yf)` |
| `p` / `P` | Paste into the active terminal and go back to Terminal mode: the selection if there is one, otherwise the last copied text |
| `i` / `a` | Put the terminal's cursor on the character under the cursor (`a`: just after it) and go back to Terminal mode. A program that takes mouse clicks (Neovim, lazygit, htop, most TUIs with fields) gets a click there; otherwise, as at a shell prompt, `ide` presses Left or Right until the cursor gets there, which works along the line the cursor is on (including rows it wrapped onto) |
| `Esc`, `q`, select key | Back to the mode you came from (`Esc` first stops a selection or a pending `y`) |
| navigation or click key | Leave and do what it does |

Copied text goes to the system clipboard with `pbcopy` (macOS), `wl-copy`,
`xclip` or `xsel` (Linux). Without one of these, or over SSH, `ide` asks the
host terminal to set it with OSC 52, which most terminals support (some, like
tmux, need it enabled). Blanks after the end of each line are left out, and a
long line that the terminal wrapped is copied as one line when the terminal
spans the whole width (a `top` or `bottom` bar, or a hidden sidebar).

**Ctrl+Alt+Space caveats:** the terminal must send Alt (Option) as a modifier
(in macOS Terminal: Use Option as Meta key; in iTerm2: Option as Esc+), and
macOS may use Ctrl+Option+Space to switch input sources (System Settings →
Keyboard → Keyboard Shortcuts → Input Sources). If it does not get through,
set, for example, `"selectKey": "alt+v"` or `"f11"`.

### Click mode

The click key (default Alt+O) works in every mode. Like select mode, it
freezes the screen; then it finds the links on it:

- **Hyperlinks** that programs print with OSC 8, whose URL is hidden behind
  their text (`ls --hyperlink`, `gcc`, `delta`, `gh`, …). The status line
  marks them `link`.
- **URLs** in the text: `https://`, `http://`, `file://`, `ftp://` and
  `www.`, without the punctuation that ends a sentence.
- **Paths of files that exist**, relative to the session's directory or the
  project, absolute or under `~/`: `src/app.rs`, also as `src/app.rs:12:5`.

| Key | Action |
| --- | --- |
| `j` / `k`, Down / Up, Tab | Next / previous link (round the end) |
| `g` / `G` | First / last link |
| `Enter` | Open the selected link: `open` on macOS, `xdg-open` on Linux, so URLs go to the browser and files to their app. Then back to the mode you came from |
| `y` | Copy the link (the full URL or path) |
| `Esc`, `q`, click key | Back to the mode you came from |
| navigation or select key | Leave and do what it does |

The last link on the screen, usually the newest output, is selected first.
The status line shows the selected link in full, so you can check it before
opening it. Links are underlined, the selected one reversed.

Only lines the terminal itself wrapped are joined (as in select mode). A URL
that a program wrapped inside its own window is found up to the end of its
first row; programs that print hyperlinks avoid the problem, as the whole URL
is in the hyperlink.

### Layouts

`layout` (or the Layout setting in the main config's window, `c`) puts the tab list in a bar along the `bottom` (the default) or `top`, or in a
sidebar on the `left` or `right`:

```
 ⋮ (the active session)
─ ‹ main ✗ ─ ide · my-project · Ctrl+Space: navigate · Ctrl+Alt+Space: select · Alt+O: links ── zz › ─
 TERMINAL  local: 1 Notes ●  2 ▾ Web [ 3 Dev ●  4 Shell ● ]
```

A bar is two lines. The tab line takes the place of the status line: the
mode, then the tabs of one config, the one holding the active session (or
the selection while navigating). An expanded folder's sessions follow it in
brackets, and the line scrolls sideways to keep the selection in view. A
prompt, the edit form's hints or a question take over the tab line while
they are open. The rule above it (below it for `top`) names the previous
and next configs at its ends, with a `✗` or `○` when a session on that side
failed or exited, and shows messages, the keys or why the active session
stopped in between.

Since a bar runs sideways and shows one config at a time, its keys differ
from the sidebar's:

| Key | In a bar |
| --- | --- |
| `h` / `l`, Left / Right | Switch to the previous / next tab of the config shown, staying in Navigation mode (stops at its ends; a folder is only selected) |
| `j` / `k`, Down / Up | Next / previous config |
| `1`–`9` | Open that session and go back to Terminal mode, or fold that folder, of the config shown (each config numbers from 1) |

Everything else is the same, and the info panel sits above (or below) the
bar, by the selected tab.

**Ctrl+Space caveats:** most terminals send Ctrl+Space as a NUL byte, which
`ide` understands. Some do not: macOS may reserve Ctrl+Space for switching
input sources (System Settings → Keyboard → Keyboard Shortcuts), and some
terminal or tmux configurations intercept it. In that case set, for example,
`"navigationKey": "ctrl+g"`. The chosen key can then no longer be typed into
sessions.

### Saving the layout

`s` (or Save in a config's window) writes that config to its file
(`ide.json`, `ide.local.json`, …): its sessions and folders (names,
commands, working directories, collapsed and lazy state) and its settings.
Other configs are not touched. Save as (`c` `a`) asks for the file name,
starting with the config's own; it must be a plain file name, since files
are only saved in the current directory, and `.json` is added if missing.
Before replacing an existing file, `ide` shows what would change (removed
lines `-`, added lines `+`) and asks; if nothing would change it says so and
writes nothing. Settings at their default are left out of the file. A file
named neither `ide.json` nor `ide.<name>.json` is not opened automatically;
open it with `ide <file>.json`.
Ad hoc shells are saved as tabs without a `command`.

## Process lifecycle

- Tabs start in configuration order. A tab that fails to start (for example a
  missing `cwd`) shows the error and can be restarted with `r`; the other tabs
  are unaffected. A missing executable is reported by the shell (exit 127).
- When a program exits, its tab keeps the last screen and shows the exit
  status. Exiting the last shell does not quit `ide`.
- Closing, restarting or quitting sends SIGHUP and SIGTERM to the session's
  process group and to the terminal's foreground job, waits briefly
  (0.5 s per session, 1 s when quitting), then sends SIGKILL. This stops
  typical dev-server trees (`pnpm dev` → node → workers).
- Processes that detach into their own session (`setsid`, daemons, `nohup …
  &` started from an interactive shell in a separate job) can escape cleanup.
- SIGTERM, SIGHUP (for example a dropped SSH connection), SIGINT and SIGQUIT make `ide`
  stop its sessions and exit. There is no persistence: closing `ide` ends
  everything it started.
- The host terminal is restored on exit, on errors and on panics. After a
  SIGKILL or a hard crash it may be left in raw mode; run `reset` or
  `stty sane` to recover.

## Terminal emulation

Screen state comes from the [`vt100`](https://crates.io/crates/vt100) crate:
colours (16/256/truecolour), bold/italic/underline/inverse, cursor movement,
scroll regions, alternate screen, wide characters, bracketed paste and
application cursor keys. Cursor shape requests (e.g. Neovim's insert-mode bar)
are passed through to the host cursor. `ide` also answers the device-status,
cursor-position and device-attribute queries. It reports itself as a basic
VT100-class terminal, so programs do not assume extended protocols.

**Synchronized output (DEC mode 2026)** is supported in both directions, so
scrolling does not show half-drawn frames:

- Programs inside `ide` can detect the mode (DECRQM) and wrap their redraws in
  it; Neovim does this automatically. `ide` does not show a session's screen
  while its frame is in progress, and gives up waiting after 100 ms.
- `ide` writes each of its own frames in one buffered write, wrapped in mode
  2026, so the host terminal shows it in one go. iTerm2, kitty, WezTerm,
  Ghostty, Alacritty, foot, Windows Terminal and tmux 3.4+ support this; other
  terminals ignore it.

Keys are encoded the way xterm encodes them: control keys, Alt as an ESC
prefix, arrows/Home/End (normal and application mode), Insert/Delete/Page
keys, F1–F12 and modifier combinations (`ESC[1;5C` and so on).

Not supported (known limitations):

- No scrollback in `ide` itself; use the program's own (e.g. `less`, Neovim).
- Mouse input is never captured or forwarded, by design.
- OSC sequences (window titles, OSC 52 clipboard, colour queries), DCS, kitty
  keyboard protocol, sixel/images and hyperlinks are ignored and never
  forwarded to the host terminal.
- Keypad application mode: the host terminal does not report keypad keys
  separately, so they are sent as ordinary keys.
- Key combinations that standard terminals do not encode (e.g. Ctrl+Enter,
  Shift+Enter, Ctrl+`,`) arrive without their modifier.
- Hidden sessions keep their previous size and are resized when shown.
- Not full xterm or tmux compatibility.

### Why vt100 0.18 and no `tui-term`

The specification suggested `tui-term` for rendering. `tui-term` 0.3.4 is
built on `vt100` 0.16, which panics in normal use. Testing found two cases:
overwriting a wide (CJK/emoji) character whose right half was cut off when the
window narrowed, and line wrapping on a one-row screen. Either one would crash
the whole application. `vt100` 0.18 fixes both. Since `tui-term`'s widget only
copies cells into the Ratatui buffer, `ide` does that directly (`ui.rs`,
`render_screen`) instead of keeping two incompatible parser versions. A
regression test covers these cases.

## Architecture

```text
src/
  main.rs     argument handling, config loading and override choice, terminal setup/restore (RAII guard, panic hook), signal and input threads
  config.rs   ide.json / ide.<name>.json discovery, parsing, validation and saving
  app.rs      app state (configs, folders, sessions), navigation state machine, edit form, session lifecycle, main loop
  app/launch.rs  popups and scripts: the Run window, the launch form, the float and the scripts folder
  scripts.rs  .ide/scripts discovery, header annotations (@var …), shell quoting
  session.rs  PTY spawning, reader/writer threads, query replies, process-group shutdown
  input.rs    navigation key bindings and key/paste encoding
  click.rs    click mode: finding URLs, paths and hyperlinks on the frozen screen
  select.rs   select mode: the frozen screen as text, Vim motions, text objects, visual selections, search
  clipboard.rs  copying to the system clipboard (pbcopy, wl-copy, xclip, xsel, or OSC 52), opening links
  ui.rs       layout, terminal rendering, sidebar and bar, info/edit panel, float, Run window and form, override picker and status line
```

The main loop owns all state. Keyboard input, signals and PTY output (one
blocking reader thread per session) arrive through one bounded channel. That
gives backpressure without dropping bytes. Every output event carries the
session id and a generation number, so late output from a closed or restarted
process is ignored. When nothing happens the loop sleeps; it redraws
only when visible state changed. There is no frame-rate cap: a frame is drawn
as soon as the queued events are handled, so a key press is typically on
screen about 1 ms after the program responds, and the host terminal coalesces
frames to its display's refresh rate. Each loop iteration spends at most about
8 ms on queued events, which bounds the redraw rate under an output flood, so
a flooding session cannot freeze navigation. Input to
a session goes through a per-session writer thread, so a child that stops
reading cannot block the UI.

## Development

```sh
cargo test                      # unit + PTY integration tests
cargo fmt --check
cargo clippy --all-targets -- -D warnings
nix develop                     # shell with the Rust toolchain
```

### Releasing

Releases are built by [cargo-dist](https://opensource.axo.dev/cargo-dist/)
(`.github/workflows/release.yml`, configured in `dist-workspace.toml`). Bump
`version` in `Cargo.toml`, commit, then:

```sh
git tag v0.1.2 && git push origin v0.1.2   # builds binaries, creates the GitHub release,
                                           # updates the Homebrew tap
cargo publish                              # crates.io
```

The tag must match the `version` in `Cargo.toml`. The Homebrew step uses the
`HOMEBREW_TAP_TOKEN` repository secret, a fine-grained token with Contents
read/write on `ross-oliveira/homebrew-tap`.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
