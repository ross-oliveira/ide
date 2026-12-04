//! A session is one tab: a child process on its own pseudoterminal plus the
//! parsed screen state of its output.

use crate::app::Event;
use crate::config::Tab;
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroU16;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Advertised to children. vt100 implements the common xterm subset
/// (256/true colour, alternate screen, cursor keys, bracketed paste).
pub const TERM: &str = "xterm-256color";

const SYNC_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// A lazy session that has not been opened yet.
    Pending,
    Running,
    Exited(String),
    Failed(String),
}

pub struct Session {
    pub id: u64,
    /// Incremented on every (re)start; output events carry it so that late
    /// bytes from a previous process are ignored.
    pub generation: u64,
    pub tab: Tab,
    pub parser: vt100::Parser<Responder>,
    pub status: Status,
    process: Option<Process>,
    /// When the child began its current synchronized frame, if it is in one.
    sync_since: Option<Instant>,
}

struct Process {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    pid: Option<i32>,
    input: mpsc::Sender<Vec<u8>>,
    reaped: bool,
}

/// A hyperlink (OSC 8) the child printed: `url` covers the screen from
/// `start` to `end` (exclusive), rows and columns, where `text` was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hyperlink {
    pub url: String,
    pub start: (u16, u16),
    pub end: (u16, u16),
    pub text: String,
    /// Printed on the alternate screen.
    pub alternate: bool,
}

/// Hyperlinks kept per session; the oldest go first.
const MAX_HYPERLINKS: usize = 500;

/// Answers the terminal queries vt100 leaves unhandled, and keeps track of
/// hyperlinks, which vt100 does not. Replies are written back to the child.
#[derive(Default)]
pub struct Responder {
    replies: Vec<u8>,
    /// Synchronized output (DEC mode 2026): the child is in the middle of a
    /// frame and the screen should not be shown until it ends the frame.
    synchronized: bool,
    hyperlinks: Vec<Hyperlink>,
    /// The hyperlink being printed: its URL, start and screen.
    open: Option<(String, (u16, u16), bool)>,
}

impl Responder {
    /// The hyperlinks still on the screen: those whose text was not
    /// overwritten since, scrolled away or on the other screen.
    pub fn hyperlinks(&self, screen: &vt100::Screen) -> Vec<Hyperlink> {
        let alternate = screen.alternate_screen();
        self.hyperlinks
            .iter()
            .filter(|l| {
                l.alternate == alternate && screen.contents_between(l.start.0, l.start.1, l.end.0, l.end.1) == l.text
            })
            .cloned()
            .collect()
    }
}

impl vt100::Callbacks for Responder {
    /// OSC 8: `ESC ] 8 ; params ; url ST` starts a hyperlink, an empty URL
    /// ends it.
    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        let [b"8", _, url @ ..] = params else { return };
        // The URL itself may contain semicolons.
        let url = String::from_utf8_lossy(&url.join(&b';')).into_owned();
        let here = screen.cursor_position();
        if let Some((url, start, alternate)) = self.open.take()
            && alternate == screen.alternate_screen()
            && start < here
        {
            let text = screen.contents_between(start.0, start.1, here.0, here.1);
            if !text.trim().is_empty() {
                // A program that redraws keeps printing the same links.
                self.hyperlinks.retain(|l| !(l.start == start && l.alternate == alternate));
                if self.hyperlinks.len() >= MAX_HYPERLINKS {
                    self.hyperlinks.remove(0);
                }
                self.hyperlinks.push(Hyperlink { url, start, end: here, text, alternate });
            }
        }
        if !url.is_empty() {
            self.open = Some((url, here, screen.alternate_screen()));
        }
    }

    /// The top row left the screen: everything moves up one row.
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate: bool) {
        self.hyperlinks.retain_mut(|l| {
            if l.alternate != alternate {
                return true;
            }
            if l.start.0 == 0 {
                return false;
            }
            l.start.0 -= 1;
            l.end.0 -= 1;
            true
        });
        if let Some((_, start, alt)) = &mut self.open
            && *alt == alternate
        {
            *start = if start.0 == 0 { (0, 0) } else { (start.0 - 1, start.1) };
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let p0 = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, p0) {
            (Some(b'?'), 'h' | 'l', _) if params.contains(&&[2026][..]) => self.synchronized = c == 'h',
            // DECRQM for mode 2026, which is how programs detect support:
            // 1 = set, 2 = reset.
            (Some(b'?'), 'p', 2026) if i2 == Some(b'$') => {
                let state = if self.synchronized { 1 } else { 2 };
                self.replies.extend(format!("\x1b[?2026;{state}$y").bytes());
            }
            // Device status report: "OK".
            (None, 'n', 5) => self.replies.extend_from_slice(b"\x1b[0n"),
            // Cursor position report.
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                self.replies.extend(format!("\x1b[{};{}R", row + 1, col + 1).bytes());
            }
            // Primary / secondary device attributes: a plain VT100-class
            // terminal, so children do not assume extended protocols.
            (None, 'c', 0) => self.replies.extend_from_slice(b"\x1b[?1;2c"),
            (Some(b'>'), 'c', 0) => self.replies.extend_from_slice(b"\x1b[>0;0;0c"),
            _ => {}
        }
    }
}

