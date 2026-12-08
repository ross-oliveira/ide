//! Application state, navigation, session lifecycle and the main loop.

mod launch;

pub use launch::{EntryKind, Float, RunEntry};

use crate::click::{self, Click};
use crate::config::{self, Config, Entry, Icons, Layout, RunIn, Source, Tab};
use crate::input::{self, KeyBinding};
use crate::scripts::Script;
use crate::select::{self, Select};
use crate::session::{self, Session, Status};
use crate::ui;
use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

/// Everything the main loop reacts to arrives through one bounded channel.
pub enum Event {
    Term(TermEvent),
    Output { id: u64, generation: u64, bytes: Vec<u8> },
    Eof { id: u64, generation: u64 },
    Signal(i32),
}

/// `selected` is an index into the visible sidebar rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Terminal,
    Navigation {
        selected: usize,
        confirm: Option<Confirm>,
    },
    /// Text entry in the status line.
    Prompt {
        selected: usize,
        prompt: Prompt,
        text: String,
        error: Option<String>,
    },
    /// The settings form of `target`: a session, folder or configuration
    /// (possibly the main one, which has no visible row).
    Edit {
        selected: usize,
        target: Row,
        field: usize,
        /// The text being typed into a text field.
        input: Option<String>,
        error: Option<String>,
    },
    /// A frozen copy of the screen to select and copy text from, entered
    /// from any mode with the select key; `previous` is the mode to go back
    /// to.
    Select {
        previous: Box<Mode>,
        select: Box<Select>,
    },
    /// The links on a frozen copy of the screen, to open; entered from any
    /// mode with the click key.
    Click {
        previous: Box<Mode>,
        click: Box<Click>,
    },
    /// The popups and scripts to run, opened with `o` while navigating.
    /// `cursor` is a position in the list as filtered by `filter`, which is
    /// being typed while `typing`.
    Run {
        selected: usize,
        cursor: usize,
        filter: String,
        typing: bool,
    },
    /// The form that asks how to run the popup or script `id`, and with
    /// which values for its variables.
    Launch {
        selected: usize,
        id: String,
        /// The variables, then Run in, then the Run button.
        field: usize,
        values: Vec<String>,
        run: RunIn,
        /// The text being typed into a variable.
        input: Option<String>,
    },
}

impl Mode {
    /// The mode select or click mode was started from, or this one.
    pub fn underlying(&self) -> &Mode {
        match self {
            Mode::Select { previous, .. } | Mode::Click { previous, .. } => previous.underlying(),
            mode => mode,
        }
    }

    /// Select and click mode show a frozen copy of the screen.
    pub fn is_frozen(&self) -> bool {
        matches!(self, Mode::Select { .. } | Mode::Click { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    Close,
    Restart,
    Quit,
    /// Closing the float while its program runs.
    CloseFloat,
    /// Saving over an existing file: its name, and what would change (see
    /// `diff_lines`).
    Overwrite {
        file: String,
        diff: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    NewFolder,
    /// The name of a new configuration file `ide.<name>.json`.
    NewConfig,
    Save,
}

/// What a key press asks the app to do. Row arguments are indices into the
/// visible sidebar rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Forward,
    Activate(usize),
    SetCollapsed(usize, bool),
    /// New shell next to the given row: inside its folder, if it has one.
    NewShell(usize),
    NewFolder(String),
    NewConfig(String),
    Close(usize),
    Restart(usize),
    /// Save the selected configuration to its own file.
    SaveSelected,
    Save {
        file: String,
        overwrite: bool,
    },
    /// Mark the row to be moved by the next paste.
    Cut(usize),
    /// Remember the row's configuration; each paste starts a new copy.
    Copy(usize),
    /// Paste below (`after`) or above the row.
    Paste {
        row: usize,
        after: bool,
    },
    /// Open the window of the row: its settings and buttons.
    Edit(usize),
    /// Open the window of the configuration the row belongs to.
    EditConfig(usize),
    ToggleSidebar,
    /// Open the Run window.
    OpenRun,
    CloseFloat,
    Quit,
}

/// What `navigate` needs to know about a visible sidebar row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavRow {
    pub kind: RowKind,
    /// For a folder or config: whether any of its sessions is running.
    pub running: bool,
    /// Which configuration (counted from 0) the row belongs to.
    pub config: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// The divider that starts a configuration.
    Config,
    Folder {
        collapsed: bool,
    },
    Session,
}

const PROMPT_MAX_CHARS: usize = 64;

/// How many characters the cursor of a line editor (a shell prompt) has to
/// move to reach a cell: negative to the left. The cell must be on the
/// cursor's line, which may go on over rows the terminal wrapped. Past the
/// end of the text it stops at the end.
fn arrow_presses(screen: &vt100::Screen, target: (u16, u16)) -> Result<isize, String> {
    let cursor = screen.cursor_position();
    let (_, width) = screen.size();
    let width = width.get();
    let (from, to) = (cursor.min(target), cursor.max(target));
    if (from.0..to.0).any(|r| !screen.row_wrapped(r)) {
        return Err("Without mouse support, i and a only move along the cursor's line".into());
    }
    let written = |(r, c): (u16, u16)| screen.cell(r, c).is_some_and(|cell| cell.has_contents());
    // Blank cells after the text, short of the cursor, are not part of it.
    let mut to = to;
    if to == target {
        let end = (0..width).rev().find(|&c| written((to.0, c))).map_or(0, |c| c + 1);
        to.1 = to.1.min(end.max(if to.0 == from.0 { from.1 } else { 0 }));
    }
    let mut n = 0isize;
    let (mut r, mut c) = from;
    while (r, c) < to {
        if !screen.cell(r, c).is_some_and(|cell| cell.is_wide_continuation()) {
            n += 1;
        }
        c += 1;
        if c == width {
            (r, c) = (r + 1, 0);
        }
    }
    Ok(if target < cursor { -n } else { n })
}

/// h/l in a top or bottom bar, which shows one configuration at a time:
/// they move along it and stop at its ends; j/k switch configurations.
/// Landing on a terminal switches to it at once, staying in Navigation
/// mode, so h/l flip through tabs; a folder or divider is only selected.
pub fn bar_move(mode: &mut Mode, down: bool, rows: &[NavRow]) -> Action {
    let Mode::Navigation { selected, .. } = mode else { return Action::None };
    let config = rows.get(*selected).map_or(0, |r| r.config);
    let next = if down { *selected + 1 } else { selected.wrapping_sub(1) };
    match rows.get(next) {
        Some(r) if r.config == config => {
            *selected = next;
            if r.kind == RowKind::Session { Action::Activate(next) } else { Action::None }
        }
        _ => Action::None,
    }
}

/// j/k in a top or bottom bar, which shows one configuration at a time:
/// the start of the next or previous configuration.
pub fn bar_config(mode: &mut Mode, next: bool, rows: &[NavRow]) {
    let Mode::Navigation { selected, .. } = mode else { return };
    let config = rows.get(*selected).map_or(0, |r| r.config);
    let start = |c| rows.iter().position(|r| r.config == c);
    let jump = if next { rows.iter().position(|r| r.config > config) } else { (0..config).rev().find_map(start) };
    if let Some(r) = jump {
        *selected = r;
    }
}

/// Digits in a top or bottom bar: 1-9 pick the shown configuration's
/// sessions and folders.
pub fn bar_digit(mode: &mut Mode, digit: char, rows: &[NavRow]) -> Action {
    let Mode::Navigation { selected, .. } = mode else { return Action::None };
    let config = rows.get(*selected).map_or(0, |r| r.config);
    let n = digit as usize - '1' as usize;
    let numbered = rows.iter().enumerate().filter(|(_, r)| r.config == config && r.kind != RowKind::Config);
    match numbered.map(|(i, r)| (i, r.kind)).nth(n) {
        Some((i, RowKind::Folder { collapsed })) => {
            *selected = i;
            Action::SetCollapsed(i, !collapsed)
        }
        Some((i, _)) => {
            *mode = Mode::Terminal;
            Action::Activate(i)
        }
        None => Action::None,
    }
}

/// Applies a key press to the mode. `active_row` is the row showing the
/// active session. Keys in `Mode::Edit` are handled by the app.
pub fn navigate(mode: &mut Mode, key: &KeyEvent, nav_key: &KeyBinding, rows: &[NavRow], active_row: usize) -> Action {
    let (sel, confirm) = match mode {
        Mode::Terminal => {
            if nav_key.matches(key) {
                *mode = Mode::Navigation { selected: active_row, confirm: None };
                return Action::None;
            }
            return Action::Forward;
        }
        _ if nav_key.matches(key) => {
            *mode = Mode::Terminal;
            return Action::None;
        }
        Mode::Prompt { .. } => return prompt_key(mode, key),
        Mode::Edit { .. } | Mode::Select { .. } | Mode::Click { .. } | Mode::Run { .. } | Mode::Launch { .. } => {
            return Action::None;
        }
        Mode::Navigation { selected, confirm } => (*selected, confirm),
    };

    if let Some(pending) = confirm.take() {
        return match key.code {
            KeyCode::Char('y') => match pending {
                Confirm::Close => Action::Close(sel),
                Confirm::Restart => Action::Restart(sel),
                Confirm::Quit => Action::Quit,
                Confirm::CloseFloat => Action::CloseFloat,
                Confirm::Overwrite { file, .. } => Action::Save { file, overwrite: true },
            },
            KeyCode::Char('n') | KeyCode::Esc => Action::None,
            _ => {
                *confirm = Some(pending);
                Action::None
            }
        };
    }
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return Action::None;
    }
    let row = rows.get(sel).copied();
    let kind = row.map(|r| r.kind);
    let ask = |c, action| if row.is_some_and(|r| r.running) { (Some(c), Action::None) } else { (None, action) };
    let (new_confirm, action) = match key.code {
        KeyCode::Char('j') | KeyCode::Down => (None, select(mode, (sel + 1).min(rows.len().saturating_sub(1)))),
        KeyCode::Char('k') | KeyCode::Up => (None, select(mode, sel.saturating_sub(1))),
        // h/l jump between configurations: l to the next one, h to the start
        // of the current one, or else of the previous one.
        KeyCode::Char('l') | KeyCode::Right => {
            let config = row.map_or(0, |r| r.config);
            let next = rows.iter().position(|r| r.config > config);
            (None, next.map_or(Action::None, |r| select(mode, r)))
        }
        KeyCode::Char('h') | KeyCode::Left => {
            let config = row.map_or(0, |r| r.config);
            let start = |c| rows.iter().position(|r| r.config == c);
            let target = match start(config) {
                Some(s) if s < sel => Some(s),
                _ => (0..config).rev().find_map(start),
            };
            (None, target.map_or(Action::None, |r| select(mode, r)))
        }
        KeyCode::Enter => match kind {
            Some(RowKind::Folder { collapsed }) => (None, Action::SetCollapsed(sel, !collapsed)),
            Some(RowKind::Session) => (None, Action::Activate(sel)),
            Some(RowKind::Config) => (None, Action::Edit(sel)),
            None => (None, Action::None),
        },
        // Digits number the visible sessions and folders (config dividers
        // have no number): a session opens, a folder folds or unfolds (and
        // is selected) without leaving Navigation mode.
        KeyCode::Char(c @ '1'..='9') => {
            let n = c as usize - '1' as usize;
            let numbered = rows.iter().enumerate().filter(|(_, r)| r.kind != RowKind::Config);
            match numbered.map(|(i, r)| (i, r.kind)).nth(n) {
                Some((i, RowKind::Folder { collapsed })) => {
                    select(mode, i);
                    (None, Action::SetCollapsed(i, !collapsed))
                }
                Some((i, _)) => (None, Action::Activate(i)),
                None => (None, Action::None),
            }
        }
        KeyCode::Char('n') => (None, Action::NewShell(sel)),
        KeyCode::Char('f') => {
            *mode = Mode::Prompt { selected: sel, prompt: Prompt::NewFolder, text: String::new(), error: None };
            return Action::None;
        }
        // Everything else that changes a session, folder or configuration
        // is in its window.
        KeyCode::Char('e') if row.is_some() => (None, Action::Edit(sel)),
        KeyCode::Char('c') => (None, Action::EditConfig(sel)),
        // The same as Save in the config window, for convenience.
        KeyCode::Char('s') => (None, Action::SaveSelected),
        KeyCode::Char('x') => ask(Confirm::Close, Action::Close(sel)),
        KeyCode::Char('d') => (None, Action::Cut(sel)),
        KeyCode::Char('y') => (None, Action::Copy(sel)),
        KeyCode::Char('p') => (None, Action::Paste { row: sel, after: true }),
        KeyCode::Char('P') => (None, Action::Paste { row: sel, after: false }),
        KeyCode::Char('r') if kind == Some(RowKind::Session) => ask(Confirm::Restart, Action::Restart(sel)),
        KeyCode::Char('b') => (None, Action::ToggleSidebar),
        KeyCode::Char('o') => (None, Action::OpenRun),
        KeyCode::Char('q') if rows.iter().any(|r| r.running) => (Some(Confirm::Quit), Action::None),
        KeyCode::Char('q') => (None, Action::Quit),
        KeyCode::Esc => {
            *mode = Mode::Terminal;
            return Action::None;
        }
        _ => (None, Action::None),
    };
    if let Mode::Navigation { confirm, .. } = mode {
        *confirm = new_confirm;
    }
    if matches!(action, Action::Activate(_) | Action::NewShell(_)) {
        *mode = Mode::Terminal;
    }
    action
}

/// Moves the navigation selection.
fn select(mode: &mut Mode, row: usize) -> Action {
    if let Mode::Navigation { selected, .. } = mode {
        *selected = row;
    }
    Action::None
}

/// Applies an editing key (Backspace, Ctrl+U, a character) to a text field.
/// Returns false for keys that do not edit.
fn edit_text(text: &mut String, key: &KeyEvent, max: usize) -> bool {
    match key.code {
        KeyCode::Backspace => drop(text.pop()),
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
        KeyCode::Char(c)
            if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !c.is_control()
                && text.chars().count() < max =>
        {
            text.push(c)
        }
        _ => return false,
    }
    true
}

fn prompt_key(mode: &mut Mode, key: &KeyEvent) -> Action {
    let Mode::Prompt { selected, prompt, text, error } = mode else { return Action::None };
    let sel = *selected;
    let checked = |result: Result<String, String>, error: &mut Option<String>| match result {
        Ok(value) => Some(value),
        Err(e) => {
            *error = Some(e);
            None
        }
    };
    let action = match key.code {
        KeyCode::Esc => Action::None,
        KeyCode::Enter => match prompt {
            Prompt::NewFolder => Action::NewFolder(text.trim().to_string()),
            Prompt::NewConfig => match checked(config::section_file(text), error) {
                Some(_) => Action::NewConfig(text.trim().to_string()),
                None => return Action::None,
            },
            Prompt::Save => match checked(config::save_file_name(text), error) {
                Some(file) => Action::Save { file, overwrite: false },
                None => return Action::None,
            },
        },
        _ => {
            if edit_text(text, key, PROMPT_MAX_CHARS) {
                *error = None;
            }
            return Action::None;
        }
    };
    *mode = Mode::Navigation { selected: sel, confirm: None };
    action
}

/// An entry of the sidebar list. Each configuration starts with its
/// `Item::Config` header and runs until the next one; `items[0]` is always
/// the header of the main configuration, whose settings are in effect.
// There are only a handful of these, so boxing sessions would gain nothing.
#[allow(clippy::large_enum_variant)]
pub enum Item {
    Config(ConfigHeader),
    Session(Session),
    Folder(Folder),
}

impl Item {
    pub fn key(&self) -> Key {
        match self {
            Item::Config(c) => Key::Config(c.id),
            Item::Session(s) => Key::Session(s.id),
            Item::Folder(f) => Key::Folder(f.id),
        }
    }
}

/// The settings of one configuration file.
pub struct ConfigHeader {
    pub id: u64,
    /// The file it is loaded from and saved to, relative to the project.
    pub file: String,
    pub navigation_key: KeyBinding,
    pub select_key: KeyBinding,
    pub click_key: KeyBinding,
    pub sidebar_visible: bool,
    pub icons: Icons,
    pub layout: Layout,
    pub overrides: bool,
    pub scripts_folder: String,
    pub popups: Vec<config::Popup>,
}

impl ConfigHeader {
    /// `local` for `ide.local.json`; other files are shown as they are.
    pub fn title(&self) -> &str {
        config::section_name(&self.file).unwrap_or(&self.file)
    }
}

pub struct Folder {
    /// Unique among sessions, folders and configurations.
    pub id: u64,
    pub name: String,
    pub collapsed: bool,
    pub sessions: Vec<Session>,
}

/// Identifies an item independently of its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Config(u64),
    Session(u64),
    Folder(u64),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Clipboard {
    /// The marked session or folder moves on paste.
    Cut(Key),
    /// A configuration that each paste starts anew.
    Copy(Entry),
}

/// Where a paste goes: next to a top-level item, or into a folder next to
/// one of its sessions (`anchor: None` meaning at the start).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dest {
    TopLevel { anchor: Key, after: bool },
    InFolder { folder: u64, anchor: Option<u64>, after: bool },
}

