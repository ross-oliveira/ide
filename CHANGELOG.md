# Changelog

## 0.7.0 - 2026-12-14

### Added

- Popups: commands in the config (`popups`) to run on demand, from the new Run window (`o` while navigating) or with their own `key`. `{tmpfile}` in a command stands for a new temporary file, removed afterwards.
- Scripts: executable files in `.ide/scripts/` are listed in the Run window. Annotations in their header (`# @description`, `# @key`, `# @run`, `# @var NAME "Label" default=… choices=… type=bool`) describe them and declare variables, which a form asks for and passes as environment variables.
- Floats: a popup or script can run in a large window over the current tab. It closes when its program exits with status 0 and stays with the exit status when it fails. While navigating, `x` closes it (asking while it runs), `m` moves it into a tab, and opening a tab hides it until its key shows it again.
- Runs can also go into a tab in the scripts folder, `Scripts` by default (`scriptsFolder`; `""` for none). These are ordinary tabs that can be saved; they are lazy, so saved runs don't start with `ide`.
- Select mode: `i` puts the terminal's cursor on the character under the select cursor and goes back to Terminal mode (`a`: just after it), like Neovim's insert and append. Programs that take mouse clicks get a click there; at a shell prompt and other line editors, `ide` sends Left/Right arrows along the cursor's line.

### Changed

- In a `top` or `bottom` bar, `h`/`l` switch to the previous or next tab right away and stay in Navigation mode, so you can flip through tabs. Digits and `Enter` still open a tab and go back to Terminal mode.

## 0.6.1 - 2026-12-04

### Added

- Click mode, a fourth mode: the click key (default Alt+O, `clickKey` in the config, Click key in the config window) freezes the screen and finds its links: hyperlinks programs print with OSC 8, URLs in the text, and paths of files that exist (also as `file:line:col`).
- In click mode, `j`/`k` step through the links, `g`/`G` jump to the first and last, `Enter` opens one with `open` or `xdg-open`, and `y` copies it. The status line shows the selected link in full.
- `ide` now keeps track of OSC 8 hyperlinks in each session's output, as they scroll and are overwritten.

### Changed

- The tips in Terminal mode are shorter, to fit the click key: `Ctrl+Alt+Space: select · Alt+O: links`.
- In select and click mode, the other mode's key and the navigation key leave and then do what they do.

### Fixed

- Release binaries: 0.6.0 has none, because GitHub never started its Apple Silicon build. That build now runs on the same Intel macOS runner as the x86_64 one, cross-compiled.

## 0.6.0 - 2026-12-04

### Added

- Select mode, a third mode next to Terminal and Navigation. It replicates the selection features of Neovim's normal and visual modes, with a frozen copy of the whole screen as the buffer.
- The select key, Ctrl+Alt+Space by default, starts it from any mode; it, `Esc` or `q` goes back. Set it with `selectKey` in the config or Select key in the config window.
- Motions with counts: `hjkl`, `w b e ge` and `W B E gE`, `0 ^ $ g_`, `f t F T` with `; ,`, `gg G`, `H M L`, `{ }`, Ctrl+D/U.
- Search: `/ ? n N * #`; lowercase searches ignore case.
- Selections: `v`, `V`, Ctrl+V (a block of columns, which copies text from one window of a TUI without its neighbours), `o`/`O`, `gv`, and the text objects `iw aw iW aW`, quotes and brackets.
- Copying: `y` copies the selection, `yy`/`Y` whole lines, `y` with a motion or text object as far as it goes. The text goes to the system clipboard (`pbcopy`, `wl-copy`, `xclip` or `xsel`; OSC 52 over SSH or without them).
- Pasting: `p` pastes the selection or the last copied text into the active terminal and goes back to Terminal mode.
- Terminal and Navigation mode show the select key in their status line and bar.

## 0.5.0 - 2026-12-03

### Changed

- Fewer keys in Navigation mode. Changes to a session, folder or config are made in its window: `e` opens the selected session's or folder's, `c` the config's (it was `o`). Each window lists its settings and then its buttons, which also have keys: Restart and Close for a session; New terminal and Close for a folder; Save, Save as…, New config and Close for a config.
- Gone from Navigation mode: `N` (New config in the config window), `z` (the Lazy setting) and `L` (the Layout setting of the main config).
- `s` saves the selected config to its own file without asking for the name; Save as… in the config window (`c` `a`) asks for it.
- In a top or bottom bar, `0` and `9` no longer switch configs (`k` and `j` do), so `1`–`9` all pick tabs.

### Added

- The info panel lists the keys for the selected row (edit, restart, close, cut, copy, paste); the status line keeps the general ones.
- Saving over an existing file shows what would change, as a diff, before asking. Saving without changes writes nothing and says so.

## 0.4.0 - 2026-12-02

### Changed

- The bottom bar is now the default layout; set `"layout": "left"` for the sidebar. `L` cycles bottom, top, left, right.
- An empty line separates the bottom bar from the terminal, as with the top bar.
- README: a new screenshot with a transparent background.

## 0.3.0 - 2026-12-02

### Added

- Layouts: the new `layout` setting puts the tab list in a sidebar on the `left` (default) or `right`, or in a bar along the `top` or `bottom`. `L` cycles through them while navigating, and the config form has a Layout field.
- Top and bottom bars show one config at a time on the mode line, with the previous and next configs named on the rule above it, together with a `✗` or `○` when a session there failed or exited. In a bar, `h`/`l` move between tabs, `j`/`k` or `0`/`9` switch configs, and `1`–`8` pick a tab of the config shown.
- The top bar keeps an empty line between itself and the terminal.
- README: where the idea for `ide` came from, and a new screenshot showing the layouts.

### Changed

- "Sidebar" is called "Tab list" in the config form and hints, since it also hides a bar. `b` still toggles it, and the JSON key is still `sidebarVisible`.
- The folder form only has the folder's name. Folders fold with Enter or their number.

## 0.2.0 - 2026-11-30

### Added

- Folders: group tabs in collapsible folders (`f` creates one). Folders take a number like tabs; picking it folds or unfolds the folder without leaving Navigation mode.
- Nerd Font icons for folders and terminals (`"icons": "auto" | "on" | "off"`), on by default in kitty, WezTerm and Ghostty.
- Cut, copy and paste (`d`, `y`, `p`/`P`) to reorder tabs and folders, move tabs into or out of folders and between configs. Moving never restarts a session; a copy starts a new one.
- Lazy tabs (`"lazy": true`, or `z`) start their command only when first opened.
- Several configs: besides `ide.json`, every `ide.<name>.json` in the project is opened under its own divider, for example a personal `ide.local.json`. `h`/`l` jump between configs and `N` creates a new one.
- `"override": true` opens a config on its own. If several configs set it, `ide` asks which one to open at startup.
- Editing in the app: `c` opens a form for the selected tab (name, command, directory, lazy), folder or config (name, override, navigation key, tab list, icons), and `o` opens the settings of the selection's config. You can build a whole config without writing JSON.
- Saving: `s` saves the selected config to the project directory, asking before overwriting a file. Default settings are left out.
- An info panel next to the tab list shows the selected tab's command, directory and status, or a folder's contents.
- A one-line gap between the title and the tab list.

### Changed

- A config that cannot be loaded no longer stops `ide`: it is listed in a notice at startup and left out, and a broken `ide.json` is replaced by an empty main config. A file named on the command line must still be valid.
- Apple Silicon release builds run on GitHub's `macos-26` runners.

## 0.1.1 - 2026-11-28

First public release: tabs from `ide.json` as real terminals in one window, a sidebar, and keyboard-only navigation.