impl Session {
    /// The hyperlinks (OSC 8) on the screen now.
    pub fn hyperlinks(&self) -> Vec<Hyperlink> {
        self.parser.callbacks().hyperlinks(self.parser.screen())
    }

    /// Creates the session and, unless it is lazy, starts its process.
    /// Spawn failures are shown inside the session instead of being returned.
    pub fn new(id: u64, tab: Tab, size: (u16, u16), events: &mpsc::SyncSender<Event>) -> Session {
        let mut session = Session {
            id,
            generation: 0,
            tab,
            parser: vt100::Parser::new_with_callbacks(non_zero(size.0), non_zero(size.1), 0, Responder::default()),
            status: Status::Pending,
            process: None,
            sync_since: None,
        };
        if !session.tab.lazy {
            session.start(size, events);
        }
        session
    }

    /// Starts a fresh process, PTY and screen. Any previous process must have
    /// been stopped.
    pub fn start(&mut self, (rows, cols): (u16, u16), events: &mpsc::SyncSender<Event>) {
        self.generation += 1;
        self.parser = vt100::Parser::new_with_callbacks(non_zero(rows), non_zero(cols), 0, Responder::default());
        self.sync_since = None;
        match self.launch(rows, cols, events.clone()) {
            Ok(process) => {
                self.process = Some(process);
                self.status = Status::Running;
            }
            Err(e) => {
                self.process = None;
                self.parser.process(format!("\x1b[31mide: {e}\x1b[0m\r\n").as_bytes());
                self.status = Status::Failed(e);
            }
        }
    }

    fn launch(&self, rows: u16, cols: u16, events: mpsc::SyncSender<Event>) -> Result<Process, String> {
        // portable-pty silently falls back to $HOME for a missing directory.
        if !self.tab.cwd.is_dir() {
            return Err(format!("working directory {} does not exist", self.tab.cwd.display()));
        }
        let pty = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("cannot open pseudoterminal: {e}"))?;
        let shell = user_shell();
        let mut cmd = CommandBuilder::new(&shell);
        if let Some(command) = &self.tab.command {
            cmd.args(["-c", command]);
        }
        cmd.cwd(&self.tab.cwd);
        cmd.env("TERM", TERM);
        let child = pty.slave.spawn_command(cmd).map_err(|e| format!("cannot start {shell}: {e}"))?;
        drop(pty.slave);
        let pid = child.process_id().map(|p| p as i32);

        fn io_err(e: impl std::fmt::Display) -> String {
            format!("pseudoterminal I/O setup failed: {e}")
        }
        let mut reader = pty.master.try_clone_reader().map_err(io_err)?;
        let mut writer = pty.master.take_writer().map_err(io_err)?;