/// A sidebar row: a configuration divider or folder (index into
/// `App::items`), or a session (its item and, inside a folder, its index
/// there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Config(usize),
    Folder(usize),
    Session { item: usize, child: Option<usize> },
}

impl Row {
    pub fn item(self) -> usize {
        match self {
            Row::Config(i) | Row::Folder(i) | Row::Session { item: i, .. } => i,
        }
    }
}

/// A setting in the edit form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldId {
    Name,
    Command,
    Cwd,
    Lazy,
    ConfigName,
    Override,
    NavKey,
    SelectKey,
    ClickKey,
    Sidebar,
    Icons,
    Layout,
}

impl FieldId {
    /// Text fields are typed in; the others toggle or cycle on Enter.
    pub fn is_text(self) -> bool {
        matches!(
            self,
            FieldId::Name
                | FieldId::Command
                | FieldId::Cwd
                | FieldId::ConfigName
                | FieldId::NavKey
                | FieldId::SelectKey
                | FieldId::ClickKey
        )
    }
}

pub struct Field {
    pub id: FieldId,
    pub label: &'static str,
    /// How the value is shown.
    pub value: String,
    /// The text a text field starts editing with.
    pub raw: String,
}

/// An action in a window, below its settings: chosen with j/k and Enter,
/// or with its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Restart,
    Close,
    /// A new shell in the folder.
    NewShell,
    NewConfig,
    /// Save the configuration to its own file.
    Save,
    /// Save the configuration under another file name.
    SaveAs,
}

impl Button {
    pub fn key(self) -> char {
        match self {
            Button::Restart => 'r',
            Button::Close => 'x',
            Button::NewShell => 'n',
            Button::NewConfig => 'N',
            Button::Save => 's',
            Button::SaveAs => 'a',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Button::Restart => "Restart",
            Button::Close => "Close",
            Button::NewShell => "New terminal in it",
            Button::NewConfig => "New config",
            Button::Save => "Save",
            Button::SaveAs => "Save as…",
        }
    }
}

/// The changes from `old` to `new`, line by line: `- ` removed, `+ ` added
/// and `  ` unchanged, keeping two unchanged lines around each change; `…`
/// stands for the unchanged lines left out.
pub fn diff_lines(old: &str, new: &str) -> Vec<String> {
    const CONTEXT: usize = 2;
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut ops = Vec::new();
    // Config files are small; a huge one is shown as replaced outright.
    if a.len() * b.len() > 1_000_000 {
        ops.extend(a.iter().map(|l| ('-', *l)));
        ops.extend(b.iter().map(|l| ('+', *l)));
    } else {
        // lcs[i][j]: length of the longest common subsequence of a[i..] and b[j..].
        let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push((' ', a[i]));
                (i, j) = (i + 1, j + 1);
            } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
                ops.push(('-', a[i]));
                i += 1;
            } else {
                ops.push(('+', b[j]));
                j += 1;
            }
        }
    }
    let near_change =
        |k: usize| ops[k.saturating_sub(CONTEXT)..(k + CONTEXT + 1).min(ops.len())].iter().any(|o| o.0 != ' ');
    let mut out = Vec::new();
    let mut skipped = false;
    for (k, (op, line)) in ops.iter().enumerate() {
        if near_change(k) {
            if skipped {
                out.push("…".to_string());
            }
            out.push(format!("{op} {line}"));
            skipped = false;
        } else {
            skipped = true;
        }
    }
    if skipped {
        out.push("…".to_string());
    }
    out
}

pub struct App {
    pub items: Vec<Item>,
    /// Id of the session shown in the content area.
    pub active: u64,
    pub mode: Mode,
    /// Whether the sidebar draws Nerd Font icons.
    pub icons: bool,
    pub project: String,
    /// Feedback for the last action, shown until the next key press.
    pub message: Option<String>,
    pub clipboard: Option<Clipboard>,
    pub quit: bool,
    pub dirty: bool,
    /// The text last copied in select mode, which `p` pastes.
    pub register: Option<String>,
    /// Copied text still to be put on the system clipboard by the main loop.
    pub copied: Option<String>,
    /// A link still to be opened by the main loop.
    pub opened: Option<String>,
    /// A popup or script running in a window over the tabs.
    pub float: Option<Float>,
    /// The scripts in `.ide/scripts`, as last read.
    pub scripts: Vec<Script>,
    /// The values and target each popup or script last ran with, by id.
    remembered: HashMap<String, (Vec<String>, RunIn)>,
    /// Temporary files made for `{tmpfile}`, removed with their session.
    tmpfiles: Vec<(u64, PathBuf)>,
    root: PathBuf,
    /// The host terminal's area, as last drawn.
    host: Rect,
    /// Rows x columns of the content area, used for new and resized sessions.
    content_size: (u16, u16),
    events: SyncSender<Event>,
    next_id: u64,
}

