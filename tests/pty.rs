//! Integration tests that spawn real processes on pseudoterminals.

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
use ide::app::{App, Event, Mode};
use ide::config::{Config, Tab};
use ide::session::{self, Session, Status};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

fn tab(command: &str) -> Tab {
    Tab { name: "test".into(), command: Some(command.into()), cwd: std::env::temp_dir() }
}

fn channel() -> (SyncSender<Event>, Receiver<Event>) {
    sync_channel(256)
}

/// Feeds events into the session until `done` holds or the timeout expires.
fn pump(session: &mut Session, rx: &Receiver<Event>, done: impl Fn(&Session) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(session) {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false };
        match rx.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(Event::Output { id, generation, bytes }) if id == session.id && generation == session.generation => {
                session.process_output(&bytes)
            }
            _ => {}
        }
        session.poll_exit();
    }
    true
}

fn contents(session: &Session) -> String {
    session.parser.screen().contents()
}

#[test]
fn output_colors_and_exit_status() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("printf 'hi \\033[31mred\\033[0m'; exit 3"), (10, 40), &tx);
    assert!(pump(&mut s, &rx, |s| !s.is_running()), "{:?}", s.status);
    pump(&mut s, &rx, |s| contents(s).contains("hi red"));
    assert!(contents(&s).contains("hi red"), "{:?}", contents(&s));
    assert_eq!(s.status, Status::Exited("exit code 3".into()));
    let cell = s.parser.screen().cell(0, 3).unwrap();
    assert_eq!(cell.contents(), "r");
    assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
}

#[test]
fn unicode_and_fragmented_utf8() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("printf 'héllo 界'"), (5, 20), &tx);
    assert!(pump(&mut s, &rx, |s| contents(s).contains("héllo 界")));
    // A multibyte character split across reads is reassembled by the parser.
    let bytes = "é界".as_bytes();
    s.process_output(&bytes[..1]);
    s.process_output(&bytes[1..4]);
    s.process_output(&bytes[4..]);
    assert!(contents(&s).contains("héllo 界é界"), "{:?}", contents(&s));
}

#[test]
fn input_is_forwarded_and_ctrl_d_ends_cat() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("cat"), (5, 40), &tx);
    s.write(b"abc\r".to_vec());
    assert!(pump(&mut s, &rx, |s| contents(s).matches("abc").count() >= 2), "{:?}", contents(&s));
    s.write(vec![4]);
    assert!(pump(&mut s, &rx, |s| !s.is_running()));
    assert_eq!(s.status, Status::Exited("exit code 0".into()));
}

#[test]
fn ctrl_c_interrupts_foreground_process() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("sleep 30"), (5, 40), &tx);
    std::thread::sleep(Duration::from_millis(200));
    s.write(vec![3]);
    assert!(pump(&mut s, &rx, |s| !s.is_running()));
    assert!(matches!(&s.status, Status::Exited(why) if why != "exit code 0"), "{:?}", s.status);
}

#[test]
fn resize_reaches_the_child() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("sleep 0.5; stty size"), (10, 40), &tx);
    s.resize(20, 50);
    let (rows, cols) = s.parser.screen().size();
    assert_eq!((rows.get(), cols.get()), (20, 50));
    assert!(pump(&mut s, &rx, |s| contents(s).contains("20 50")), "{:?}", contents(&s));
}

#[test]
fn cursor_position_query_is_answered() {
    let (tx, rx) = channel();
    let cmd = "stty raw -echo; printf '\\033[3;5H\\033[6n'; \
               r=$(dd bs=1 count=6 2>/dev/null | od -An -c | tr -d ' \\n'); stty sane; printf '\\r\\nGOT%s.' \"$r\"";
    let mut s = Session::new(1, tab(cmd), (10, 40), &tx);
    assert!(pump(&mut s, &rx, |s| contents(s).contains('.')), "{:?}", contents(&s));
    assert!(contents(&s).contains("GOT033[3;5R"), "{:?}", contents(&s));
}

#[test]
fn missing_working_directory_fails_visibly() {
    let (tx, _rx) = channel();
    let mut t = tab("true");
    t.cwd = PathBuf::from("/definitely/not/here");
    let s = Session::new(1, t, (5, 60), &tx);
    assert!(matches!(&s.status, Status::Failed(e) if e.contains("does not exist")), "{:?}", s.status);
    assert!(contents(&s).contains("does not exist"));
}

