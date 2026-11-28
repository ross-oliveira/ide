//! Application state, navigation, session lifecycle and the main loop.

use crate::config::{Config, Tab};
use crate::input::{self, KeyBinding};
use crate::session::{self, Session};
use crate::ui;
use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Terminal,
    Navigation { selected: usize, confirm: Option<Confirm> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Close,
    Restart,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Forward,
    Activate(usize),
    NewShell,
    Close(usize),
    Restart(usize),
    ToggleSidebar,
    Quit,
}

/// Applies a key press to the mode. `running[i]` tells whether session `i`
/// is running (used to decide whether confirmation is needed).
pub fn navigate(mode: &mut Mode, key: &KeyEvent, nav_key: &KeyBinding, running: &[bool], active: usize) -> Action {
    let Mode::Navigation { selected, confirm } = mode else {
        if nav_key.matches(key) {
            *mode = Mode::Navigation { selected: active, confirm: None };
            return Action::None;
        }
        return Action::Forward;
    };
    let sel = *selected;

    if nav_key.matches(key) {
        *mode = Mode::Terminal;
        return Action::None;
    }
    if let Some(pending) = *confirm {
        match key.code {
            KeyCode::Char('y') => {
                *confirm = None;
                return match pending {
                    Confirm::Close => Action::Close(sel),
                    Confirm::Restart => Action::Restart(sel),
                    Confirm::Quit => Action::Quit,
                };
            }
            KeyCode::Char('n') | KeyCode::Esc => *confirm = None,
            _ => {}
        }
        return Action::None;
    }
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return Action::None;
    }
    let ask = |c, action| if running.get(sel) == Some(&true) { (Some(c), Action::None) } else { (None, action) };
    let (new_confirm, action) = match key.code {
        KeyCode::Char('j') | KeyCode::Down => {
            *selected = (sel + 1).min(running.len().saturating_sub(1));
            (None, Action::None)
        }
        KeyCode::Char('k') | KeyCode::Up => {
            *selected = sel.saturating_sub(1);
            (None, Action::None)
        }
        KeyCode::Enter => (None, Action::Activate(sel)),
        KeyCode::Char(c @ '1'..='9') => {
            let i = c as usize - '1' as usize;
            (None, if i < running.len() { Action::Activate(i) } else { Action::None })
        }
        KeyCode::Char('n') => (None, Action::NewShell),
        KeyCode::Char('x') => ask(Confirm::Close, Action::Close(sel)),
        KeyCode::Char('r') => ask(Confirm::Restart, Action::Restart(sel)),
        KeyCode::Char('b') => (None, Action::ToggleSidebar),
        KeyCode::Char('q') if running.contains(&true) => (Some(Confirm::Quit), Action::None),
        KeyCode::Char('q') => (None, Action::Quit),
        KeyCode::Esc => {
            *mode = Mode::Terminal;
            return Action::None;
        }
        _ => (None, Action::None),
    };
    *confirm = new_confirm;
    if matches!(action, Action::Activate(_) | Action::NewShell) {
        *mode = Mode::Terminal;
    }
    action
}

pub struct App {
    pub sessions: Vec<Session>,
    pub active: usize,
    pub mode: Mode,
    pub sidebar_visible: bool,
    pub nav_key: KeyBinding,
    pub project: String,
    pub quit: bool,
    pub dirty: bool,
    root: PathBuf,
    /// Rows x columns of the content area, used for new and resized sessions.
    content_size: (u16, u16),
    events: SyncSender<Event>,
    next_id: u64,
}

const STOP_GRACE: Duration = Duration::from_millis(500);
const FRAME: Duration = Duration::from_millis(16);
/// Maximum time spent handling queued events before drawing again.
const EVENT_BUDGET: Duration = Duration::from_millis(8);