const STOP_GRACE: Duration = Duration::from_millis(500);
/// Maximum time spent handling queued events before drawing again. Under a
/// flood of output this is what limits the redraw rate; otherwise a frame is
/// drawn as soon as the queue is empty.
const EVENT_BUDGET: Duration = Duration::from_millis(8);

fn session_mut(items: &mut [Item], item: usize, child: Option<usize>) -> Option<&mut Session> {
    match (items.get_mut(item)?, child) {
        (Item::Session(s), None) => Some(s),
        (Item::Folder(f), Some(c)) => f.sessions.get_mut(c),
        _ => None,
    }
}

fn sessions_in(items: &[Item]) -> impl Iterator<Item = &Session> {
    items.iter().flat_map(|item| match item {
        Item::Session(s) => std::slice::from_ref(s).iter(),
        Item::Folder(f) => f.sessions.iter(),
        Item::Config(_) => Default::default(),
    })
}

fn sessions_in_mut(items: &mut [Item]) -> impl Iterator<Item = &mut Session> {
    items.iter_mut().flat_map(|item| match item {
        Item::Session(s) => std::slice::from_mut(s).iter_mut(),
        Item::Folder(f) => f.sessions.iter_mut(),
        Item::Config(_) => Default::default(),
    })
}

fn yes_no(on: bool) -> String {
    if on { "yes" } else { "no" }.into()
}