#[test]
fn missing_executable_exits_with_error() {
    let (tx, rx) = channel();
    let mut s = Session::new(1, tab("ide-no-such-command-xyz"), (5, 60), &tx);
    assert!(pump(&mut s, &rx, |s| !s.is_running()));
    assert_eq!(s.status, Status::Exited("exit code 127".into()));
}

fn pgrep(pattern: &str) -> bool {
    std::process::Command::new("pgrep").args(["-f", pattern]).output().unwrap().status.success()
}

#[test]
fn stop_all_kills_process_trees() {
    let (tx, _rx) = channel();
    // A server-like tree: a shell with two children, one in the background.
    let a = Session::new(1, tab("sleep 9871 & sleep 9872; wait"), (5, 40), &tx);
    // A shell that ignores SIGHUP and SIGTERM needs the SIGKILL fallback.
    let b = Session::new(2, tab("trap '' HUP TERM; sleep 9873; sleep 9873"), (5, 40), &tx);
    std::thread::sleep(Duration::from_millis(300));
    assert!(pgrep("sleep 987[123]"));
    let mut sessions = vec![a, b];
    let start = Instant::now();
    session::stop_all(&mut sessions, Duration::from_millis(300));
    assert!(start.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!pgrep("sleep 987[123]"), "processes survived");
    assert!(sessions.iter().all(|s| !s.is_running()));
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Term(TermEvent::Key(KeyEvent::new(code, modifiers)))
}
fn ch(c: char) -> Event {
    key(KeyCode::Char(c), KeyModifiers::NONE)
}
fn toggle() -> Event {
    key(KeyCode::Char(' '), KeyModifiers::CONTROL)
}

