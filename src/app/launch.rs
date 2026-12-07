//! Popups and scripts: the Run window, the launch form, the float they can
//! run in, and the scripts folder they can run in instead.

use super::{App, Confirm, Item, Mode, PROMPT_MAX_CHARS, STOP_GRACE, edit_text};
use crate::config::{RunIn, Tab};
use crate::input::KeyBinding;
use crate::scripts::{self, Var};
use crate::session::{self, Session, Status};
use crate::ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::path::PathBuf;

/// The longest value that can be typed into a variable.
const VALUE_MAX_CHARS: usize = 256;

/// A popup or script running in a window over the tabs.
pub struct Float {
    pub session: Session,
    /// The id of the popup or script it runs (see `RunEntry::id`).
    pub id: String,
    /// Hidden by opening a tab; its process keeps running.
    pub hidden: bool,
}

/// A line of the Run window: a popup of one of the configs, or a script.
#[derive(Debug, Clone)]
pub struct RunEntry {
    /// `popup:<config file>:<name>` or `script:<file>`.
    pub id: String,
    pub name: String,
    pub key: Option<KeyBinding>,
    pub kind: EntryKind,
    pub description: String,
    pub vars: Vec<Var>,
    /// Where it runs unless chosen otherwise.
    pub run: RunIn,
    /// Why it cannot run.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    Popup { command: String, cwd: PathBuf },
    Script { file: String },
}

impl App {
    /// The float, unless it is hidden.
    pub fn float_shown(&self) -> Option<&Float> {
        self.float.as_ref().filter(|f| !f.hidden)
    }

    /// The session keys and pastes go to: the float when it is shown,
    /// otherwise the active tab.
    pub fn focused_session(&self) -> &Session {
        self.float_shown().map_or_else(|| self.active_session(), |f| &f.session)
    }

    /// Where the focused session's screen is drawn.
    pub(super) fn focus_area(&self) -> Rect {
        match self.float_shown() {
            Some(_) => ui::float_inner(self.float_outer(self.host)),
            None => self.areas(self.host).content,
        }
    }

    /// The float's box, border included, for a host terminal of this size:
    /// most of the screen, leaving the status line and a docked bar visible.
    pub fn float_outer(&self, area: Rect) -> Rect {
        let l = self.areas(area);
        let bounds = if self.layout().is_bar() && l.tabs.is_some() {
            l.content
        } else if l.status.height == 0 {
            area
        } else if l.status.y == area.y {
            Rect { y: area.y + 1, height: area.height - 1, ..area }
        } else {
            Rect { height: area.height - 1, ..area }
        };
        ui::float_rect(bounds)
    }

    /// Closes the float once its program has succeeded. A float that failed
    /// stays, so the error can be read.
    pub(super) fn settle_float(&mut self) {
        let done = Status::Exited("exit code 0".into());
        if self.float.as_ref().is_some_and(|f| f.session.status == done) {
            self.close_float();
        }
    }

    /// Stops the float's program, if it still runs, and removes the float.
    pub(super) fn close_float(&mut self) {
        if let Some(mut f) = self.float.take() {
            session::stop_all(&mut [&mut f.session], STOP_GRACE);
        }
        self.sweep_tmpfiles();
        self.dirty = true;
    }

    /// Removes the temporary files of sessions that are gone.
    pub(super) fn sweep_tmpfiles(&mut self) {
        let live: Vec<u64> = self.sessions().map(|s| s.id).chain(self.float.iter().map(|f| f.session.id)).collect();
        self.tmpfiles.retain(|(id, path)| {
            live.contains(id) || {
                let _ = std::fs::remove_file(path);
                false
            }
        });
    }

