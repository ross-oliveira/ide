# Changelog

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