fn app(tabs: &str) -> (App, Receiver<Event>) {
    let (tx, rx) = channel();
    let config = Config::parse(&format!(r#"{{"tabs":[{tabs}]}}"#), &std::env::temp_dir()).unwrap();
    (App::new(config, std::env::temp_dir(), (80, 24), tx), rx)
}

#[test]
fn stale_output_from_restarted_session_is_ignored() {
    let (mut app, _rx) = app(r#"{"name":"a","command":"cat"}"#);
    let (id, old) = (app.sessions[0].id, app.sessions[0].generation);
    for e in [toggle(), ch('r'), ch('y')] {
        app.handle(e);
    }
    let new = app.sessions[0].generation;
    assert_ne!(old, new);
    assert!(app.sessions[0].is_running());
    app.handle(Event::Output { id, generation: old, bytes: b"stale".to_vec() });
    assert!(!contents(&app.sessions[0]).contains("stale"));
    app.handle(Event::Output { id, generation: new, bytes: b"fresh".to_vec() });
    assert!(contents(&app.sessions[0]).contains("fresh"));
    // Events for a session that no longer exists are ignored too.
    app.handle(Event::Output { id: 999, generation: 1, bytes: b"ghost".to_vec() });
    app.shutdown();
}

#[test]
fn close_selects_nearest_and_last_close_opens_shell() {
    let (mut app, _rx) =
        app(r#"{"name":"a","command":"cat"},{"name":"b","command":"cat"},{"name":"c","command":"cat"}"#);
    // Activate b, then close it: c (the next tab) becomes active.
    for e in [toggle(), ch('2'), toggle(), ch('x'), ch('y')] {
        app.handle(e);
    }
    let names: Vec<&str> = app.sessions.iter().map(|s| s.tab.name.as_str()).collect();
    assert_eq!(names, ["a", "c"]);
    assert_eq!(app.active_session().tab.name, "c");
    assert!(matches!(app.mode, Mode::Navigation { selected: 1, .. }));
    // Close the remaining tabs; a fresh shell replaces the last one.
    for e in [ch('x'), ch('y'), ch('x'), ch('y')] {
        app.handle(e);
    }
    assert_eq!(app.sessions.len(), 1);
    assert_eq!(app.active, 0);
    assert_eq!(app.sessions[0].tab.command, None);
    assert_eq!(app.sessions[0].tab.name, "Shell");
    app.handle(ch('n')); // still in Navigation mode
    assert_eq!(app.sessions[1].tab.name, "Shell 2");
    assert!(app.sessions[0].is_running());
    app.shutdown();
}

#[test]
fn navigation_keys_and_paste_do_not_reach_children() {
    let (mut app, rx) = app(r#"{"name":"a","command":"cat"},{"name":"b","command":"cat"}"#);
    // Navigation keys are consumed, then typing goes to the active child.
    for e in [toggle(), ch('j'), ch('k'), ch('b'), ch('b'), key(KeyCode::Esc, KeyModifiers::NONE)] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Terminal);
    // A paste containing navigation-like text is sent verbatim.
    app.handle(Event::Term(TermEvent::Paste("q1x".into())));
    for e in [ch('z'), key(KeyCode::Enter, KeyModifiers::NONE)] {
        app.handle(e);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !contents(&app.sessions[0]).contains("q1xz\n") && Instant::now() < deadline {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            app.handle(e);
        }
    }
    let screen = contents(&app.sessions[0]);
    assert!(screen.starts_with("q1xz\nq1xz"), "{screen:?}");
    assert_eq!(app.active, 0);
    assert_eq!(app.sessions.len(), 2);
    app.shutdown();
}

#[test]
fn parser_survives_awkward_sizes_and_resizes() {
    // vt100 0.16 (the version tui-term 0.3 uses) panicked on several of
    // these: wrapping on a 1-row screen, and overwriting a wide character
    // whose second half was cut off by a narrowing resize.
    let inputs: [&[u8]; 9] = [
        "界界界 wide wrap 界".as_bytes(),
        b"a long line that wraps many times over\r\n\r\n\n\n",
        b"\x1b[1;2r\x1b[2;1Hscroll region\n\n\x1b[r",
        b"\x1b[5L\x1b[5M\x1b[3S\x1b[3T\x1b[10@\x1b[10P",
        b"\x1b[?1049h\x1b[99;99Hx\x1b[?1049l",
        b"\x1b7\x1b[99B\x1b8\x1bM\x1bM\x1bD\x1bE",
        "e\u{301}\u{200b}🎉🎉\t\t\x08\x08x".as_bytes(),
        b"\x1b[?7l no autowrap \x1b[?7h",
        "\x1b[1;79H界\x1b[1;1Ha界".as_bytes(),
    ];
    let nz = |n| std::num::NonZeroU16::new(n).unwrap();
    for (r, c) in [(1, 1), (1, 2), (2, 1), (2, 2), (3, 3), (24, 80)] {
        let mut parser = vt100::Parser::new(nz(r), nz(c), 0);
        for input in inputs {
            parser.process(input);
            parser.set_size(nz(r + 1), nz(c + 1));
            parser.process(input);
            parser.set_size(nz(r), nz(c));
            parser.process(input);
            parser.process(b"\x1b[1;1Hxyz\x1b[1;80Hxyz");
        }
    }
}

#[test]
fn synchronized_output_is_detected_and_tracked() {
    let (tx, rx) = channel();
    // The child asks whether mode 2026 is supported (DECRQM) and reads the reply.
    let cmd = "stty raw -echo; printf '\\033[?2026$p'; \
               r=$(dd bs=1 count=11 2>/dev/null | od -An -c | tr -d ' \\n'); stty sane; printf '\\r\\nGOT%s.' \"$r\"";
    let mut s = Session::new(1, tab(cmd), (10, 40), &tx);
    assert!(pump(&mut s, &rx, |s| contents(s).contains('.')), "{:?}", contents(&s));
    assert!(contents(&s).contains("GOT033[?2026;2$y"), "{:?}", contents(&s));

    // Begin/end of a synchronized frame, also when split across reads.
    assert!(s.sync_deadline().is_none());
    s.process_output(b"\x1b[?2026h partial frame");
    let deadline = s.sync_deadline().expect("frame in progress");
    assert!(deadline > Instant::now());
    s.process_output(b"\x1b[?20");
    s.process_output(b"26l");
    assert!(s.sync_deadline().is_none());
    s.process_output(b"\x1b[?25;2026h");
    assert!(s.sync_deadline().is_some());
}