    /// Keys that concern the float or start a popup or script, ahead of the
    /// mode's own keys. Returns whether the key was used.
    pub(super) fn float_key(&mut self, key: &KeyEvent) -> bool {
        // A float whose program ended goes with any key.
        if self.mode == Mode::Terminal && self.float_shown().is_some_and(|f| !f.session.is_running()) {
            self.close_float();
            return true;
        }
        let typing = matches!(
            self.mode,
            Mode::Prompt { .. } | Mode::Edit { input: Some(_), .. } | Mode::Launch { input: Some(_), .. }
        ) || matches!(self.mode, Mode::Run { typing: true, .. });
        if typing || self.nav_key().matches(key) {
            return false;
        }
        let Some(entry) = self.run_entries().into_iter().find(|e| e.key.is_some_and(|k| k.matches(key))) else {
            return false;
        };
        self.launch_by_key(entry);
        true
    }

    /// Keys of Navigation mode that act on the float while it is shown: `x`
    /// closes it, `m` moves it into the scripts folder. `q` asks before
    /// quitting while its program runs, even when it is hidden.
    pub(super) fn float_nav_key(&mut self, key: &KeyEvent) -> bool {
        let Mode::Navigation { selected, confirm: None } = self.mode else { return false };
        let Some(f) = &self.float else { return false };
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return false;
        }
        let (shown, running) = (!f.hidden, f.session.is_running());
        match key.code {
            KeyCode::Char('x') if shown && running => {
                self.mode = Mode::Navigation { selected, confirm: Some(Confirm::CloseFloat) };
            }
            KeyCode::Char('x') if shown => self.close_float(),
            KeyCode::Char('m') if shown => self.move_float_to_folder(),
            KeyCode::Char('q') if running => self.mode = Mode::Navigation { selected, confirm: Some(Confirm::Quit) },
            _ => return false,
        }
        true
    }

    /// Turns the float into an ordinary terminal in the scripts folder,
    /// without stopping it.
    fn move_float_to_folder(&mut self) {
        let config = self.launch_config();
        let Some(f) = self.float.take() else { return };
        let mut session = f.session;
        session.tab.lazy = true;
        let id = session.id;
        self.place_in_scripts_folder(session, config);
        self.activate(id);
        self.mode = Mode::Terminal;
        self.dirty = true;
    }

    /// Reads `.ide/scripts` again. A script's key that is already taken (by
    /// ide, a popup or an earlier script) is reported as its problem.
    pub fn refresh_scripts(&mut self) {
        let mut scripts = scripts::discover(&self.root);
        let main = self.main_config();
        let mut taken: Vec<(KeyBinding, String)> = vec![
            (main.navigation_key, "the navigation key".into()),
            (main.select_key, "the select key".into()),
            (main.click_key, "the click key".into()),
        ];
        taken.extend(self.popup_keys());
        for s in &mut scripts {
            let Some(key) = s.header.key.filter(|_| s.problem.is_none()) else { continue };
            match taken.iter().find(|(k, _)| *k == key) {
                Some((_, owner)) => s.problem = Some(format!("its key {key} is already {owner}")),
                None => taken.push((key, format!("script {:?}", s.file))),
            }
        }
        self.scripts = scripts;
    }

    fn popup_keys(&self) -> Vec<(KeyBinding, String)> {
        let configs = self.items.iter().filter_map(|i| match i {
            Item::Config(c) => Some(c),
            _ => None,
        });
        configs.flat_map(|c| &c.popups).filter_map(|p| Some((p.key?, format!("popup {:?}", p.name)))).collect()
    }

    /// The keys of popups and scripts, with whose they are.
    pub(super) fn run_keys(&self) -> Vec<(KeyBinding, String)> {
        let mut keys = self.popup_keys();
        let scripts = self.scripts.iter().filter(|s| s.problem.is_none());
        keys.extend(scripts.filter_map(|s| Some((s.header.key?, format!("script {:?}", s.file)))));
        keys
    }

    /// Everything the Run window lists: the popups of each config, then the
    /// scripts.
    pub fn run_entries(&self) -> Vec<RunEntry> {
        let mut entries = Vec::new();
        for item in &self.items {
            let Item::Config(c) = item else { continue };
            entries.extend(c.popups.iter().map(|p| RunEntry {
                id: format!("popup:{}:{}", c.file, p.name),
                name: p.name.clone(),
                key: p.key,
                kind: EntryKind::Popup { command: p.command.clone(), cwd: p.cwd.clone() },
                description: String::new(),
                vars: Vec::new(),
                run: p.run,
                problem: None,
            }));
        }
        entries.extend(self.scripts.iter().map(|s| RunEntry {
            id: format!("script:{}", s.file),
            name: s.name().to_string(),
            key: s.header.key,
            kind: EntryKind::Script { file: s.file.clone() },
            description: s.header.description.clone(),
            vars: s.header.vars.clone(),
            run: s.header.run.unwrap_or(RunIn::Folder),
            problem: s.problem.clone(),
        }));
        entries
    }

    /// The entries whose name contains `filter`, ignoring case.
    pub fn run_list(&self, filter: &str) -> Vec<RunEntry> {
        let filter = filter.to_lowercase();
        self.run_entries().into_iter().filter(|e| e.name.to_lowercase().contains(&filter)).collect()
    }

    pub(super) fn open_run(&mut self) {
        self.refresh_scripts();
        let selected = self.selected_row();
        self.mode = Mode::Run { selected, cursor: 0, filter: String::new(), typing: false };
    }

    /// Keys in the Run window and the launch form.
    pub(super) fn run_window_key(&mut self, key: &KeyEvent) {
        if self.nav_key().matches(key) {
            self.mode = Mode::Terminal;
            return;
        }
        let Mode::Run { selected, mut cursor, mut filter, mut typing } = self.mode.clone() else {
            self.launch_key(key);
            return;
        };
        let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Down => cursor += 1,
            KeyCode::Char('j') if plain && !typing => cursor += 1,
            KeyCode::Char('n') if ctrl => cursor += 1,
            KeyCode::Up => cursor = cursor.saturating_sub(1),
            KeyCode::Char('k') if plain && !typing => cursor = cursor.saturating_sub(1),
            KeyCode::Char('p') if ctrl => cursor = cursor.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(entry) = self.run_list(&filter).into_iter().nth(cursor) {
                    self.choose(selected, entry);
                }
                return;
            }
            KeyCode::Char('/') if !typing => typing = true,
            KeyCode::Esc if typing || !filter.is_empty() => {
                filter.clear();
                typing = false;
                cursor = 0;
            }
            KeyCode::Esc | KeyCode::Char('q') if !typing => {
                self.mode = Mode::Navigation { selected, confirm: None };
                return;
            }
            _ if typing => {
                if edit_text(&mut filter, key, PROMPT_MAX_CHARS) {
                    cursor = 0;
                }
            }
            _ => {}
        }
        cursor = cursor.min(self.run_list(&filter).len().saturating_sub(1));
        self.mode = Mode::Run { selected, cursor, filter, typing };
    }

    /// Enter on a line of the Run window: show its float if it is open,
    /// otherwise open the launch form.
    fn choose(&mut self, selected: usize, entry: RunEntry) {
        if let Some(problem) = &entry.problem {
            self.message = Some(format!("{} can't run: {problem}", entry.name));
            return;
        }
        if self.show_float(&entry.id) {
            return;
        }
        let (values, run) = self.initial_values(&entry);
        let values = values.into_iter().map(Option::unwrap_or_default).collect();
        self.mode = Mode::Launch { selected, id: entry.id, field: 0, values, run, input: None };
    }

    /// Shows the float if it runs the entry `id`.
    fn show_float(&mut self, id: &str) -> bool {
        match &mut self.float {
            Some(f) if f.id == id && f.session.is_running() => {
                f.hidden = false;
                self.mode = Mode::Terminal;
                self.dirty = true;
                true
            }
            _ => false,
        }
    }

    /// The values an entry starts with, and where it runs: as it last ran,
    /// or else the defaults. `None` for a variable with no default.
    fn initial_values(&self, entry: &RunEntry) -> (Vec<Option<String>>, RunIn) {
        match self.remembered.get(&entry.id) {
            Some((values, run)) if values.len() == entry.vars.len() => {
                (values.iter().cloned().map(Some).collect(), *run)
            }
            other => (entry.vars.iter().map(Var::initial).collect(), other.map_or(entry.run, |(_, run)| *run)),
        }
    }

    /// A popup's or script's key: runs it as it last ran (or with its
    /// defaults), unless a variable has no value yet, which opens the form.
    fn launch_by_key(&mut self, entry: RunEntry) {
        if let Some(problem) = &entry.problem {
            self.message = Some(format!("{} can't run: {problem}", entry.name));
            return;
        }
        if self.show_float(&entry.id) {
            return;
        }
        let (values, run) = self.initial_values(&entry);
        if values.iter().any(Option::is_none) {
            let selected = self.current_row();
            let values = values.into_iter().map(Option::unwrap_or_default).collect();
            self.mode = Mode::Launch { selected, id: entry.id, field: 0, values, run, input: None };
            return;
        }
        self.start_launch(&entry, values.into_iter().flatten().collect(), run);
    }

    /// Keys in the launch form: the variables, Run in, and the Run button.
    fn launch_key(&mut self, key: &KeyEvent) {
        let Mode::Launch { selected, id, field, mut values, mut run, input } = self.mode.clone() else { return };
        let Some(entry) = self.run_entries().into_iter().find(|e| e.id == id) else {
            self.mode = Mode::Navigation { selected, confirm: None };
            return;
        };
        let vars = entry.vars.len();
        let last = vars + 1;
        let mut field = field.min(last);
        let mut input = input;
        match input.take() {
            Some(mut text) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => values[field] = text,
                _ => {
                    edit_text(&mut text, key, VALUE_MAX_CHARS);
                    input = Some(text);
                }
            },
            None if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
            None => match key.code {
                KeyCode::Char('j') | KeyCode::Down => field = (field + 1).min(last),
                KeyCode::Char('k') | KeyCode::Up => field = field.saturating_sub(1),
                KeyCode::Char('r') => return self.start_launch(&entry, values, run),
                KeyCode::Enter | KeyCode::Char(' ') if field < vars => match entry.vars[field].next(&values[field]) {
                    Some(value) => values[field] = value,
                    None => input = Some(values[field].clone()),
                },
                KeyCode::Enter | KeyCode::Char(' ') if field == vars => run = run.next(),
                KeyCode::Enter | KeyCode::Char(' ') => return self.start_launch(&entry, values, run),
                KeyCode::Esc | KeyCode::Char('q') => {
                    let cursor = self.run_list("").iter().position(|e| e.id == id).unwrap_or(0);
                    self.mode = Mode::Run { selected, cursor, filter: String::new(), typing: false };
                    return;
                }
                _ => {}
            },
        }
        self.mode = Mode::Launch { selected, id, field, values, run, input };
    }

    /// The row a launch is made from: the selected one while navigating,
    /// otherwise the active session's.
    fn current_row(&self) -> usize {
        match self.mode.underlying() {
            Mode::Terminal => self.active_row(&self.rows()),
            _ => self.selected_row(),
        }
    }

    /// The configuration (header index) a run's terminal goes into.
    fn launch_config(&self) -> usize {
        self.rows().get(self.current_row()).map_or(0, |r| self.config_start(r.item()))
    }

    /// The scripts folder a run would go into now; empty for none.
    pub fn scripts_folder(&self) -> &str {
        match &self.items[self.launch_config()] {
            Item::Config(c) => &c.scripts_folder,
            _ => "",
        }
    }

    /// The command an entry would run with these values, as shown in the
    /// form (`{tmpfile}` stays as it is).
    pub fn preview_command(&self, entry: &RunEntry, values: &[String]) -> String {
        match &entry.kind {
            EntryKind::Popup { command, .. } => command.clone(),
            EntryKind::Script { file } => {
                let pairs: Vec<(&str, &str)> =
                    entry.vars.iter().zip(values).map(|(v, x)| (v.name.as_str(), x.as_str())).collect();
                scripts::command(file, &pairs)
            }
        }
    }

    /// Runs a popup or script in a float or in the scripts folder, and
    /// remembers how.
    fn start_launch(&mut self, entry: &RunEntry, values: Vec<String>, run: RunIn) {
        self.remembered.insert(entry.id.clone(), (values.clone(), run));
        let config = self.launch_config();
        let selected = self.current_row();
        if run == RunIn::Float
            && let Some(f) = &mut self.float
        {
            if f.session.is_running() {
                f.hidden = false;
                self.dirty = true;
                if f.id == entry.id {
                    self.mode = Mode::Terminal;
                    return;
                }
                let name = f.session.tab.name.clone();
                self.mode = Mode::Navigation { selected, confirm: None };
                self.message = Some(format!("{name:?} is still open: x closes it, Esc goes back to it"));
                return;
            }
            self.close_float();
        }
        let (command, cwd, tmpfile) = match &entry.kind {
            EntryKind::Script { .. } => (self.preview_command(entry, &values), self.root.clone(), None),
            EntryKind::Popup { command, cwd } if command.contains("{tmpfile}") => match self.temp_file() {
                Ok(path) => {
                    let quoted = scripts::shell_quote(&path.to_string_lossy());
                    (command.replace("{tmpfile}", &quoted), cwd.clone(), Some(path))
                }
                Err(e) => {
                    self.message = Some(e);
                    return;
                }
            },
            EntryKind::Popup { command, cwd } => (command.clone(), cwd.clone(), None),
        };
        let tab = Tab { name: entry.name.clone(), command: Some(command), cwd, lazy: run == RunIn::Folder };
        let session = match run {
            RunIn::Float => {
                self.next_id += 1;
                let size = ui::pty_size(ui::float_inner(self.float_outer(self.host)));
                let session = Session::new(self.next_id, tab, size, &self.events);
                let id = session.id;
                self.float = Some(Float { session, id: entry.id.clone(), hidden: false });
                id
            }
            RunIn::Folder => {
                // Lazy, so a saved run waits to be opened next time; this
                // time it starts at once.
                let mut session = self.spawn(tab);
                session.start(self.content_size, &self.events);
                let id = session.id;
                self.place_in_scripts_folder(session, config);
                self.activate(id);
                if let Some(f) = &mut self.float {
                    f.hidden = true;
                }
                id
            }
        };
        self.tmpfiles.extend(tmpfile.map(|path| (session, path)));
        self.mode = Mode::Terminal;
        self.dirty = true;
    }

    /// A new empty file for `{tmpfile}`, readable only by the user.
    fn temp_file(&mut self) -> Result<PathBuf, String> {
        use std::os::unix::fs::OpenOptionsExt;
        self.next_id += 1;
        let path = std::env::temp_dir().join(format!("ide-{}-{}.txt", std::process::id(), self.next_id));
        std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("Cannot create a temporary file: {e}"))?;
        Ok(path)
    }

    /// Adds a session to the configuration's scripts folder, creating the
    /// folder at the end of the configuration if it is not there, or at the
    /// end of the configuration itself when it has no scripts folder.
    fn place_in_scripts_folder(&mut self, session: Session, config: usize) {
        let Item::Config(header) = &self.items[config] else { return };
        let name = header.scripts_folder.clone();
        let end = self.config_end(config);
        if name.is_empty() {
            self.items.insert(end, Item::Session(session));
            return;
        }
        let found = (config + 1..end).find(|&i| matches!(&self.items[i], Item::Folder(f) if f.name == name));
        let i = found.unwrap_or_else(|| self.new_folder(name, config));
        if let Item::Folder(f) = &mut self.items[i] {
            f.collapsed = false;
            f.sessions.push(session);
        }
    }
}