impl App {
    /// Creates the app and starts the sessions of the given configurations;
    /// the first one is the main configuration. `host` is the host terminal
    /// size in columns x rows.
    pub fn new(sources: Vec<Source>, root: PathBuf, host: (u16, u16), events: SyncSender<Event>) -> App {
        let project = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into());
        let sidebar_visible = sources.first().is_none_or(|s| s.config.sidebar_visible);
        let layout = sources.first().map_or(Layout::Bottom, |s| s.config.layout);
        let area = Rect::new(0, 0, host.0, host.1);
        let mut app = App {
            items: Vec::new(),
            active: 0,
            mode: Mode::Terminal,
            icons: sources.first().is_some_and(|s| s.config.icons.enabled()),
            project,
            message: None,
            clipboard: None,
            quit: false,
            dirty: true,
            register: None,
            copied: None,
            opened: None,
            float: None,
            scripts: Vec::new(),
            remembered: HashMap::new(),
            tmpfiles: Vec::new(),
            root,
            host: area,
            content_size: ui::pty_size(ui::layout(area, sidebar_visible, layout).content),
            events,
            next_id: 0,
        };
        let mut sources = sources;
        if sources.is_empty() {
            sources.push(Source { file: config::FILE_NAME.into(), config: Config::default() });
        }
        for Source { file, config } in sources {
            let header = app.header(file, &config);
            app.items.push(header);
            for entry in config.entries {
                let item = app.build(entry);
                app.items.push(item);
            }
        }
        let first = app.sessions().next().map(|s| s.id);
        app.active = match first {
            Some(id) => id,
            None => app.new_shell(None, 0),
        };
        app.refresh_scripts();
        app.start_active();
        app
    }

    fn header(&mut self, file: String, config: &Config) -> Item {
        self.next_id += 1;
        Item::Config(ConfigHeader {
            id: self.next_id,
            file,
            navigation_key: config.navigation_key,
            select_key: config.select_key,
            click_key: config.click_key,
            sidebar_visible: config.sidebar_visible,
            icons: config.icons,
            layout: config.layout,
            overrides: config.overrides,
            scripts_folder: config.scripts_folder.clone(),
            popups: config.popups.clone(),
        })
    }

    /// The main configuration, whose key, sidebar and icon settings apply.
    pub fn main_config(&self) -> &ConfigHeader {
        match &self.items[0] {
            Item::Config(c) => c,
            _ => unreachable!("items[0] is the main configuration"),
        }
    }

    fn main_config_mut(&mut self) -> &mut ConfigHeader {
        match &mut self.items[0] {
            Item::Config(c) => c,
            _ => unreachable!("items[0] is the main configuration"),
        }
    }

    pub fn nav_key(&self) -> KeyBinding {
        self.main_config().navigation_key
    }

    pub fn select_key(&self) -> KeyBinding {
        self.main_config().select_key
    }

    pub fn click_key(&self) -> KeyBinding {
        self.main_config().click_key
    }

    pub fn sidebar_visible(&self) -> bool {
        self.main_config().sidebar_visible
    }

    /// Where the tab list is drawn, from the main configuration.
    pub fn layout(&self) -> Layout {
        self.main_config().layout
    }

    /// The screen areas for a host terminal of this size.
    pub fn areas(&self, area: Rect) -> ui::Layout {
        ui::layout(area, self.sidebar_visible(), self.layout())
    }

    /// Starts the active session if it is lazy and has not started yet.
    fn start_active(&mut self) {
        let (active, size) = (self.active, self.content_size);
        let events = self.events.clone();
        if let Some(s) = self.sessions_mut().find(|s| s.id == active && s.status == Status::Pending) {
            s.start(size, &events);
        }
    }

    fn spawn(&mut self, tab: Tab) -> Session {
        self.next_id += 1;
        Session::new(self.next_id, tab, self.content_size, &self.events)
    }

    /// Creates the sessions of a configured tab or folder.
    fn build(&mut self, entry: Entry) -> Item {
        match entry {
            Entry::Tab(tab) => Item::Session(self.spawn(tab)),
            Entry::Folder(f) => {
                self.next_id += 1;
                let id = self.next_id;
                let sessions = f.tabs.into_iter().map(|t| self.spawn(t)).collect();
                Item::Folder(Folder { id, name: f.name, collapsed: f.collapsed, sessions })
            }
        }
    }

    /// Index of the header of the configuration that item `i` belongs to.
    pub fn config_start(&self, i: usize) -> usize {
        (0..=i.min(self.items.len() - 1)).rev().find(|&j| matches!(self.items[j], Item::Config(_))).unwrap_or(0)
    }

    /// Index just past the last item of the configuration starting at `start`.
    fn config_end(&self, start: usize) -> usize {
        (start + 1..self.items.len()).find(|&j| matches!(self.items[j], Item::Config(_))).unwrap_or(self.items.len())
    }

    pub fn config_of(&self, row: Row) -> &ConfigHeader {
        match &self.items[self.config_start(row.item())] {
            Item::Config(c) => c,
            _ => unreachable!("config_start points at a header"),
        }
    }

    /// Indices of the configuration headers, the main one first.
    pub fn config_starts(&self) -> Vec<usize> {
        (0..self.items.len()).filter(|&i| matches!(self.items[i], Item::Config(_))).collect()
    }

    /// Sessions of the configuration whose header is at `start`.
    pub fn config_sessions(&self, start: usize) -> impl Iterator<Item = &Session> {
        sessions_in(&self.items[start + 1..self.config_end(start)])
    }

    /// Starts a shell at the end of the given folder, or else of the given
    /// configuration, and returns its id.
    fn new_shell(&mut self, folder: Option<usize>, config: usize) -> u64 {
        let name = (1..)
            .map(|n| if n == 1 { "Shell".to_string() } else { format!("Shell {n}") })
            .find(|name| self.sessions().all(|s| &s.tab.name != name))
            .expect("unbounded range");
        let session = self.spawn(Tab { name, command: None, cwd: self.root.clone(), lazy: false });
        let id = session.id;
        match folder.and_then(|i| self.items.get_mut(i)) {
            Some(Item::Folder(f)) => {
                f.collapsed = false;
                f.sessions.push(session);
            }
            _ => {
                let at = self.config_end(config);
                self.items.insert(at, Item::Session(session));
            }
        }
        id
    }

    /// Adds a folder at the end of a configuration and returns its index.
    fn new_folder(&mut self, name: String, config: usize) -> usize {
        let taken = |items: &[Item], name: &str| items.iter().any(|i| matches!(i, Item::Folder(f) if f.name == name));
        let name = if name.is_empty() {
            (1..)
                .map(|n| if n == 1 { "Folder".to_string() } else { format!("Folder {n}") })
                .find(|name| !taken(&self.items, name))
                .expect("unbounded range")
        } else {
            name
        };
        self.next_id += 1;
        let at = self.config_end(config);
        self.items.insert(at, Item::Folder(Folder { id: self.next_id, name, collapsed: false, sessions: Vec::new() }));
        at
    }

    /// All sessions in sidebar order, including those in collapsed folders.
    pub fn sessions(&self) -> impl Iterator<Item = &Session> {
        sessions_in(&self.items)
    }

    fn sessions_mut(&mut self) -> impl Iterator<Item = &mut Session> {
        sessions_in_mut(&mut self.items)
    }

    pub fn active_session(&self) -> &Session {
        self.sessions().find(|s| s.id == self.active).expect("the active session exists")
    }

    /// The rows shown in the sidebar: configuration dividers (except for
    /// `ide.json` at the top), folders, and sessions unless their folder is
    /// collapsed.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            match item {
                Item::Config(c) => {
                    if i > 0 || c.file != config::FILE_NAME {
                        rows.push(Row::Config(i));
                    }
                }
                Item::Session(_) => rows.push(Row::Session { item: i, child: None }),
                Item::Folder(f) => {
                    rows.push(Row::Folder(i));
                    if !f.collapsed {
                        rows.extend((0..f.sessions.len()).map(|c| Row::Session { item: i, child: Some(c) }));
                    }
                }
            }
        }
        rows
    }

    pub fn row_session(&self, row: Row) -> Option<&Session> {
        let Row::Session { item, child } = row else { return None };
        match (self.items.get(item)?, child) {
            (Item::Session(s), None) => Some(s),
            (Item::Folder(f), Some(c)) => f.sessions.get(c),
            _ => None,
        }
    }

    pub fn row_name(&self, row: Row) -> &str {
        match (row, self.items.get(row.item())) {
            (Row::Config(_), Some(Item::Config(c))) => c.title(),
            (Row::Folder(_), Some(Item::Folder(f))) => &f.name,
            _ => self.row_session(row).map_or("", |s| &s.tab.name),
        }
    }

    /// The row of the active session, or of its folder when that is collapsed.
    pub fn active_row(&self, rows: &[Row]) -> usize {
        rows.iter()
            .position(|&r| match r {
                Row::Folder(i) => match &self.items[i] {
                    Item::Folder(f) => f.collapsed && f.sessions.iter().any(|s| s.id == self.active),
                    _ => false,
                },
                row => self.row_session(row).is_some_and(|s| s.id == self.active),
            })
            .unwrap_or(0)
    }

    pub fn nav_rows(&self, rows: &[Row]) -> Vec<NavRow> {
        let starts: Vec<usize> = (0..self.items.len()).filter(|&i| matches!(self.items[i], Item::Config(_))).collect();
        rows.iter()
            .map(|&row| {
                let config = starts.iter().rposition(|&s| s <= row.item()).unwrap_or(0);
                let (kind, running) = match row {
                    Row::Config(i) => (RowKind::Config, self.config_sessions(i).any(Session::is_running)),
                    Row::Folder(i) => match &self.items[i] {
                        Item::Folder(f) => {
                            (RowKind::Folder { collapsed: f.collapsed }, f.sessions.iter().any(Session::is_running))
                        }
                        _ => unreachable!("folder row points at a folder"),
                    },
                    Row::Session { .. } => (RowKind::Session, self.row_session(row).is_some_and(Session::is_running)),
                };
                NavRow { kind, running, config }
            })
            .collect()
    }

    /// Makes a session active and expands its folder.
    fn activate(&mut self, id: u64) {
        self.active = id;
        for item in &mut self.items {
            if let Item::Folder(f) = item
                && f.sessions.iter().any(|s| s.id == id)
            {
                f.collapsed = false;
            }
        }
    }

    /// The configuration starting at `start` as it is now, for saving.
    fn snapshot(&self, start: usize) -> Config {
        let Item::Config(header) = &self.items[start] else { unreachable!("snapshot of a configuration header") };
        let entries = self.items[start + 1..self.config_end(start)]
            .iter()
            .filter_map(|item| match item {
                Item::Session(s) => Some(Entry::Tab(s.tab.clone())),
                Item::Folder(f) => Some(Entry::Folder(config::Folder {
                    name: f.name.clone(),
                    collapsed: f.collapsed,
                    tabs: f.sessions.iter().map(|s| s.tab.clone()).collect(),
                })),
                Item::Config(_) => None,
            })
            .collect();
        Config {
            navigation_key: header.navigation_key,
            select_key: header.select_key,
            click_key: header.click_key,
            sidebar_visible: header.sidebar_visible,
            icons: header.icons,
            layout: header.layout,
            overrides: header.overrides,
            entries,
            scripts_folder: header.scripts_folder.clone(),
            popups: header.popups.clone(),
        }
    }

    /// The configuration header index of the selected row.
    fn selected_config(&self) -> usize {
        self.rows().get(self.selected_row()).map_or(0, |r| self.config_start(r.item()))
    }

    /// Writes the selected configuration to `file` in the project directory,
    /// asking before replacing an existing file, with what would change.
    fn save(&mut self, file: String, overwrite: bool) {
        let path = self.root.join(&file);
        let text = self.snapshot(self.selected_config()).to_json(&self.root);
        if !overwrite && path.symlink_metadata().is_ok() {
            let diff = match std::fs::read_to_string(&path) {
                Ok(old) if old == text => {
                    self.message = Some(format!("{file} is already up to date"));
                    return;
                }
                Ok(old) => diff_lines(&old, &text),
                Err(e) => vec![format!("(cannot read it: {e})")],
            };
            if let Mode::Navigation { confirm, .. } = &mut self.mode {
                *confirm = Some(Confirm::Overwrite { file, diff });
            }
            return;
        }
        let found = file == config::FILE_NAME || config::section_name(&file).is_some();
        self.message = Some(match std::fs::write(&path, text) {
            Ok(()) if found => format!("Saved {file}"),
            Ok(()) => format!("Saved {file} (ide only opens ide.json and ide.<name>.json; open it with: ide {file})"),
            Err(e) => format!("Cannot save {file}: {e}"),
        });
    }

    /// Resizes the active session to the content area of a host terminal of
    /// the given size. Hidden sessions are resized when they are activated.
    pub fn sync_size(&mut self, area: Rect) {
        self.host = area;
        self.content_size = ui::pty_size(self.areas(area).content);
        let ((rows, cols), active) = (self.content_size, self.active);
        if let Some(s) = self.sessions_mut().find(|s| s.id == active) {
            s.resize(rows, cols);
        }
        let (rows, cols) = ui::pty_size(ui::float_inner(self.float_outer(area)));
        if let Some(f) = &mut self.float {
            f.session.resize(rows, cols);
        }
    }

    pub fn handle(&mut self, event: Event) {
        match event {
            Event::Term(TermEvent::Key(key)) if key.kind != KeyEventKind::Release => self.handle_key(&key),
            Event::Term(TermEvent::Paste(text)) => {
                // Pastes go to the child only; they never trigger navigation.
                if self.mode == Mode::Terminal {
                    let session = self.focused_session();
                    session.write(input::encode_paste(&text, session.parser.screen().bracketed_paste()));
                }
            }
            Event::Term(TermEvent::Resize(..)) => {
                // The frozen screen no longer fits.
                if let Mode::Select { previous, .. } | Mode::Click { previous, .. } = &self.mode {
                    self.mode = (**previous).clone();
                }
                self.dirty = true;
            }
            Event::Term(_) => {}
            Event::Output { id, generation, bytes } => {
                let frozen = self.mode.is_frozen();
                let shown = id == self.active || self.float_shown().is_some_and(|f| f.session.id == id);
                if let Some(s) = self.find(id, generation) {
                    s.process_output(&bytes);
                    self.dirty |= shown && !frozen;
                }
            }
            Event::Eof { id, generation } => {
                if let Some(s) = self.find(id, generation) {
                    self.dirty |= s.poll_exit();
                }
                self.settle_float();
            }
            Event::Signal(libc::SIGCHLD) => {
                let mut changed = false;
                for s in self.sessions_mut() {
                    changed |= s.poll_exit();
                }
                if let Some(f) = &mut self.float {
                    changed |= f.session.poll_exit();
                }
                self.dirty |= changed;
                self.settle_float();
            }
            Event::Signal(_) => self.quit = true,
        }
    }

    /// The session with this id, if `generation` is still current.
    fn find(&mut self, id: u64, generation: u64) -> Option<&mut Session> {
        if self.float.as_ref().is_some_and(|f| f.session.id == id && f.session.generation == generation) {
            return self.float.as_mut().map(|f| &mut f.session);
        }
        self.sessions_mut().find(|s| s.id == id && s.generation == generation)
    }

    fn handle_key(&mut self, key: &KeyEvent) {
        self.dirty |= self.message.take().is_some();
        // In select and click mode, the navigation key and the other one
        // leave and then do what they do.
        let pass_on = match self.mode {
            Mode::Select { .. } => Some(self.select_key_press(key)),
            Mode::Click { .. } => Some(self.click_key_press(key)),
            _ => None,
        };
        if let Some(pass_on) = pass_on {
            self.dirty = true;
            if !pass_on {
                return;
            }
        }
        if self.select_key().matches(key) {
            self.start_select();
            return;
        }
        if self.click_key().matches(key) {
            self.start_click();
            return;
        }
        if self.float_key(key) {
            self.dirty = true;
            self.start_active();
            return;
        }
        if matches!(self.mode, Mode::Edit { .. }) {
            self.dirty = true;
            self.edit_key(key);
            self.start_active();
            return;
        }
        if matches!(self.mode, Mode::Run { .. } | Mode::Launch { .. }) {
            self.dirty = true;
            self.run_window_key(key);
            self.start_active();
            return;
        }
        let rows = self.rows();
        let nav_rows = self.nav_rows(&rows);
        let before = self.mode.clone();
        let (nav_key, active_row) = (self.nav_key(), self.active_row(&rows));
        // A bar runs sideways and shows one configuration at a time: h/l
        // move along it, j/k switch configurations, and digits count within
        // it.
        let bar = matches!(self.mode, Mode::Navigation { confirm: None, .. })
            && self.layout().is_bar()
            && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let action = match key.code {
            _ if self.float_nav_key(key) => Action::None,
            KeyCode::Char('h' | 'l') | KeyCode::Left | KeyCode::Right if bar => {
                bar_move(&mut self.mode, matches!(key.code, KeyCode::Char('l') | KeyCode::Right), &nav_rows)
            }
            KeyCode::Char('j' | 'k') | KeyCode::Down | KeyCode::Up if bar => {
                bar_config(&mut self.mode, matches!(key.code, KeyCode::Char('j') | KeyCode::Down), &nav_rows);
                Action::None
            }
            KeyCode::Char(c @ '1'..='9') if bar && key.modifiers.is_empty() => bar_digit(&mut self.mode, c, &nav_rows),
            _ => navigate(&mut self.mode, key, &nav_key, &nav_rows, active_row),
        };
        self.dirty |= self.mode != before;
        if action != Action::None && action != Action::Forward {
            self.dirty = true;
        }
        let row = |r: usize| rows.get(r).copied();
        let opens_tab = matches!(action, Action::Activate(_) | Action::NewShell(_));
        match action {
            Action::None => {}
            Action::Forward => {
                let session = self.focused_session();
                let bytes = input::encode_key(key, session.parser.screen().application_cursor());
                if !bytes.is_empty() {
                    session.write(bytes);
                }
            }
            Action::Activate(r) => {
                if let Some(id) = row(r).and_then(|r| self.row_session(r)).map(|s| s.id) {
                    self.activate(id);
                }
            }
            Action::SetCollapsed(r, collapsed) => {
                if let Some(Row::Folder(i)) = row(r)
                    && let Item::Folder(f) = &mut self.items[i]
                {
                    f.collapsed = collapsed;
                }
            }
            Action::NewShell(r) => {
                // A collapsed folder's shells would be hidden, so the new one
                // goes next to the folder instead.
                let folder = match row(r) {
                    Some(Row::Folder(i)) if matches!(&self.items[i], Item::Folder(f) if !f.collapsed) => Some(i),
                    Some(Row::Session { item: i, child: Some(_) }) => Some(i),
                    _ => None,
                };
                let config = row(r).map_or(0, |r| self.config_start(r.item()));
                let id = self.new_shell(folder, config);
                self.activate(id);
            }
            Action::NewFolder(name) => {
                let i = self.new_folder(name, self.selected_config());
                self.select_item(self.items[i].key());
            }
            Action::NewConfig(name) => self.new_config(&name),
            Action::Close(r) => {
                if let Some(r) = row(r) {
                    self.close(r);
                }
            }
            Action::Restart(r) => {
                if let Some(r) = row(r) {
                    self.restart(r);
                }
            }
            Action::SaveSelected => {
                let Item::Config(c) = &self.items[self.selected_config()] else { return };
                self.save(c.file.clone(), false);
            }
            Action::Save { file, overwrite } => self.save(file, overwrite),
            Action::Cut(r) | Action::Copy(r) if matches!(row(r), Some(Row::Config(_))) => {
                self.message = Some("A config can't be cut or copied; move or copy its terminals and folders".into());
            }
            Action::Cut(r) => {
                if let Some(r) = row(r)
                    && let Some(key) = self.row_key(r)
                {
                    let name = self.row_name(r).to_string();
                    if self.clipboard == Some(Clipboard::Cut(key)) {
                        self.clipboard = None;
                        self.message = Some(format!("Cut of {name:?} cancelled"));
                    } else {
                        self.clipboard = Some(Clipboard::Cut(key));
                        self.message = Some(format!("Cut {name:?}: p pastes below, P above, d again cancels"));
                    }
                }
            }
            Action::Copy(r) => {
                if let Some(r) = row(r)
                    && let Some(entry) = self.row_entry(r)
                {
                    self.message = Some(format!("Copied {:?}: p/P pastes a new copy below/above", self.row_name(r)));
                    self.clipboard = Some(Clipboard::Copy(entry));
                }
            }
            Action::Paste { row: r, after } => {
                if let Some(r) = row(r) {
                    self.paste(r, after);
                }
            }
            Action::Edit(r) => {
                if let Some(target) = row(r) {
                    self.mode = Mode::Edit { selected: r, target, field: 0, input: None, error: None };
                }
            }
            Action::EditConfig(r) => {
                let target = Row::Config(row(r).map_or(0, |r| self.config_start(r.item())));
                self.mode = Mode::Edit { selected: r, target, field: 0, input: None, error: None };
            }
            Action::ToggleSidebar => {
                let c = self.main_config_mut();
                c.sidebar_visible = !c.sidebar_visible;
            }
            Action::OpenRun => self.open_run(),
            Action::CloseFloat => self.close_float(),
            Action::Quit => self.quit = true,
        }
        // Opening a tab hides the float.
        if opens_tab && let Some(f) = &mut self.float {
            f.hidden = true;
        }
        self.start_active();
    }

    /// Freezes the screen as it is now and enters select mode, with the
    /// cursor where the active terminal's is.
    /// The screen as it is now: its picture, the rows to read (all but the
    /// status line) with whether each wraps into the next, and the content
    /// area, all relative to the picture.
    fn freeze(&self) -> (ratatui::buffer::Buffer, Vec<(u16, bool)>, Rect) {
        use ratatui::backend::TestBackend;
        let area = self.host;
        let Ok(mut terminal) = ratatui::Terminal::new(TestBackend::new(area.width, area.height));
        let Ok(frame) = terminal.draw(|frame| ui::draw(frame, self));
        let snapshot = frame.buffer.clone();
        let l = self.areas(area);
        let focus = self.focus_area();
        let screen = self.focused_session().parser.screen();
        // Lines of the terminal that wrap are read as one, if the content
        // area spans the whole width so its rows are the screen's.
        let full_width = focus.x == area.x && focus.width == area.width;
        let rows = (area.y..area.y + area.height)
            .filter(|&y| l.status.height == 0 || y != l.status.y)
            .map(|y| {
                let row = y.wrapping_sub(focus.y);
                (y - area.y, full_width && row < focus.height && screen.row_wrapped(row))
            })
            .collect();
        let content = Rect { x: focus.x - area.x, y: focus.y - area.y, ..focus };
        (snapshot, rows, content)
    }

    /// Freezes the screen and enters select mode, with the cursor where the
    /// active terminal's is.
    fn start_select(&mut self) {
        let (snapshot, rows, content) = self.freeze();
        let (row, col) = self.focused_session().parser.screen().cursor_position();
        let cursor = (content.x + col.min(content.width.saturating_sub(1)), content.y + row);
        if let Some(select) = Select::new(snapshot, rows, cursor) {
            let previous = Box::new(std::mem::replace(&mut self.mode, Mode::Terminal));
            self.mode = Mode::Select { previous, select: Box::new(select) };
            self.dirty = true;
        }
    }

    /// Freezes the screen and enters click mode with the links on it.
    fn start_click(&mut self) {
        let (snapshot, rows, content) = self.freeze();
        let session = self.focused_session();
        // Hyperlinks are in the active terminal's coordinates.
        let hyperlinks = session
            .hyperlinks()
            .into_iter()
            .map(|h| {
                let cells = (h.start.0..=h.end.0)
                    .filter(|&row| row < content.height)
                    .map(|row| {
                        let from = if row == h.start.0 { h.start.1 } else { 0 };
                        let to = if row == h.end.0 { h.end.1 } else { content.width };
                        (content.y + row, content.x + from.min(content.width)..content.x + to.min(content.width))
                    })
                    .filter(|(_, cols)| !cols.is_empty())
                    .collect::<Vec<_>>();
                // Left out where something is drawn over it, such as the
                // info panel while navigating.
                let shown: String = cells
                    .iter()
                    .flat_map(|(y, xs)| xs.clone().map(move |x| (x, *y)))
                    .map(|xy| snapshot[xy].symbol())
                    .collect();
                let visible = shown.split_whitespace().eq(h.text.split_whitespace());
                (h.url, if visible { cells } else { Vec::new() })
            })
            .collect();
        let dirs = [session.tab.cwd.clone(), self.root.clone()];
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let resolve = |text: &str| {
            let path = match text.strip_prefix("~/") {
                Some(rest) => home.as_ref()?.join(rest),
                None => PathBuf::from(text),
            };
            let found = if path.is_absolute() {
                Some(path).filter(|p| p.exists())
            } else {
                dirs.iter().map(|d| d.join(&path)).find(|p| p.exists())
            };
            found.map(|p| p.display().to_string())
        };
        let click = Click::new(snapshot, &rows, hyperlinks, resolve);
        let previous = Box::new(std::mem::replace(&mut self.mode, Mode::Terminal));
        self.mode = Mode::Click { previous, click: Box::new(click) };
        self.dirty = true;
    }

    /// Handles a key in click mode, like `select_key_press`.
    fn click_key_press(&mut self, key: &KeyEvent) -> bool {
        let leave = self.click_key().matches(key);
        let pass_on = !leave && (self.nav_key().matches(key) || self.select_key().matches(key));
        let Mode::Click { previous, click } = &mut self.mode else { return false };
        let outcome = if leave || pass_on { click::Outcome::Exit } else { click.key(key) };
        match outcome {
            click::Outcome::None => {}
            click::Outcome::Exit => self.mode = (**previous).clone(),
            click::Outcome::Open(target) => {
                self.message = Some(format!("Opening {target}"));
                self.mode = (**previous).clone();
                self.opened = Some(target);
            }
            click::Outcome::Copy(target) => {
                self.register = Some(target.clone());
                self.copied = Some(target);
            }
        }
        pass_on
    }

    /// Handles a key in select mode. Returns true when the key leaves it
    /// and is to be handled by the mode it goes back to (the navigation or
    /// click key).
    fn select_key_press(&mut self, key: &KeyEvent) -> bool {
        let leave = self.select_key().matches(key);
        let pass_on = !leave && (self.nav_key().matches(key) || self.click_key().matches(key));
        let Mode::Select { previous, select } = &mut self.mode else { return false };
        let outcome = if leave || pass_on { select::Outcome::Exit } else { select.key(key) };
        match outcome {
            select::Outcome::None => {}
            select::Outcome::Exit => self.mode = (**previous).clone(),
            select::Outcome::Copy(text) => {
                self.register = Some(text.clone());
                self.copied = Some(text);
            }
            select::Outcome::Paste(text) => {
                let Some(text) = text.or_else(|| self.register.clone()) else {
                    select.message = Some("Nothing copied yet: select with v, V or Ctrl+V and copy with y".into());
                    return false;
                };
                self.register = Some(text.clone());
                self.mode = Mode::Terminal;
                let session = self.focused_session();
                session.write(input::encode_paste(&text, session.parser.screen().bracketed_paste()));
            }
            select::Outcome::Click(x, y) => match self.click_at(x, y) {
                Ok(()) => self.mode = Mode::Terminal,
                Err(message) => {
                    if let Mode::Select { select, .. } = &mut self.mode {
                        select.message = Some(message);
                    }
                }
            },
        }
        pass_on
    }

    /// Moves the focused terminal's cursor to a cell of the frozen screen
    /// (relative to it, like select mode's positions): a mouse click for a
    /// program that asked for them, otherwise arrow keys along the line the
    /// cursor is on, as terminals do for a click on a shell prompt.
    fn click_at(&self, x: u16, y: u16) -> Result<(), String> {
        let focus = self.focus_area();
        let (left, top) = (focus.x - self.host.x, focus.y - self.host.y);
        // `a` on the last column lands just past it: the last column then.
        if y < top || y >= top + focus.height || x < left || x > left + focus.width || focus.width == 0 {
            return Err("Outside the terminal".into());
        }
        let (row, col) = (y - top, (x - left).min(focus.width - 1));
        let session = self.focused_session();
        let screen = session.parser.screen();
        let mode = screen.mouse_protocol_mode();
        if mode != vt100::MouseProtocolMode::None {
            let bytes = input::encode_click(col, row, mode, screen.mouse_protocol_encoding());
            if bytes.is_empty() {
                return Err("Too far right for this program's mouse reports".into());
            }
            session.write(bytes);
            return Ok(());
        }
        if screen.alternate_screen() {
            return Err(format!("{} doesn't take mouse clicks", session.tab.name));
        }
        let presses = arrow_presses(screen, (row, col))?;
        let app_cursor = screen.application_cursor();
        let arrow = KeyEvent::new(if presses < 0 { KeyCode::Left } else { KeyCode::Right }, KeyModifiers::NONE);
        session.write(input::encode_key(&arrow, app_cursor).repeat(presses.unsigned_abs()));
        Ok(())
    }

    fn select_item(&mut self, key: Key) {
        let rows = self.rows();
        if let Some(selected) = rows.iter().position(|&r| self.row_key(r) == Some(key)) {
            self.mode = Mode::Navigation { selected, confirm: None };
        }
    }

    /// Adds an empty configuration `ide.<name>.json` at the end, unsaved.
    fn new_config(&mut self, name: &str) {
        let Ok(file) = config::section_file(name) else { return };
        if self.items.iter().any(|i| matches!(i, Item::Config(c) if c.file == file)) {
            self.message = Some(format!("{file} is already open"));
            return;
        }
        let header = self.header(file.clone(), &Config::default());
        let key = header.key();
        self.items.push(header);
        self.select_item(key);
        self.message = Some(format!("Added {file}: n adds a terminal, f a folder, d/p move into it, s saves it"));
    }

    fn toggle_lazy(&mut self, item: usize, child: Option<usize>) {
        let (size, events) = (self.content_size, self.events.clone());
        let Some(s) = session_mut(&mut self.items, item, child) else { return };
        s.tab.lazy = !s.tab.lazy;
        let name = &s.tab.name;
        self.message = Some(if s.tab.lazy {
            format!("{name:?} is lazy: it starts when first opened")
        } else {
            format!("{name:?} is no longer lazy: it starts with ide")
        });
        // A session that was waiting to be opened starts now.
        if !s.tab.lazy && s.status == Status::Pending {
            s.start(size, &events);
        }
    }

    /// A path as shown and edited: relative to the project directory when
    /// inside it, `.` for the project directory itself.
    fn display_path(&self, path: &std::path::Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
            Ok(rel) => rel.display().to_string(),
            Err(_) => path.display().to_string(),
        }
    }

    /// The settings shown in the info panel and edit form of a row.
    pub fn fields(&self, target: Row) -> Vec<Field> {
        let field = |id, label, value: String, raw: String| Field { id, label, value, raw };
        match (target, self.items.get(target.item())) {
            (Row::Session { .. }, _) => {
                let Some(s) = self.row_session(target) else { return Vec::new() };
                let command = s.tab.command.clone().unwrap_or_default();
                let shown = s.tab.command.clone().unwrap_or_else(|| format!("(interactive {})", session::user_shell()));
                let cwd = self.display_path(&s.tab.cwd);
                vec![
                    field(FieldId::Name, "Name", s.tab.name.clone(), s.tab.name.clone()),
                    field(FieldId::Command, "Command", shown, command),
                    field(FieldId::Cwd, "Directory", cwd.clone(), cwd),
                    field(FieldId::Lazy, "Lazy", yes_no(s.tab.lazy), String::new()),
                ]
            }
            (Row::Folder(_), Some(Item::Folder(f))) => {
                vec![field(FieldId::Name, "Name", f.name.clone(), f.name.clone())]
            }
            (Row::Config(_), Some(Item::Config(c))) => {
                let mut fields = Vec::new();
                if c.file != config::FILE_NAME {
                    fields.push(field(FieldId::ConfigName, "Name", c.title().into(), c.title().into()));
                }
                let key = config::key_text(&c.navigation_key);
                let select_key = config::key_text(&c.select_key);
                let click_key = config::key_text(&c.click_key);
                let icons = match c.icons {
                    Icons::Auto => "auto",
                    Icons::On => "on",
                    Icons::Off => "off",
                };
                fields.extend([
                    field(FieldId::Override, "Override", yes_no(c.overrides), String::new()),
                    field(FieldId::NavKey, "Navigation key", key.clone(), key),
                    field(FieldId::SelectKey, "Select key", select_key.clone(), select_key),
                    field(FieldId::ClickKey, "Click key", click_key.clone(), click_key),
                    field(FieldId::Layout, "Layout", c.layout.name().into(), String::new()),
                    field(
                        FieldId::Sidebar,
                        "Tab list",
                        if c.sidebar_visible { "shown" } else { "hidden" }.into(),
                        String::new(),
                    ),
                    field(FieldId::Icons, "Icons", icons.into(), String::new()),
                ]);
                fields
            }
            _ => Vec::new(),
        }
    }

    /// The buttons of a row's window.
    pub fn buttons(&self, target: Row) -> Vec<Button> {
        match target {
            Row::Session { .. } => vec![Button::Restart, Button::Close],
            Row::Folder(_) => vec![Button::NewShell, Button::Close],
            // The main configuration can't be closed.
            Row::Config(0) => vec![Button::Save, Button::SaveAs, Button::NewConfig],
            Row::Config(_) => vec![Button::Save, Button::SaveAs, Button::NewConfig, Button::Close],
        }
    }

    fn edit_key(&mut self, key: &KeyEvent) {
        let Mode::Edit { selected, target, field, input, error } = self.mode.clone() else { return };
        if self.nav_key().matches(key) {
            self.mode = Mode::Terminal;
            return;
        }
        let back = Mode::Navigation { selected, confirm: None };
        let (fields, buttons) = (self.fields(target), self.buttons(target));
        let count = fields.len() + buttons.len();
        if field >= count {
            self.mode = back;
            return;
        }
        let (mut field, mut input, mut error) = (field, input, error);
        match input.take() {
            Some(mut text) => match key.code {
                KeyCode::Esc => error = None,
                KeyCode::Enter => match self.apply(target, fields[field].id, &text) {
                    Ok(()) => error = None,
                    Err(e) => {
                        error = Some(e);
                        input = Some(text);
                    }
                },
                _ => {
                    if edit_text(&mut text, key, PROMPT_MAX_CHARS) {
                        error = None;
                    }
                    input = Some(text);
                }
            },
            None => {
                let pressed = match key.code {
                    _ if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => None,
                    KeyCode::Char(c) if c != ' ' => buttons.iter().copied().find(|b| b.key() == c),
                    KeyCode::Enter | KeyCode::Char(' ') => field.checked_sub(fields.len()).map(|b| buttons[b]),
                    _ => None,
                };
                if let Some(button) = pressed {
                    self.press(selected, target, button);
                    return;
                }
                match key.code {
                    KeyCode::Char('j') | KeyCode::Down => field = (field + 1).min(count - 1),
                    KeyCode::Char('k') | KeyCode::Up => field = field.saturating_sub(1),
                    KeyCode::Enter | KeyCode::Char(' ') if fields[field].id.is_text() => {
                        input = Some(fields[field].raw.chars().take(PROMPT_MAX_CHARS).collect());
                    }
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if let Err(e) = self.apply(target, fields[field].id, "") {
                            error = Some(e);
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.mode = back;
                        return;
                    }
                    _ => {}
                }
            }
        }
        self.mode = Mode::Edit { selected, target, field, input, error };
    }

    /// Runs a window's button. The window closes: back to Navigation mode on
    /// the window's row (where it has one), which then asks a question or
    /// prompts for a name if the button needs one.
    fn press(&mut self, selected: usize, target: Row, button: Button) {
        let sel = self.rows().iter().position(|&r| r == target).unwrap_or(selected);
        self.mode = Mode::Navigation { selected: sel, confirm: None };
        let running = match target {
            Row::Config(i) => self.config_sessions(i).any(Session::is_running),
            Row::Folder(i) => matches!(&self.items[i], Item::Folder(f) if f.sessions.iter().any(Session::is_running)),
            Row::Session { .. } => self.row_session(target).is_some_and(Session::is_running),
        };
        let prompt = |prompt, text: String| Mode::Prompt { selected: sel, prompt, text, error: None };
        match button {
            Button::Restart | Button::Close if running => {
                let confirm = if button == Button::Restart { Confirm::Restart } else { Confirm::Close };
                self.mode = Mode::Navigation { selected: sel, confirm: Some(confirm) };
            }
            Button::Restart => self.restart(target),
            Button::Close => self.close(target),
            Button::NewShell => {
                let id = self.new_shell(Some(target.item()), self.config_start(target.item()));
                self.activate(id);
                self.mode = Mode::Terminal;
            }
            Button::NewConfig => self.mode = prompt(Prompt::NewConfig, String::new()),
            Button::Save => self.save(self.config_of(target).file.clone(), false),
            Button::SaveAs => {
                let text = self.config_of(target).file.chars().take(PROMPT_MAX_CHARS).collect();
                self.mode = prompt(Prompt::Save, text);
            }
        }
    }

    /// Stops and starts a session again.
    fn restart(&mut self, row: Row) {
        if let Row::Session { item, child } = row
            && let Some(s) = session_mut(&mut self.items, item, child)
        {
            session::stop_all(&mut [&mut *s], STOP_GRACE);
            s.start(self.content_size, &self.events);
        }
    }

    /// Changes one setting. Toggles and cycles ignore `text`.
    fn apply(&mut self, target: Row, id: FieldId, text: &str) -> Result<(), String> {
        let text = text.trim();
        let name =
            || if text.is_empty() { Err("the name must not be empty".to_string()) } else { Ok(text.to_string()) };
        let root = self.root.clone();
        if let Row::Session { item, child } = target {
            if id == FieldId::Lazy {
                self.toggle_lazy(item, child);
                return Ok(());
            }
            let Some(s) = session_mut(&mut self.items, item, child) else { return Ok(()) };
            let started = s.status != Status::Pending;
            match id {
                FieldId::Name => s.tab.name = name()?,
                FieldId::Command => s.tab.command = Some(text.to_string()).filter(|c| !c.is_empty()),
                FieldId::Cwd => s.tab.cwd = if text.is_empty() || text == "." { root } else { root.join(text) },
                _ => {}
            }
            if started && matches!(id, FieldId::Command | FieldId::Cwd) {
                self.message = Some("Restart it (r) to use the new setting".into());
            }
            return Ok(());
        }
        let i = target.item();
        let taken = self.run_keys();
        let files: Vec<String> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(j, item)| match item {
                Item::Config(c) if j != i => Some(c.file.clone()),
                _ => None,
            })
            .collect();
        match self.items.get_mut(i) {
            Some(Item::Folder(f)) if id == FieldId::Name => f.name = name()?,
            Some(Item::Config(c)) => match id {
                FieldId::ConfigName => {
                    let file = config::section_file(text)?;
                    if files.contains(&file) {
                        return Err(format!("{file} is already open"));
                    }
                    c.file = file;
                    self.message = Some(format!("Now saved as {} (s)", c.file));
                }
                FieldId::Override => {
                    c.overrides = !c.overrides;
                    self.message = Some("Takes effect the next time ide starts, once saved (s)".into());
                }
                FieldId::NavKey | FieldId::SelectKey | FieldId::ClickKey => {
                    let examples = match id {
                        FieldId::NavKey => "examples: ctrl+g, alt+n, f12",
                        FieldId::SelectKey => "examples: ctrl+alt+space, alt+v, f11",
                        _ => "examples: alt+o, ctrl+alt+o, f10",
                    };
                    let key = KeyBinding::parse(text).ok_or(examples)?;
                    let others = [
                        (FieldId::NavKey, c.navigation_key, "the navigation key"),
                        (FieldId::SelectKey, c.select_key, "the select key"),
                        (FieldId::ClickKey, c.click_key, "the click key"),
                    ];
                    if let Some((.., name)) = others.iter().find(|(f, k, _)| *f != id && *k == key) {
                        return Err(format!("that is {name}"));
                    }
                    if let Some((_, name)) = taken.iter().find(|(k, _)| *k == key) {
                        return Err(format!("that is the key of {name}"));
                    }
                    match id {
                        FieldId::NavKey => c.navigation_key = key,
                        FieldId::SelectKey => c.select_key = key,
                        _ => c.click_key = key,
                    }
                }
                FieldId::Sidebar => c.sidebar_visible = !c.sidebar_visible,
                FieldId::Layout => c.layout = c.layout.next(),
                FieldId::Icons => {
                    c.icons = match c.icons {
                        Icons::Auto => Icons::On,
                        Icons::On => Icons::Off,
                        Icons::Off => Icons::Auto,
                    };
                    if i == 0 {
                        self.icons = c.icons.enabled();
                    }
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    pub fn row_key(&self, row: Row) -> Option<Key> {
        match row {
            Row::Config(i) | Row::Folder(i) => Some(self.items.get(i)?.key()),
            row => self.row_session(row).map(|s| Key::Session(s.id)),
        }
    }

    pub fn selected_row(&self) -> usize {
        match *self.mode.underlying() {
            Mode::Navigation { selected, .. }
            | Mode::Prompt { selected, .. }
            | Mode::Edit { selected, .. }
            | Mode::Run { selected, .. }
            | Mode::Launch { selected, .. } => selected,
            Mode::Terminal | Mode::Select { .. } | Mode::Click { .. } => 0,
        }
    }

    /// The configuration of a row's session or folder.
    fn row_entry(&self, row: Row) -> Option<Entry> {
        match row {
            Row::Folder(i) => match self.items.get(i)? {
                Item::Folder(f) => Some(Entry::Folder(config::Folder {
                    name: f.name.clone(),
                    collapsed: f.collapsed,
                    tabs: f.sessions.iter().map(|s| s.tab.clone()).collect(),
                })),
                _ => None,
            },
            Row::Config(_) => None,
            row => self.row_session(row).map(|s| Entry::Tab(s.tab.clone())),
        }
    }

    /// Where a paste next to `row` goes. Sessions pasted below an expanded
    /// folder go to its start, and next to a session in a folder join that
    /// folder. Folders do not nest, so they always land at the top level.
    /// Below a config divider is the start of that config, above it the end
    /// of the previous one.
    fn dest(&self, row: Row, folder: bool, after: bool) -> Option<Dest> {
        Some(match row {
            Row::Folder(i) => {
                let Item::Folder(f) = self.items.get(i)? else { return None };
                if !folder && after && !f.collapsed {
                    Dest::InFolder { folder: f.id, anchor: None, after }
                } else {
                    Dest::TopLevel { anchor: Key::Folder(f.id), after }
                }
            }
            Row::Config(i) | Row::Session { item: i, child: None } => {
                Dest::TopLevel { anchor: self.items.get(i)?.key(), after }
            }
            Row::Session { item, child: Some(_) } => {
                let parent = self.items.get(item)?.key();
                let Key::Folder(id) = parent else { return None };
                if folder {
                    Dest::TopLevel { anchor: parent, after }
                } else {
                    Dest::InFolder { folder: id, anchor: Some(self.row_session(row)?.id), after }
                }
            }
        })
    }

    /// Moves the cut session or folder, or creates a new copy, next to `row`,
    /// and selects it. Moving never stops or restarts a session.
    fn paste(&mut self, row: Row, after: bool) {
        let Some(clipboard) = self.clipboard.clone() else {
            self.message = Some("Nothing to paste: d cuts, y copies".into());
            return;
        };
        let folder = matches!(clipboard, Clipboard::Cut(Key::Folder(_)) | Clipboard::Copy(Entry::Folder(_)));
        let Some(dest) = self.dest(row, folder, after) else { return };
        let item = match clipboard {
            Clipboard::Cut(key) => {
                self.clipboard = None;
                let onto_itself = match dest {
                    Dest::TopLevel { anchor, .. } => anchor == key,
                    Dest::InFolder { anchor, .. } => anchor.map(Key::Session) == Some(key),
                };
                if onto_itself {
                    return;
                }
                match self.take(key) {
                    Some(item) => item,
                    None => {
                        self.message = Some("The cut session or folder was closed".into());
                        return;
                    }
                }
            }
            Clipboard::Copy(entry) => self.build(entry),
        };
        let key = item.key();
        self.insert(dest, item);
        self.select_item(key);
    }

    /// Removes a session or folder from the list without stopping it.
    fn take(&mut self, key: Key) -> Option<Item> {
        if let Some(i) = self.items.iter().position(|item| item.key() == key) {
            return Some(self.items.remove(i));
        }
        let Key::Session(id) = key else { return None };
        self.items.iter_mut().find_map(|item| match item {
            Item::Folder(f) => {
                let c = f.sessions.iter().position(|s| s.id == id)?;
                Some(Item::Session(f.sessions.remove(c)))
            }
            _ => None,
        })
    }

    fn insert(&mut self, dest: Dest, item: Item) {
        match (dest, item) {
            (Dest::InFolder { folder, anchor, after }, Item::Session(s)) => {
                let found = self.items.iter_mut().find_map(|i| match i {
                    Item::Folder(f) if f.id == folder => Some(f),
                    _ => None,
                });
                match found {
                    Some(f) => {
                        let at = anchor.and_then(|id| f.sessions.iter().position(|s| s.id == id));
                        let at = at.map_or(0, |i| i + usize::from(after));
                        f.collapsed = false;
                        f.sessions.insert(at, s);
                    }
                    None => self.items.push(Item::Session(s)),
                }
            }
            (Dest::TopLevel { anchor, after }, item) => {
                let at = self.items.iter().position(|i| i.key() == anchor);
                // Nothing goes above the main configuration's header.
                let at = at.map_or(self.items.len(), |i| i + usize::from(after)).max(1);
                self.items.insert(at, item);
            }
            (Dest::InFolder { .. }, item) => self.items.push(item),
        }
    }

    /// Closes a session, a folder or a whole configuration (in this run;
    /// files are kept). If the active session goes, the next one (or else
    /// the previous one) becomes active.
    fn close(&mut self, row: Row) {
        let order: Vec<u64> = self.sessions().map(|s| s.id).collect();
        match row {
            Row::Config(0) => {
                self.message = Some("The main config can't be closed".into());
                return;
            }
            Row::Config(i) => {
                let end = self.config_end(i);
                session::stop_all(&mut sessions_in_mut(&mut self.items[i..end]).collect::<Vec<_>>(), STOP_GRACE);
                self.items.drain(i..end);
            }
            Row::Folder(i) => {
                if let Some(Item::Folder(f)) = self.items.get_mut(i) {
                    session::stop_all(&mut f.sessions.iter_mut().collect::<Vec<_>>(), STOP_GRACE);
                    self.items.remove(i);
                }
            }
            Row::Session { item, child } => {
                let Some(s) = session_mut(&mut self.items, item, child) else { return };
                session::stop_all(&mut [s], STOP_GRACE);
                match (&mut self.items[item], child) {
                    (Item::Folder(f), Some(c)) => drop(f.sessions.remove(c)),
                    _ => drop(self.items.remove(item)),
                }
            }
        }
        if !self.sessions().any(|s| s.id == self.active) {
            let pos = order.iter().position(|&id| id == self.active).unwrap_or(0);
            let next = order[pos..]
                .iter()
                .chain(order[..pos].iter().rev())
                .copied()
                .find(|&id| self.sessions().any(|s| s.id == id));
            self.active = match next {
                Some(id) => id,
                None => self.new_shell(None, 0),
            };
        }
        let last = self.rows().len().saturating_sub(1);
        if let Mode::Navigation { selected, .. } = &mut self.mode {
            *selected = (*selected).min(last);
        }
        self.sweep_tmpfiles();
    }

    pub fn shutdown(&mut self) {
        let mut all: Vec<&mut Session> = sessions_in_mut(&mut self.items).collect();
        all.extend(self.float.as_mut().map(|f| &mut f.session));
        session::stop_all(&mut all, STOP_GRACE * 2);
        for (_, path) in self.tmpfiles.drain(..) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Runs until quit: handles queued events (within a time budget), then
    /// redraws if visible state changed. There is no frame-rate cap; the host
    /// terminal coalesces frames to its display's refresh rate.
    /// Each frame is sent as one synchronized update, so terminals that
    /// support mode 2026 never show it half drawn.
    pub fn run<W: std::io::Write>(
        &mut self,
        terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<W>>,
        events: &Receiver<Event>,
    ) -> std::io::Result<()> {
        use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
        let mut cursor_style = vt100::CursorStyle::Default;
        while !self.quit {
            if let Some(text) = self.copied.take()
                && let Some(osc) = crate::clipboard::copy(&text)
            {
                // No clipboard command: ask the host terminal.
                use std::io::Write;
                terminal.backend_mut().write_all(&osc)?;
                terminal.backend_mut().flush()?;
            }
            if let Some(target) = self.opened.take()
                && let Err(e) = crate::clipboard::open(&target)
            {
                self.message = Some(format!("Cannot open {target}: {e}"));
                self.dirty = true;
            }
            // Don't draw while the active child is in the middle of a
            // synchronized frame.
            let now = Instant::now();
            let draw_at = self.dirty.then(|| self.focused_session().sync_deadline().unwrap_or(now));
            if draw_at.is_some_and(|t| t <= now) {
                let size = terminal.size()?;
                self.sync_size(Rect::new(0, 0, size.width, size.height));
                crossterm::queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
                terminal.draw(|frame| ui::draw(frame, self))?;
                let style = match self.mode {
                    Mode::Select { .. } => vt100::CursorStyle::SteadyBlock,
                    _ => self.focused_session().parser.screen().cursor_style(),
                };
                if style != cursor_style {
                    cursor_style = style;
                    crossterm::queue!(terminal.backend_mut(), ui::cursor_style(style))?;
                }
                crossterm::execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
                self.dirty = false;
            }
            let event = if let Some(t) = draw_at {
                events.recv_timeout(t.saturating_duration_since(Instant::now()))
            } else {
                events.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match event {
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let start = Instant::now();
            while !self.quit && start.elapsed() < EVENT_BUDGET {
                match events.try_recv() {
                    Ok(event) => self.handle(event),
                    Err(_) => break,
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_presses_along_the_cursor_line() {
        let mut parser = vt100::Parser::new(4.try_into().unwrap(), 10.try_into().unwrap(), 0);
        // A line the terminal wrapped, then the cursor after "klm".
        parser.process(b"abcdefghijklm");
        let screen = parser.screen();
        assert_eq!(arrow_presses(screen, (0, 2)), Ok(-11));
        assert_eq!(arrow_presses(screen, (1, 1)), Ok(-2));
        // Past the end of the text, it stops there.
        assert_eq!(arrow_presses(screen, (1, 8)), Ok(0));
        assert!(arrow_presses(screen, (2, 0)).is_err(), "not the cursor's line");
        // A wide character is one press.
        let mut parser = vt100::Parser::new(4.try_into().unwrap(), 10.try_into().unwrap(), 0);
        parser.process("a界b".as_bytes());
        assert_eq!(arrow_presses(parser.screen(), (0, 0)), Ok(-3));
        // Spaces typed at the end count; empty cells after them do not.
        parser.process(b"  \x1b[2D");
        assert_eq!(arrow_presses(parser.screen(), (0, 9)), Ok(2));
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    fn code(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn nav() -> KeyBinding {
        KeyBinding::parse("ctrl+space").unwrap()
    }
    fn toggle() -> KeyEvent {
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL)
    }
    /// Top-level sessions only.
    fn flat(running: &[bool]) -> Vec<NavRow> {
        running.iter().map(|&running| NavRow { kind: RowKind::Session, running, config: 0 }).collect()
    }
    fn run_rows(mode: &mut Mode, keys: &[KeyEvent], rows: &[NavRow]) -> Vec<Action> {
        keys.iter().map(|k| navigate(mode, k, &nav(), rows, 1)).collect()
    }
    fn run(mode: &mut Mode, keys: &[KeyEvent], running: &[bool]) -> Vec<Action> {
        run_rows(mode, keys, &flat(running))
    }
    fn selected(mode: &Mode) -> usize {
        match mode {
            Mode::Navigation { selected, .. } | Mode::Prompt { selected, .. } | Mode::Edit { selected, .. } => {
                *selected
            }
            _ => panic!("not navigating"),
        }
    }
    fn nav_mode(selected: usize) -> Mode {
        Mode::Navigation { selected, confirm: None }
    }

    #[test]
    fn terminal_mode_forwards_everything_but_toggle() {
        let mut mode = Mode::Terminal;
        let keys = [
            key('j'),
            key('q'),
            key('1'),
            code(KeyCode::Esc),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ];
        assert!(run(&mut mode, &keys, &[true; 3]).iter().all(|a| *a == Action::Forward));
        assert_eq!(mode, Mode::Terminal);
        assert_eq!(run(&mut mode, &[toggle()], &[true; 3]), [Action::None]);
        assert_eq!(mode, nav_mode(1));
        run(&mut mode, &[toggle()], &[true; 3]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn selection_moves_and_clamps() {
        let mut mode = nav_mode(1);
        let actions = run(&mut mode, &[key('j'), key('j'), code(KeyCode::Down)], &[true; 3]);
        assert!(actions.iter().all(|a| *a == Action::None));
        assert_eq!(selected(&mode), 2);
        run(&mut mode, &[key('k'), code(KeyCode::Up), key('k')], &[true; 3]);
        assert_eq!(selected(&mode), 0);
        assert_eq!(run(&mut mode, &[code(KeyCode::Enter)], &[true; 3]), [Action::Activate(0)]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn digits_activate_existing_sessions_only() {
        let mut mode = nav_mode(0);
        assert_eq!(run(&mut mode, &[key('5')], &[true; 3]), [Action::None]);
        assert_eq!(selected(&mode), 0);
        assert_eq!(run(&mut mode, &[key('3')], &[true; 3]), [Action::Activate(2)]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn escape_cancels_and_unknown_keys_do_nothing() {
        let mut mode = nav_mode(2);
        assert_eq!(run(&mut mode, &[key('g'), key('J')], &[true; 3]), [Action::None, Action::None]);
        assert_eq!(selected(&mode), 2);
        run(&mut mode, &[code(KeyCode::Esc)], &[true; 3]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn confirmations() {
        let running = [true, false];
        let mut mode = nav_mode(0);
        // Running session: x asks, n cancels, y confirms.
        assert_eq!(run(&mut mode, &[key('x')], &running), [Action::None]);
        assert_eq!(mode, Mode::Navigation { selected: 0, confirm: Some(Confirm::Close) });
        assert_eq!(run(&mut mode, &[key('j'), key('n')], &running), [Action::None, Action::None]);
        assert_eq!(mode, nav_mode(0));
        assert_eq!(run(&mut mode, &[key('r'), key('y')], &running), [Action::None, Action::Restart(0)]);
        assert_eq!(run(&mut mode, &[key('q'), code(KeyCode::Esc)], &running), [Action::None, Action::None]);
        assert_eq!(run(&mut mode, &[key('q'), key('y')], &running), [Action::None, Action::Quit]);
        // Exited session: no confirmation.
        let mut mode = nav_mode(1);
        assert_eq!(run(&mut mode, &[key('x')], &running), [Action::Close(1)]);
        assert_eq!(run(&mut mode, &[key('r')], &running), [Action::Restart(1)]);
        assert_eq!(run(&mut mode, &[key('q')], &[false, false]), [Action::Quit]);
        // A pending overwrite confirms into a forced save.
        let overwrite = Confirm::Overwrite { file: "a.json".into(), diff: Vec::new() };
        let mut mode = Mode::Navigation { selected: 0, confirm: Some(overwrite) };
        assert_eq!(run(&mut mode, &[key('y')], &running), [Action::Save { file: "a.json".into(), overwrite: true }]);
    }

    #[test]
    fn other_actions() {
        let mut mode = nav_mode(0);
        assert_eq!(run(&mut mode, &[key('b')], &[true]), [Action::ToggleSidebar]);
        assert!(matches!(mode, Mode::Navigation { .. }));
        assert_eq!(run(&mut mode, &[key('n')], &[true]), [Action::NewShell(0)]);
        assert_eq!(mode, Mode::Terminal);
        let ctrl_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL);
        let mut mode = nav_mode(0);
        assert_eq!(run(&mut mode, &[ctrl_j], &[true, true]), [Action::None]);
        assert_eq!(selected(&mode), 0);
    }

    #[test]
    fn clipboard_keys() {
        let mut mode = nav_mode(1);
        let keys = [key('d'), key('y'), key('p'), key('P')];
        let actions = run(&mut mode, &keys, &[true, true]);
        let expected = [
            Action::Cut(1),
            Action::Copy(1),
            Action::Paste { row: 1, after: true },
            Action::Paste { row: 1, after: false },
        ];
        assert_eq!(actions, expected);
        assert_eq!(mode, nav_mode(1), "clipboard keys stay in Navigation mode");
    }

    #[test]
    fn window_keys_are_not_navigation_keys() {
        // Save as, new configs, lazy and layout are in the windows.
        let mut mode = nav_mode(0);
        assert_eq!(run(&mut mode, &[key('s')], &[true]), [Action::SaveSelected]);
        let keys = [key('N'), key('a'), key('z'), key('L'), key('0'), key('m')];
        assert!(run(&mut mode, &keys, &[true]).iter().all(|a| *a == Action::None));
        assert_eq!(mode, nav_mode(0));
        // o opens the Run window.
        assert_eq!(run(&mut mode, &[key('o')], &[true]), [Action::OpenRun]);
    }

    #[test]
    fn diffs_show_changes_with_context() {
        let old = "{\n  a\n  b\n  c\n  d\n  e\n  f\n}";
        let new = "{\n  a\n  b\n  c\n  d\n  E\n  f\n}\nextra";
        let expected = ["…", "    c", "    d", "-   e", "+   E", "    f", "  }", "+ extra"];
        assert_eq!(diff_lines(old, new), expected);
        assert_eq!(diff_lines("", "x"), ["+ x"]);
        assert_eq!(diff_lines("x\ny", "y"), ["- x", "  y"]);
    }

    fn nav_row(kind: RowKind, running: bool, config: usize) -> NavRow {
        NavRow { kind, running, config }
    }

    #[test]
    fn folders_fold_and_unfold() {
        // Rows: session, folder (expanded) with two sessions, then a collapsed folder.
        let rows = [
            nav_row(RowKind::Session, true, 0),
            nav_row(RowKind::Folder { collapsed: false }, true, 0),
            nav_row(RowKind::Session, true, 0),
            nav_row(RowKind::Session, false, 0),
            nav_row(RowKind::Folder { collapsed: true }, false, 0),
        ];
        let mut mode = nav_mode(1);
        assert_eq!(run_rows(&mut mode, &[code(KeyCode::Enter)], &rows), [Action::SetCollapsed(1, true)]);
        assert_eq!(mode, nav_mode(1), "folding stays in Navigation mode");
        let mut mode = nav_mode(4);
        assert_eq!(run_rows(&mut mode, &[code(KeyCode::Enter)], &rows), [Action::SetCollapsed(4, false)]);
        // Restart does nothing on a folder; closing a running folder asks.
        let mut mode = nav_mode(1);
        assert_eq!(run_rows(&mut mode, &[key('r')], &rows), [Action::None]);
        assert_eq!(run_rows(&mut mode, &[key('x'), key('y')], &rows), [Action::None, Action::Close(1)]);
        assert_eq!(run_rows(&mut mode, &[key('n')], &rows), [Action::NewShell(1)]);
    }

    #[test]
    fn h_and_l_jump_between_configs() {
        // Config 0: two sessions; config 1: divider, folder, session; config 2: divider.
        let rows = [
            nav_row(RowKind::Session, false, 0),
            nav_row(RowKind::Session, false, 0),
            nav_row(RowKind::Config, false, 1),
            nav_row(RowKind::Folder { collapsed: false }, false, 1),
            nav_row(RowKind::Session, false, 1),
            nav_row(RowKind::Config, false, 2),
        ];
        let mut mode = nav_mode(1);
        let moves = [(key('l'), 2), (code(KeyCode::Right), 5), (key('l'), 5), (key('h'), 2), (key('h'), 0)];
        for (k, expected) in moves {
            run_rows(&mut mode, &[k], &rows);
            assert_eq!(selected(&mode), expected, "after {k:?}");
        }
        // h inside a config goes to its start first, then to the previous one.
        let mut mode = nav_mode(4);
        run_rows(&mut mode, &[code(KeyCode::Left)], &rows);
        assert_eq!(selected(&mode), 2);
        // Digits skip config dividers: 3 is the folder, 4 the session in it.
        let mut mode = nav_mode(0);
        assert_eq!(run_rows(&mut mode, &[key('3')], &rows), [Action::SetCollapsed(3, true)]);
        assert_eq!(run_rows(&mut mode, &[key('4')], &rows), [Action::Activate(4)]);
        // Enter and e on a divider open its window; c opens the config of any row.
        let mut mode = nav_mode(2);
        assert_eq!(run_rows(&mut mode, &[code(KeyCode::Enter), key('e')], &rows), [Action::Edit(2), Action::Edit(2)]);
        assert_eq!(run_rows(&mut nav_mode(4), &[key('c')], &rows), [Action::EditConfig(4)]);
    }

    fn prompt_mode(prompt: Prompt, text: &str) -> Mode {
        Mode::Prompt { selected: 0, prompt, text: text.into(), error: None }
    }

    #[test]
    fn new_config_prompt() {
        // The config window's New config button opens the prompt.
        let mut mode = prompt_mode(Prompt::NewConfig, "");
        run(&mut mode, &[key('a'), key('/'), code(KeyCode::Enter)], &[true]);
        assert!(matches!(&mode, Mode::Prompt { prompt: Prompt::NewConfig, error: Some(_), .. }), "{mode:?}");
        let actions = run(&mut mode, &[code(KeyCode::Backspace), code(KeyCode::Enter)], &[true]);
        assert_eq!(actions, [Action::None, Action::NewConfig("a".into())]);
    }

    #[test]
    fn folder_name_prompt() {
        let mut started = nav_mode(0);
        assert_eq!(run(&mut started, &[key('f')], &[true]), [Action::None]);
        assert_eq!(started, prompt_mode(Prompt::NewFolder, ""));
        let mut mode = prompt_mode(Prompt::NewFolder, "");
        let keys = [key('A'), key('p'), key('x'), code(KeyCode::Backspace), key('i'), key('j')];
        assert!(run(&mut mode, &keys, &[true]).iter().all(|a| *a == Action::None));
        assert_eq!(mode, prompt_mode(Prompt::NewFolder, "Apij"));
        assert_eq!(run(&mut mode, &[code(KeyCode::Enter)], &[true]), [Action::NewFolder("Apij".into())]);
        assert_eq!(mode, nav_mode(0));
        // Esc cancels back to Navigation mode; the navigation key leaves it.
        let mut mode = prompt_mode(Prompt::NewFolder, "");
        run(&mut mode, &[key('x'), code(KeyCode::Esc)], &[true]);
        assert_eq!(mode, nav_mode(0));
        let mut mode = prompt_mode(Prompt::NewFolder, "");
        run(&mut mode, &[toggle()], &[true]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn save_prompt_validates_the_file_name() {
        // Save as fills the prompt with the config's file.
        let mut mode = prompt_mode(Prompt::Save, "ide.json");
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        run(&mut mode, &[ctrl_u, key('a'), key('/'), key('b'), code(KeyCode::Enter)], &[true]);
        let Mode::Prompt { error: Some(_), .. } = &mode else { panic!("expected an error: {mode:?}") };
        run(&mut mode, &[code(KeyCode::Backspace), code(KeyCode::Backspace)], &[true]);
        let Mode::Prompt { error: None, .. } = &mode else { panic!("error not cleared: {mode:?}") };
        let actions = run(&mut mode, &[key('w'), code(KeyCode::Enter)], &[true]);
        assert_eq!(actions, [Action::None, Action::Save { file: "aw.json".into(), overwrite: false }]);
        assert_eq!(mode, nav_mode(0));
    }
}