impl App {
    /// Creates the app and starts all configured sessions. `host` is the
    /// host terminal size in columns x rows.
    pub fn new(config: Config, root: PathBuf, host: (u16, u16), events: SyncSender<Event>) -> App {
        let project = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into());
        let area = Rect::new(0, 0, host.0, host.1);
        let mut app = App {
            sessions: Vec::new(),
            active: 0,
            mode: Mode::Terminal,
            sidebar_visible: config.sidebar_visible,
            nav_key: config.navigation_key,
            project,
            quit: false,
            dirty: true,
            root,
            content_size: ui::pty_size(ui::layout(area, config.sidebar_visible).content),
            events,
            next_id: 0,
        };
        for tab in config.tabs {
            app.add_session(tab);
        }
        app
    }

    fn add_session(&mut self, tab: Tab) {
        self.next_id += 1;
        let session = Session::new(self.next_id, tab, self.content_size, &self.events);
        self.sessions.push(session);
    }

    fn new_shell(&mut self) {
        let name = (1..)
            .map(|n| if n == 1 { "Shell".to_string() } else { format!("Shell {n}") })
            .find(|name| self.sessions.iter().all(|s| &s.tab.name != name))
            .expect("unbounded range");
        self.add_session(Tab { name, command: None, cwd: self.root.clone() });
    }

    pub fn active_session(&self) -> &Session {
        &self.sessions[self.active]
    }

    /// Resizes the active session to the content area of a host terminal of
    /// the given size. Hidden sessions are resized when they are activated.
    pub fn sync_size(&mut self, area: Rect) {
        self.content_size = ui::pty_size(ui::layout(area, self.sidebar_visible).content);
        let (rows, cols) = self.content_size;
        self.sessions[self.active].resize(rows, cols);
    }

    pub fn handle(&mut self, event: Event) {
        match event {
            Event::Term(TermEvent::Key(key)) if key.kind != KeyEventKind::Release => self.handle_key(&key),
            Event::Term(TermEvent::Paste(text)) => {
                // Pastes go to the child only; they never trigger navigation.
                if self.mode == Mode::Terminal {
                    let session = self.active_session();
                    session.write(input::encode_paste(&text, session.parser.screen().bracketed_paste()));
                }
            }
            Event::Term(TermEvent::Resize(..)) => self.dirty = true,
            Event::Term(_) => {}
            Event::Output { id, generation, bytes } => {
                if let Some(i) = self.find(id, generation) {
                    self.sessions[i].process_output(&bytes);
                    self.dirty |= i == self.active;
                }
            }
            Event::Eof { id, generation } => {
                if let Some(i) = self.find(id, generation) {
                    self.dirty |= self.sessions[i].poll_exit();
                }
            }
            Event::Signal(libc::SIGCHLD) => {
                for s in &mut self.sessions {
                    self.dirty |= s.poll_exit();
                }
            }
            Event::Signal(_) => self.quit = true,
        }
    }

    /// Index of the session with this id, if `generation` is still current.
    fn find(&self, id: u64, generation: u64) -> Option<usize> {
        self.sessions.iter().position(|s| s.id == id && s.generation == generation)
    }

    fn handle_key(&mut self, key: &KeyEvent) {
        let running: Vec<bool> = self.sessions.iter().map(Session::is_running).collect();
        let before = self.mode;
        let action = navigate(&mut self.mode, key, &self.nav_key, &running, self.active);
        self.dirty |= self.mode != before;
        if action != Action::None && action != Action::Forward {
            self.dirty = true;
        }
        match action {
            Action::None => {}
            Action::Forward => {
                let session = self.active_session();
                let bytes = input::encode_key(key, session.parser.screen().application_cursor());
                if !bytes.is_empty() {
                    session.write(bytes);
                }
            }
            Action::Activate(i) => self.active = i,
            Action::NewShell => {
                self.new_shell();
                self.active = self.sessions.len() - 1;
            }
            Action::Close(i) => self.close(i),
            Action::Restart(i) => {
                session::stop_all(std::slice::from_mut(&mut self.sessions[i]), STOP_GRACE);
                self.sessions[i].start(self.content_size, &self.events);
            }
            Action::ToggleSidebar => self.sidebar_visible = !self.sidebar_visible,
            Action::Quit => self.quit = true,
        }
    }

    fn close(&mut self, i: usize) {
        session::stop_all(std::slice::from_mut(&mut self.sessions[i]), STOP_GRACE);
        self.sessions.remove(i);
        if self.sessions.is_empty() {
            self.new_shell();
        }
        let last = self.sessions.len() - 1;
        if i < self.active || self.active > last {
            self.active = self.active.saturating_sub(1).min(last);
        }
        if let Mode::Navigation { selected, .. } = &mut self.mode {
            *selected = (*selected).min(last);
        }
    }

    pub fn shutdown(&mut self) {
        session::stop_all(&mut self.sessions, STOP_GRACE * 2);
    }

    /// Runs until quit: handles events within a time budget per iteration and
    /// redraws at most once per frame, only when visible state changed.
    /// Each frame is sent as one synchronized update, so terminals that
    /// support mode 2026 never show it half drawn.
    pub fn run<W: std::io::Write>(
        &mut self,
        terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<W>>,
        events: &Receiver<Event>,
    ) -> std::io::Result<()> {
        use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
        let mut last_draw = Instant::now() - FRAME;
        let mut cursor_style = vt100::CursorStyle::Default;
        while !self.quit {
            // Draw at most once per frame, and not while the active child is
            // in the middle of a synchronized frame.
            let draw_at = self.dirty.then(|| {
                let frame_due = last_draw + FRAME;
                self.active_session().sync_deadline().map_or(frame_due, |d| d.max(frame_due))
            });
            if draw_at.is_some_and(|t| t <= Instant::now()) {
                let size = terminal.size()?;
                self.sync_size(Rect::new(0, 0, size.width, size.height));
                crossterm::queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
                terminal.draw(|frame| ui::draw(frame, self))?;
                let style = self.active_session().parser.screen().cursor_style();
                if style != cursor_style {
                    cursor_style = style;
                    crossterm::queue!(terminal.backend_mut(), ui::cursor_style(style))?;
                }
                crossterm::execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
                last_draw = Instant::now();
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
    fn run(mode: &mut Mode, keys: &[KeyEvent], running: &[bool]) -> Vec<Action> {
        keys.iter().map(|k| navigate(mode, k, &nav(), running, 1)).collect()
    }
    fn selected(mode: &Mode) -> usize {
        match mode {
            Mode::Navigation { selected, .. } => *selected,
            Mode::Terminal => panic!("not navigating"),
        }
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
        assert_eq!(mode, Mode::Navigation { selected: 1, confirm: None });
        run(&mut mode, &[toggle()], &[true; 3]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn selection_moves_and_clamps() {
        let mut mode = Mode::Navigation { selected: 1, confirm: None };
        let actions = run(&mut mode, &[key('j'), key('j'), code(KeyCode::Down)], &[true; 3]);
        assert!(actions.iter().all(|a| *a == Action::None));
        assert_eq!(selected(&mode), 2);
        run(&mut mode, &[key('k'), code(KeyCode::Up), key('k')], &[true; 3]);
        assert_eq!(selected(&mode), 0);
        assert_eq!(run(&mut mode, &[code(KeyCode::Enter)], &[true; 3]), [Action::Activate(0)]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn digits_activate_existing_tabs_only() {
        let mut mode = Mode::Navigation { selected: 0, confirm: None };
        assert_eq!(run(&mut mode, &[key('5')], &[true; 3]), [Action::None]);
        assert_eq!(selected(&mode), 0);
        assert_eq!(run(&mut mode, &[key('3')], &[true; 3]), [Action::Activate(2)]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn escape_cancels_and_unknown_keys_do_nothing() {
        let mut mode = Mode::Navigation { selected: 2, confirm: None };
        assert_eq!(run(&mut mode, &[key('z'), key('J')], &[true; 3]), [Action::None, Action::None]);
        assert_eq!(selected(&mode), 2);
        run(&mut mode, &[code(KeyCode::Esc)], &[true; 3]);
        assert_eq!(mode, Mode::Terminal);
    }

    #[test]
    fn confirmations() {
        let running = [true, false];
        let mut mode = Mode::Navigation { selected: 0, confirm: None };
        // Running session: x asks, n cancels, y confirms.
        assert_eq!(run(&mut mode, &[key('x')], &running), [Action::None]);
        assert_eq!(mode, Mode::Navigation { selected: 0, confirm: Some(Confirm::Close) });
        assert_eq!(run(&mut mode, &[key('j'), key('n')], &running), [Action::None, Action::None]);
        assert_eq!(mode, Mode::Navigation { selected: 0, confirm: None });
        assert_eq!(run(&mut mode, &[key('r'), key('y')], &running), [Action::None, Action::Restart(0)]);
        assert_eq!(run(&mut mode, &[key('q'), code(KeyCode::Esc)], &running), [Action::None, Action::None]);
        assert_eq!(run(&mut mode, &[key('q'), key('y')], &running), [Action::None, Action::Quit]);
        // Exited session: no confirmation.
        let mut mode = Mode::Navigation { selected: 1, confirm: None };
        assert_eq!(run(&mut mode, &[key('x')], &running), [Action::Close(1)]);
        assert_eq!(run(&mut mode, &[key('r')], &running), [Action::Restart(1)]);
        assert_eq!(run(&mut mode, &[key('q')], &[false, false]), [Action::Quit]);
    }

    #[test]
    fn other_actions() {
        let mut mode = Mode::Navigation { selected: 0, confirm: None };
        assert_eq!(run(&mut mode, &[key('b')], &[true]), [Action::ToggleSidebar]);
        assert!(matches!(mode, Mode::Navigation { .. }));
        assert_eq!(run(&mut mode, &[key('n')], &[true]), [Action::NewShell]);
        assert_eq!(mode, Mode::Terminal);
        let ctrl_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL);
        let mut mode = Mode::Navigation { selected: 0, confirm: None };
        assert_eq!(run(&mut mode, &[ctrl_j], &[true, true]), [Action::None]);
        assert_eq!(selected(&mode), 0);
    }
}