        let (id, generation) = (self.id, self.generation);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let bytes = buf[..n].to_vec();
                        if events.send(Event::Output { id, generation, bytes }).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    // EIO is how Linux reports that the child side closed.
                    Err(_) => break,
                }
            }
            let _ = events.send(Event::Eof { id, generation });
        });

        // Writes go through a queue so a child that stops reading its input
        // cannot block the UI.
        let (input, queue) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for bytes in queue {
                if writer.write_all(&bytes).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });

        Ok(Process { master: pty.master, child, pid, input, reaped: false })
    }

    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if let (Some(p), true) = (&self.process, self.is_running()) {
            let _ = p.input.send(bytes);
        }
    }

    pub fn process_output(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        let synchronized = self.parser.callbacks().synchronized;
        if synchronized != self.sync_since.is_some() {
            self.sync_since = synchronized.then(Instant::now);
        }
        let replies = std::mem::take(&mut self.parser.callbacks_mut().replies);
        if !replies.is_empty() {
            self.write(replies);
        }
    }

    /// While the child is drawing a synchronized frame, the time until which
    /// showing the screen should wait. A frame that is never ended stops
    /// holding back the display after `SYNC_TIMEOUT`.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_since.map(|t| t + SYNC_TIMEOUT)
    }

    /// Resizes the screen and PTY if they differ from `rows` x `cols`.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let size = (non_zero(rows), non_zero(cols));
        if self.parser.screen().size() == size {
            return;
        }
        self.parser.set_size(size.0, size.1);
        if let Some(p) = &self.process {
            let _ = p.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        }
    }

    /// Reaps the child if it has exited. Returns true if the status changed.
    pub fn poll_exit(&mut self) -> bool {
        if !self.is_running() {
            return false;
        }
        let Some(p) = self.process.as_mut() else { return false };
        match p.child.try_wait() {
            Ok(Some(status)) => {
                p.reaped = true;
                self.status = Status::Exited(describe(&status));
                true
            }
            Ok(None) => false,
            Err(e) => {
                p.reaped = true;
                self.status = Status::Exited(format!("unknown status ({e})"));
                true
            }
        }
    }

    /// Process groups to signal: the session leader's group (the PTY session
    /// was created with setsid) and the terminal's current foreground job,
    /// which job-control shells put in a group of its own.
    fn process_groups(&self) -> Vec<i32> {
        let Some(p) = &self.process else { return Vec::new() };
        let mut groups: Vec<i32> = p.pid.into_iter().collect();
        if let Some(fg) = p.master.process_group_leader().filter(|&g| g > 0 && !groups.contains(&g)) {
            groups.push(fg);
        }
        groups
    }
}

/// Stops the sessions' processes: SIGHUP/SIGTERM to their process groups,
/// up to `grace` for them to exit, then SIGKILL. The PTYs are closed and the
/// reader threads end once the remaining slave descriptors are gone.
pub fn stop_all(sessions: &mut [&mut Session], grace: Duration) {
    let groups: Vec<Vec<i32>> = sessions.iter().map(|s| s.process_groups()).collect();
    let signal_all = |sig| {
        for &g in groups.iter().flatten() {
            unsafe { libc::kill(-g, sig) };
        }
    };
    signal_all(libc::SIGHUP);
    signal_all(libc::SIGCONT);
    signal_all(libc::SIGTERM);

    let deadline = Instant::now() + grace;
    loop {
        let mut alive = false;
        for (session, groups) in sessions.iter_mut().zip(&groups) {
            if let Some(p) = session.process.as_mut().filter(|p| !p.reaped) {
                p.reaped = matches!(p.child.try_wait(), Ok(Some(_)) | Err(_));
            }
            // kill(-g, 0) succeeds while any member of the group exists.
            alive |= groups.iter().any(|&g| unsafe { libc::kill(-g, 0) } == 0);
        }
        if !alive || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    signal_all(libc::SIGKILL);

    for session in sessions.iter_mut() {
        if let Some(mut p) = session.process.take() {
            let until = Instant::now() + Duration::from_millis(200);
            while !p.reaped && Instant::now() < until {
                p.reaped = !matches!(p.child.try_wait(), Ok(None));
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if session.is_running() {
            session.status = Status::Exited("stopped".into());
        }
    }
}

fn non_zero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

pub fn user_shell() -> String {
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

fn describe(status: &ExitStatus) -> String {
    match status.signal() {
        Some(sig) => format!("killed by {sig}"),
        None => format!("exit code {}", status.exit_code()),
    }
}
