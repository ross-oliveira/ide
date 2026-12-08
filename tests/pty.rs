//! Integration tests that spawn real processes on pseudoterminals.

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
use ide::app::{App, Confirm, Event, Item, Mode};
use ide::config::{Config, Source, Tab};
use ide::session::{self, Session, Status};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

fn tab(command: &str) -> Tab {
    Tab { name: "test".into(), command: Some(command.into()), cwd: std::env::temp_dir(), lazy: false }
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
    let mut sessions = [a, b];
    let start = Instant::now();
    session::stop_all(&mut sessions.iter_mut().collect::<Vec<_>>(), Duration::from_millis(300));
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
    app_in(tabs, std::env::temp_dir())
}

fn app_in(tabs: &str, root: PathBuf) -> (App, Receiver<Event>) {
    let (tx, rx) = channel();
    let config = Config::parse(&format!(r#"{{"icons":"off","layout":"left","tabs":[{tabs}]}}"#), &root).unwrap();
    (App::new(vec![Source { file: "ide.json".into(), config }], root, (80, 24), tx), rx)
}

fn sessions(app: &App) -> Vec<&Session> {
    app.sessions().collect()
}

fn names(app: &App) -> Vec<&str> {
    app.sessions().map(|s| s.tab.name.as_str()).collect()
}

#[test]
fn stale_output_from_restarted_session_is_ignored() {
    let (mut app, _rx) = app(r#"{"name":"a","command":"cat"}"#);
    let (id, old) = (sessions(&app)[0].id, sessions(&app)[0].generation);
    for e in [toggle(), ch('r'), ch('y')] {
        app.handle(e);
    }
    let new = sessions(&app)[0].generation;
    assert_ne!(old, new);
    assert!(sessions(&app)[0].is_running());
    app.handle(Event::Output { id, generation: old, bytes: b"stale".to_vec() });
    assert!(!contents(sessions(&app)[0]).contains("stale"));
    app.handle(Event::Output { id, generation: new, bytes: b"fresh".to_vec() });
    assert!(contents(sessions(&app)[0]).contains("fresh"));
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
    assert_eq!(names(&app), ["a", "c"]);
    assert_eq!(app.active_session().tab.name, "c");
    assert!(matches!(app.mode, Mode::Navigation { selected: 1, .. }));
    // Close the remaining tabs; a fresh shell replaces the last one.
    for e in [ch('x'), ch('y'), ch('x'), ch('y')] {
        app.handle(e);
    }
    assert_eq!(names(&app), ["Shell"]);
    assert_eq!(app.active, sessions(&app)[0].id);
    assert_eq!(sessions(&app)[0].tab.command, None);
    app.handle(ch('n')); // still in Navigation mode
    assert_eq!(names(&app), ["Shell", "Shell 2"]);
    assert!(sessions(&app)[0].is_running());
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
    while !contents(sessions(&app)[0]).contains("q1xz\n") && Instant::now() < deadline {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            app.handle(e);
        }
    }
    let screen = contents(sessions(&app)[0]);
    assert!(screen.starts_with("q1xz\nq1xz"), "{screen:?}");
    assert_eq!(app.active, sessions(&app)[0].id);
    assert_eq!(names(&app), ["a", "b"]);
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

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.handle(ch(c));
    }
}
fn enter() -> Event {
    key(KeyCode::Enter, KeyModifiers::NONE)
}

fn temp_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ide-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn folders_hold_new_shells_and_collapse() {
    let (mut app, _rx) = app(r#"{"name":"a","command":"cat"}"#);
    // f, a name and Enter create a folder and select it; n opens a shell in it.
    app.handle(toggle());
    app.handle(ch('f'));
    type_text(&mut app, "Work");
    app.handle(enter());
    assert_eq!(app.mode, Mode::Navigation { selected: 1, confirm: None });
    app.handle(ch('n'));
    assert_eq!(app.mode, Mode::Terminal);
    let Item::Folder(folder) = &app.items[2] else { panic!("no folder") };
    assert_eq!(folder.name, "Work");
    assert_eq!(folder.sessions.len(), 1);
    assert_eq!(app.active, folder.sessions[0].id);
    assert_eq!(app.rows().len(), 3);

    // Another shell while a session in the folder is selected joins it too.
    for e in [toggle(), ch('n')] {
        app.handle(e);
    }
    assert_eq!(names(&app), ["a", "Shell", "Shell 2"]);
    // Collapse with Enter on the folder: its sessions are hidden.
    for e in [toggle(), ch('k'), ch('k'), enter()] {
        app.handle(e);
    }
    assert_eq!(app.rows().len(), 2);
    assert!(matches!(app.mode, Mode::Navigation { selected: 1, .. }));
    // Digits number visible rows: 2 (the folder) unfolds it and stays in
    // Navigation mode, 4 is then its second shell, and 2 folds it again.
    app.handle(ch('2'));
    assert_eq!(app.rows().len(), 4);
    assert!(matches!(app.mode, Mode::Navigation { selected: 1, .. }));
    app.handle(ch('4'));
    assert_eq!(app.mode, Mode::Terminal);
    assert_eq!(app.active, sessions(&app)[2].id);
    for e in [toggle(), ch('2'), ch('3')] {
        app.handle(e);
    }
    assert_eq!(app.rows().len(), 2);
    assert!(matches!(app.mode, Mode::Navigation { selected: 1, .. }), "3 is past the last visible row");

    // Closing the (selected) folder stops its sessions; the previous session
    // takes over.
    for e in [ch('x'), ch('y')] {
        app.handle(e);
    }
    assert_eq!(names(&app), ["a"]);
    assert_eq!(app.active, sessions(&app)[0].id);
    app.shutdown();
}

#[test]
fn layout_is_saved_to_the_project_directory() {
    let dir = temp_project("save");
    let (mut app, _rx) = app_in(
        r#"{"name":"Editor","command":"cat"},{"name":"Web","collapsed":true,"tabs":[{"name":"Dev","command":"cat","cwd":"sub"}]}"#,
        dir.clone(),
    );
    // c a: the config window's Save as.
    app.handle(toggle());
    app.handle(ch('c'));
    app.handle(ch('a'));
    for _ in 0.."ide.json".len() {
        app.handle(key(KeyCode::Backspace, KeyModifiers::NONE));
    }
    type_text(&mut app, "layout");
    app.handle(enter());
    let saved = std::fs::read_to_string(dir.join("layout.json")).expect("saved with .json appended");
    let config = Config::parse(&saved, &dir).unwrap();
    assert_eq!(config.entries.len(), 2);
    assert!(saved.contains(r#""collapsed": true"#), "{saved}");
    assert!(saved.contains(r#""cwd": "sub""#), "{saved}");
    assert!(app.message.as_deref().is_some_and(|m| m.contains("layout.json")));

    // Saving the same again changes nothing and asks nothing.
    let save_as = |app: &mut App, file: &str| {
        for e in [ch('c'), ch('a')] {
            app.handle(e);
        }
        for _ in 0.."ide.json".len() {
            app.handle(key(KeyCode::Backspace, KeyModifiers::NONE));
        }
        type_text(app, file);
        app.handle(enter());
    };
    save_as(&mut app, "layout.json");
    assert!(app.message.as_deref().is_some_and(|m| m.contains("up to date")), "{:?}", app.message);
    // Saving over a different file asks first, showing what changes; n
    // keeps the old contents.
    std::fs::write(dir.join("layout.json"), "old").unwrap();
    save_as(&mut app, "layout.json");
    let Mode::Navigation { confirm: Some(Confirm::Overwrite { diff, .. }), .. } = &app.mode else {
        panic!("{:?}", app.mode)
    };
    assert_eq!(diff[0], "- old");
    assert!(diff.contains(&r#"+   "tabs": ["#.to_string()), "{diff:?}");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| ide::ui::draw(frame, &app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let screen: Vec<String> = (0..24).map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect()).collect();
    let text = screen.join("\n");
    assert!(text.contains("./layout.json exists") && text.contains("- old"), "{text}");
    app.handle(ch('n'));
    assert_eq!(std::fs::read_to_string(dir.join("layout.json")).unwrap(), "old");
    // Paths are refused: files only go to the project directory.
    for e in [ch('c'), ch('a')] {
        app.handle(e);
    }
    type_text(&mut app, "/../x");
    app.handle(enter());
    assert!(matches!(&app.mode, Mode::Prompt { error: Some(_), .. }), "{:?}", app.mode);
    app.shutdown();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sidebar_leaves_a_gap_below_the_title() {
    let (mut app, _rx) =
        app(r#"{"name":"Editor","command":"cat"},{"name":"Web","tabs":[{"name":"Dev","command":"cat"}]}"#);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
    app.handle(toggle());
    terminal.draw(|frame| ide::ui::draw(frame, &app)).unwrap();
    let buffer = terminal.backend().buffer();
    let row = |y: u16| (0..ide::ui::SIDEBAR_WIDTH - 1).map(|x| buffer[(x, y)].symbol()).collect::<String>();
    assert!(row(0).starts_with(" ide · "), "{:?}", row(0));
    assert_eq!(row(1).trim(), "");
    assert!(row(2).starts_with(">1 Editor"), "{:?}", row(2));
    assert!(row(3).starts_with(" 2 ▾ Web"), "{:?}", row(3));
    assert!(row(4).starts_with(" 3   Dev"), "{:?}", row(4));
    app.shutdown();
}

/// Names per sidebar entry, with a folder's sessions in brackets.
fn tree(app: &App) -> Vec<String> {
    // items[0] is the main config's header.
    app.items[1..]
        .iter()
        .map(|item| match item {
            Item::Config(c) => format!("--{}", c.file),
            Item::Session(s) => s.tab.name.clone(),
            Item::Folder(f) => {
                let names: Vec<&str> = f.sessions.iter().map(|s| s.tab.name.as_str()).collect();
                format!("{}[{}]", f.name, names.join(","))
            }
        })
        .collect()
}

fn selected(app: &App) -> usize {
    match app.mode {
        Mode::Navigation { selected, .. } => selected,
        _ => panic!("not navigating: {:?}", app.mode),
    }
}

#[test]
fn new_shell_on_collapsed_folder_goes_outside() {
    let (mut app, _rx) =
        app(r#"{"name":"a","command":"cat"},{"name":"F","collapsed":true,"tabs":[{"name":"b","command":"cat"}]}"#);
    for e in [toggle(), ch('j'), ch('n')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["a", "F[b]", "Shell"]);
    app.shutdown();
}

#[test]
fn cut_and_paste_moves_running_sessions() {
    let (mut app, _rx) = app(
        r#"{"name":"a","command":"cat"},{"name":"b","command":"cat"},{"name":"F","tabs":[{"name":"c","command":"cat"}]}"#,
    );
    let b = sessions(&app)[1].id;
    // Rows: 1 a, 2 b, 3 F, 4 c. Cut b and paste below the expanded folder:
    // it becomes the folder's first session, still the same running process.
    app.handle(toggle());
    for e in [ch('j'), ch('d')] {
        app.handle(e);
    }
    assert_eq!(app.message.as_deref().map(|m| m.starts_with("Cut \"b\"")), Some(true));
    assert_eq!(tree(&app), ["a", "b", "F[c]"], "cut only marks");
    for e in [ch('j'), ch('p')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["a", "F[b,c]"]);
    let moved = sessions(&app)[1];
    assert_eq!((moved.id, moved.is_running()), (b, true));
    assert_eq!(selected(&app), 2, "the pasted row is selected");
    assert_eq!(app.clipboard, None);

    // Paste with nothing cut does nothing.
    app.handle(ch('p'));
    assert_eq!(tree(&app), ["a", "F[b,c]"]);
    // Cut c (row 4) and paste above a: out of the folder, to the top.
    for e in [ch('4'), toggle()] {
        app.handle(e);
    }
    for e in [ch('d'), ch('1'), toggle(), ch('P')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["c", "a", "F[b]"]);
    // A folder moves as a whole; pasting it next to a session inside another
    // place keeps it at the top level.
    for e in [ch('3'), ch('d'), ch('k'), ch('k'), ch('P')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["F[b]", "c", "a"]);
    // d twice cancels; pasting a cut onto itself changes nothing.
    for e in [ch('d'), ch('d')] {
        app.handle(e);
    }
    assert_eq!(app.clipboard, None);
    for e in [ch('d'), ch('p')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["F[b]", "c", "a"]);
    assert_eq!(sessions(&app).len(), 3);
    app.shutdown();
}

#[test]
fn copy_and_paste_starts_new_sessions() {
    let (mut app, _rx) = app(r#"{"name":"a","command":"cat"},{"name":"F","tabs":[{"name":"b","command":"cat"}]}"#);
    // Copy a; paste twice below b (inside F), then copy the folder.
    for e in [toggle(), ch('y'), ch('j'), ch('j'), ch('p'), ch('p')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["a", "F[b,a,a]"]);
    let ids: std::collections::HashSet<u64> = app.sessions().map(|s| s.id).collect();
    assert_eq!(ids.len(), 4, "every copy is its own session");
    assert!(app.sessions().all(|s| s.is_running()));
    for e in [ch('2'), ch('2'), ch('y'), ch('p')] {
        app.handle(e);
    }
    // Pressing 2 twice folded and unfolded F, so it was pasted after F.
    assert_eq!(tree(&app), ["a", "F[b,a,a]", "F[b,a,a]"]);
    assert_eq!(app.sessions().count(), 7);
    app.shutdown();
}

#[test]
fn lazy_sessions_start_when_opened() {
    let (mut app, _rx) = app(
        r#"{"name":"a","command":"cat","lazy":true},{"name":"b","command":"cat","lazy":true},{"name":"c","command":"cat","lazy":true}"#,
    );
    let status = |app: &App| app.sessions().map(|s| s.status.clone()).collect::<Vec<_>>();
    // The first session is shown at startup, so it starts right away.
    assert_eq!(status(&app), [Status::Running, Status::Pending, Status::Pending]);
    for e in [toggle(), ch('2')] {
        app.handle(e);
    }
    assert_eq!(status(&app), [Status::Running, Status::Running, Status::Pending]);
    // Turning lazy off in a pending session's window (e, then the Lazy
    // field) starts it; turning it on again only marks it lazy (for saving)
    // and leaves it running.
    for e in [toggle(), ch('j'), ch('e'), ch('j'), ch('j'), ch('j'), enter()] {
        app.handle(e);
    }
    assert!(app.message.as_deref().is_some_and(|m| m.contains("no longer lazy")));
    assert_eq!(status(&app)[2], Status::Running);
    app.handle(enter());
    assert!(sessions(&app)[2].tab.lazy);
    assert_eq!(status(&app)[2], Status::Running);
    app.shutdown();
}

fn esc() -> Event {
    key(KeyCode::Esc, KeyModifiers::NONE)
}
fn backspace() -> Event {
    key(KeyCode::Backspace, KeyModifiers::NONE)
}
fn field(app: &App) -> usize {
    match app.mode {
        Mode::Edit { field, .. } => field,
        _ => panic!("not editing: {:?}", app.mode),
    }
}

#[test]
fn edit_form_changes_names_commands_and_settings() {
    let (mut app, _rx) = app(r#"{"name":"a","command":"cat"},{"name":"F","tabs":[{"name":"b","command":"cat"}]}"#);
    // e opens the window on the Name field; Enter starts typing with the
    // current value, Enter again applies it.
    for e in [toggle(), ch('e')] {
        app.handle(e);
    }
    assert_eq!(field(&app), 0);
    app.handle(enter());
    assert!(matches!(&app.mode, Mode::Edit { input: Some(t), .. } if t == "a"), "{:?}", app.mode);
    app.handle(backspace());
    type_text(&mut app, "Editor");
    app.handle(enter());
    // Command: an empty command means a shell; changing it asks for a restart.
    for e in [ch('j'), enter()] {
        app.handle(e);
    }
    for _ in 0.."cat".len() {
        app.handle(backspace());
    }
    type_text(&mut app, "sleep 30");
    app.handle(enter());
    assert!(app.message.as_deref().is_some_and(|m| m.contains("Restart")));
    // Directory and lazy.
    for e in [ch('j'), enter()] {
        app.handle(e);
    }
    type_text(&mut app, "/sub");
    app.handle(enter());
    for e in [ch('j'), enter()] {
        app.handle(e);
    }
    let s = &sessions(&app)[0].tab;
    assert_eq!((s.name.as_str(), s.command.as_deref()), ("Editor", Some("sleep 30")));
    assert_eq!(s.cwd, std::env::temp_dir().join("./sub"));
    assert!(s.lazy);
    // Esc goes back to Navigation mode on the same row.
    app.handle(esc());
    assert_eq!(app.mode, Mode::Navigation { selected: 0, confirm: None });

    // Folder: an empty name is refused and typing goes on; Esc cancels.
    for e in [ch('j'), ch('e'), enter()] {
        app.handle(e);
    }
    app.handle(backspace());
    app.handle(enter());
    assert!(matches!(&app.mode, Mode::Edit { error: Some(_), input: Some(_), .. }), "{:?}", app.mode);
    type_text(&mut app, " Backend ");
    app.handle(enter());
    // A folder's only field is its name; below it are its buttons.
    for e in [ch('j'), ch('j'), ch('j')] {
        app.handle(e);
    }
    assert_eq!(field(&app), 2, "j stops at the last button");
    app.handle(esc());
    assert_eq!(tree(&app), ["Editor", "Backend[b]"]);
    // A running session's Close and Restart buttons ask first, like x and r.
    for e in [ch('k'), ch('e'), ch('x')] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Navigation { selected: 0, confirm: Some(Confirm::Close) });
    for e in [ch('n'), ch('e'), ch('j'), ch('j'), ch('j'), ch('j'), enter()] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Navigation { selected: 0, confirm: Some(Confirm::Restart) });
    app.handle(esc());

    // c edits the main config: override, navigation key, sidebar, icons.
    app.handle(ch('c'));
    for e in [ch('j'), enter()] {
        app.handle(e);
    }
    let ctrl_u = || key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    app.handle(ctrl_u());
    type_text(&mut app, "hyper+q");
    app.handle(enter());
    assert!(matches!(&app.mode, Mode::Edit { error: Some(_), .. }), "invalid key refused");
    app.handle(ctrl_u());
    type_text(&mut app, "ctrl+g");
    app.handle(enter());
    assert_eq!(app.nav_key().to_string(), "Ctrl+G", "applies immediately");
    // Past the select and click keys, layout cycles, the tab list toggles;
    // icons cycle off -> auto -> on.
    for e in [ch('j'), ch('j'), ch('j'), enter(), ch('j'), enter(), ch('j'), enter(), enter()] {
        app.handle(e);
    }
    assert_eq!(app.layout(), ide::config::Layout::Right);
    assert!(!app.sidebar_visible());
    assert!(app.icons);
    // The old navigation key no longer leaves the form; the new one does.
    app.handle(toggle());
    assert!(matches!(app.mode, Mode::Edit { .. }));
    app.handle(key(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.mode, Mode::Terminal);
    app.shutdown();
}

fn app_with(sources: &[(&str, &str)], root: PathBuf) -> (App, Receiver<Event>) {
    let (tx, rx) = channel();
    let sources = sources
        .iter()
        .map(|(file, text)| {
            // These tests are about the sidebar unless they pick a layout.
            let text = if text.contains("\"layout\"") {
                text.to_string()
            } else {
                text.replacen('{', r#"{"layout":"left","#, 1)
            };
            Source { file: file.to_string(), config: Config::parse(&text, &root).unwrap() }
        })
        .collect();
    (App::new(sources, root, (100, 30), tx), rx)
}

#[test]
fn several_configs_share_the_sidebar_and_save_separately() {
    let dir = temp_project("configs");
    let (mut app, _rx) = app_with(
        &[
            ("ide.json", r#"{"navigationKey":"ctrl+g","tabs":[{"name":"main","command":"cat"}]}"#),
            ("ide.local.json", r#"{"navigationKey":"f5","tabs":[{"name":"mine","command":"cat"}]}"#),
        ],
        dir.clone(),
    );
    let nav = || key(KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert_eq!(tree(&app), ["main", "--ide.local.json", "mine"]);
    assert_eq!(app.nav_key().to_string(), "Ctrl+G", "the main config's key applies");
    // Rows: 0 main, 1 local divider, 2 mine. n on the divider adds to local.
    for e in [nav(), ch('l'), ch('n')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["main", "--ide.local.json", "mine", "Shell"]);
    // Move "main" into local with d, l (jump to local), p.
    for e in [nav(), ch('h'), ch('h'), ch('d'), ch('l'), ch('p')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["--ide.local.json", "main", "mine", "Shell"]);
    // s saves only the selected config, to its own file.
    app.handle(ch('s'));
    let local = Config::parse(&std::fs::read_to_string(dir.join("ide.local.json")).unwrap(), &dir).unwrap();
    assert_eq!(local.entries.len(), 3);
    assert_eq!(local.navigation_key.to_string(), "F5", "its own settings are kept");
    assert!(!dir.join("ide.json").exists());

    // c N adds a config at the end; a duplicate name is refused.
    app.handle(ch('c'));
    app.handle(ch('N'));
    type_text(&mut app, "tools");
    app.handle(enter());
    assert_eq!(tree(&app).last().unwrap(), "--ide.tools.json");
    for e in [ch('c'), ch('N'), ch('t'), ch('o'), ch('o'), ch('l'), ch('s'), enter()] {
        app.handle(e);
    }
    assert!(app.message.as_deref().is_some_and(|m| m.contains("already open")));
    // A new folder goes to the end of the selected config.
    for e in [ch('f'), enter()] {
        app.handle(e);
    }
    assert_eq!(tree(&app).last().unwrap(), "Folder[]");
    // Closing a config stops its sessions; the main config can't be closed.
    for e in [ch('h'), ch('h'), ch('x'), ch('y')] {
        app.handle(e);
    }
    // A fresh shell in the main config replaces the last session.
    assert_eq!(tree(&app), ["Shell", "--ide.tools.json", "Folder[]"]);
    app.shutdown();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn info_panel_and_dividers_are_drawn() {
    let (mut app, _rx) = app_with(
        &[
            ("ide.json", r#"{"icons":"off","tabs":[{"name":"Editor","command":"cat","cwd":"src"}]}"#),
            ("ide.local.json", r#"{"tabs":[{"name":"F","tabs":[{"name":"Dev","command":"cat","lazy":true}]}]}"#),
        ],
        std::env::temp_dir(),
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 18)).unwrap();
    let mut screen = |app: &App| {
        terminal.draw(|frame| ide::ui::draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..18).map(|y| (0..90).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>()
    };
    app.handle(toggle());
    let lines = screen(&app);
    assert!(lines[2].starts_with(">1 Editor"), "{:?}", lines[2]);
    assert!(lines[3].starts_with("─ local ─"), "{:?}", lines[3]);
    assert!(lines[4].starts_with(" 2 ▾ F"), "{:?}", lines[4]);
    assert!(lines[5].starts_with(" 3   Dev") && lines[5].contains('◌'), "{:?}", lines[5]);
    // The panel hangs to the right of the sidebar, level with the selection.
    let panel = lines.join("\n");
    assert!(lines[2][lines[2].find('╭').expect("panel border")..].contains("Editor"), "{panel}");
    assert!(panel.contains("Command        cat") && panel.contains("Directory      src"), "{panel}");
    // The keys for the selected row are listed in its panel.
    assert!(panel.contains("e: edit  r: restart  x: close"), "{panel}");
    assert!(panel.contains("d/y: cut/copy  p/P: paste below/above"), "{panel}");
    for e in [ch('j'), ch('j'), ch('j')] {
        app.handle(e);
    }
    let panel = screen(&app).join("\n");
    assert!(panel.contains("Lazy           yes") && panel.contains("not started (lazy)"), "{panel}");
    assert!(panel.contains("ide.local.json"), "{panel}");
    // A window lists its buttons with their keys below the settings.
    app.handle(ch('c'));
    let panel = screen(&app).join("\n");
    for button in ["[s] Save", "[a] Save as…", "[N] New config", "[x] Close"] {
        assert!(panel.contains(button), "{button}: {panel}");
    }
    // The folder's Close button: its only session has not started, so it
    // closes without asking.
    for e in [esc(), ch('k'), ch('e'), ch('x')] {
        app.handle(e);
    }
    assert_eq!(tree(&app), ["Editor", "--ide.local.json"]);
    app.shutdown();
}

#[test]
fn bar_layout_shows_one_config() {
    let (mut app, _rx) = app_with(
        &[
            (
                "ide.json",
                r#"{"icons":"off","layout":"bottom","tabs":[{"name":"Editor","command":"cat"},
                    {"name":"F","tabs":[{"name":"Dev","command":"cat","lazy":true}]}]}"#,
            ),
            ("ide.local.json", r#"{"tabs":[{"name":"Loc","command":"cat","lazy":true}]}"#),
            ("ide.zz.json", r#"{"tabs":[{"name":"Z","command":"cat","lazy":true}]}"#),
        ],
        std::env::temp_dir(),
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 14)).unwrap();
    let mut screen = |app: &App| {
        terminal.draw(|frame| ide::ui::draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..14).map(|y| (0..90).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>()
    };
    // The rule names the next config at its end; below it the mode badge
    // and the shown config's tabs, numbered from 1, replace the status line.
    let lines = screen(&app);
    assert!(lines[12].starts_with("─ ide · ") && lines[12].ends_with(" local › ─"), "{lines:#?}");
    assert!(lines[13].starts_with(" TERMINAL  main: 1 Editor ●  2 ▾ F [ 3 Dev ◌ ]"), "{:?}", lines[13]);

    // A bar runs sideways: h/l move within the shown config and stop at its
    // ends; j jumps to the next config.
    app.handle(toggle());
    app.handle(ch('l'));
    assert_eq!(selected(&app), 1);
    for _ in 0..5 {
        app.handle(ch('l'));
    }
    assert_eq!(selected(&app), 2, "l stops at the last row of main");
    // Landing on a terminal switches to it (starting a lazy one) and stays
    // in Navigation mode; the folder on the way was only selected.
    assert_eq!(app.active_session().tab.name, "Dev");
    assert!(app.active_session().is_running(), "the lazy tab started");
    assert!(matches!(app.mode, Mode::Navigation { .. }));
    for _ in 0..3 {
        app.handle(ch('h'));
    }
    assert_eq!(selected(&app), 0, "h stops at the first row");
    assert_eq!(app.active_session().tab.name, "Editor");
    assert!(matches!(app.mode, Mode::Navigation { .. }));
    app.handle(ch('j'));
    assert_eq!(app.row_name(app.rows()[selected(&app)]), "local");
    let lines = screen(&app);
    assert!(lines[12].starts_with("─ ‹ main ─ h/l: move") && lines[12].ends_with(" zz › ─"), "{:?}", lines[12]);
    assert!(lines[13].starts_with(" NAVIGATE  local: 1 Loc ◌"), "{:?}", lines[13]);
    // j and k go to the next and previous config; digits count within it.
    app.handle(ch('j'));
    assert_eq!(app.row_name(app.rows()[selected(&app)]), "zz");
    app.handle(ch('k'));
    app.handle(ch('k'));
    assert_eq!(selected(&app), 0);
    app.handle(ch('k'));
    assert_eq!(selected(&app), 0, "nothing before main");
    // The info panel sits above the bar's empty line; a question takes the
    // tab line.
    let lines = screen(&app);
    assert!(lines[10].contains('╰') && lines[11].trim().is_empty(), "{lines:#?}");
    assert!(lines[12].starts_with("─ h/l: move"), "{lines:#?}");
    assert!(lines.join("\n").contains("Command        cat"), "{lines:#?}");
    app.handle(ch('q'));
    assert!(screen(&app)[13].starts_with(" CONFIRM "), "quit asks on the tab line");
    app.handle(ch('n'));
    app.handle(ch('j'));
    app.handle(ch('1'));
    assert_eq!(app.mode, Mode::Terminal);
    assert_eq!(app.active_session().tab.name, "Loc");

    // The main config's (k: back to main) Layout field cycles bottom -> top -> left, where j
    // moves down the sidebar.
    for e in [toggle(), ch('k'), ch('c'), ch('j'), ch('j'), ch('j'), ch('j'), enter()] {
        app.handle(e);
    }
    assert_eq!(app.layout(), ide::config::Layout::Top);
    app.handle(enter());
    assert_eq!(app.layout(), ide::config::Layout::Left);
    app.handle(esc());
    let before = selected(&app);
    app.handle(ch('j'));
    assert_eq!(selected(&app), before + 1);
    app.shutdown();
}

fn select_key() -> Event {
    key(KeyCode::Char(' '), KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// Feeds the app's events until the active session's screen shows `text`.
fn wait_for(app: &mut App, rx: &Receiver<Event>, done: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(&contents(app.active_session())) && Instant::now() < deadline {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            app.handle(e);
        }
    }
    assert!(done(&contents(app.active_session())), "{:?}", contents(app.active_session()));
}

#[test]
fn select_mode_copies_from_a_frozen_screen_and_pastes() {
    let (mut app, rx) = app(r#"{"name":"a","command":"printf 'hello world\\nsecond line'; cat"}"#);
    wait_for(&mut app, &rx, |s| s.contains("second line"));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut screen = |app: &App| {
        terminal.draw(|frame| ide::ui::draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..24).map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>()
    };
    assert!(screen(&app)[23].contains("Ctrl+Alt+Space: select"), "the tip is shown");

    app.handle(select_key());
    assert!(matches!(app.mode, Mode::Select { .. }), "{:?}", app.mode);
    assert!(screen(&app)[23].starts_with(" SELECT "));
    // Output while selecting is not shown.
    app.active_session().write(b"late\r".to_vec());
    wait_for(&mut app, &rx, |s| s.contains("late"));
    assert!(!screen(&app).join("\n").contains("late"), "the screen is frozen");

    // From the cursor (after "second line"): up, back a word, copy it.
    for c in "kbyiw".chars() {
        app.handle(ch(c));
    }
    assert_eq!(app.register.as_deref(), Some("world"));
    assert_eq!(app.copied.take().as_deref(), Some("world"), "queued for the system clipboard");
    assert!(screen(&app)[23].contains("Copied 5 characters"));
    // A selection shows reversed.
    app.handle(ch('v'));
    app.handle(ch('e'));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| ide::ui::draw(frame, &app)).unwrap();
    let reversed = |x: u16| terminal.backend().buffer()[(x, 0)].modifier.contains(ratatui::style::Modifier::REVERSED);
    let x = ide::ui::SIDEBAR_WIDTH + 6;
    assert!(reversed(x) && reversed(x + 4) && !reversed(x + 5) && !reversed(x - 1));
    app.handle(esc());

    // p pastes into the terminal and goes back to it.
    app.handle(ch('p'));
    assert_eq!(app.mode, Mode::Terminal);
    wait_for(&mut app, &rx, |s| s.matches("world").count() >= 2);

    // The key works from Navigation mode too, and goes back to it; the
    // navigation key leaves select mode and does what it does.
    app.handle(toggle());
    app.handle(select_key());
    assert!(matches!(app.mode, Mode::Select { .. }));
    app.handle(select_key());
    assert!(matches!(app.mode, Mode::Navigation { .. }), "{:?}", app.mode);
    app.handle(select_key());
    app.handle(toggle());
    assert_eq!(app.mode, Mode::Terminal);
    app.shutdown();
}

#[test]
fn select_mode_i_clicks_or_moves_the_cursor() {
    // cat -v shows what the terminal receives, one key at a time.
    let echo = "stty -icanon -echo; cat -v";
    let (mut app, rx) = app(&format!(
        r#"{{"name":"mouse","command":"printf 'hello world\\033[?1000h\\033[?1006h'; {echo}"}},
           {{"name":"line","command":"printf 'first\\r\\nabc def'; {echo}"}}"#
    ));
    wait_for(&mut app, &rx, |s| s.contains("hello world"));
    // A program that asked for mouse reports gets a click on the cell.
    for e in [select_key(), ch('b'), ch('i')] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Terminal);
    wait_for(&mut app, &rx, |s| s.contains("^[[<0;7;1M^[[<0;7;1m"));

    // Without them, arrow keys move along the cursor's line.
    app.handle(toggle());
    app.handle(ch('2'));
    wait_for(&mut app, &rx, |s| s.contains("abc def"));
    for e in [select_key(), ch('k'), ch('i')] {
        app.handle(e);
    }
    let Mode::Select { select, .. } = &app.mode else { panic!("{:?}", app.mode) };
    assert!(select.message.as_deref().is_some_and(|m| m.contains("cursor's line")), "{:?}", select.message);
    for e in [ch('j'), ch('b'), ch('b'), ch('a')] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Terminal);
    wait_for(&mut app, &rx, |s| s.contains(&format!("abc def{}", "^[[D".repeat(6))));
    app.shutdown();
}

#[test]
fn hyperlinks_are_tracked_through_scrolling_and_overwrites() {
    let (tx, _rx) = channel();
    let mut s = Session::new(1, Tab { lazy: true, ..tab("true") }, (4, 30), &tx);
    let link = |url: &str, text: &str| format!("\x1b]8;id=1;{url}\x1b\\{text}\x1b]8;;\x1b\\");
    s.process_output(format!("a {} b\r\n", link("https://x.example/a;b", "first")).as_bytes());
    s.process_output(format!("{}\r\n", link("https://y.example", "second")).as_bytes());
    let links = s.hyperlinks();
    assert_eq!(links.len(), 2);
    assert_eq!((links[0].url.as_str(), links[0].start, links[0].end), ("https://x.example/a;b", (0, 2), (0, 7)));
    // Scrolling moves them up; off the top they are gone.
    s.process_output(b"3\r\n4\r\n");
    let links = s.hyperlinks();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!((links[0].text.as_str(), links[0].start), ("second", (0, 0)));
    // Text printed over a link removes it.
    s.process_output(b"\x1b[1;1Hother!");
    assert!(s.hyperlinks().is_empty());
}

fn click_key() -> Event {
    key(KeyCode::Char('o'), KeyModifiers::ALT)
}

#[test]
fn click_mode_opens_urls_paths_and_hyperlinks() {
    let dir = temp_project("click");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "").unwrap();
    let output = r#"printf 'see https://plain.example/x.\\nsrc/main.rs:3 and src/nope.rs\\n\\033]8;;https://hidden.example\\033\\\\docs\\033]8;;\\033\\\\\\n'; cat"#;
    let (mut app, rx) = app_in(&format!(r#"{{"name":"a","command":"{}"}}"#, output.replace('"', "\\\"")), dir.clone());
    wait_for(&mut app, &rx, |s| s.contains("docs"));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut screen = |app: &App| {
        terminal.draw(|frame| ide::ui::draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..24).map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>()
    };
    assert!(screen(&app)[23].contains("Alt+O: links"), "the tip is shown");

    app.handle(click_key());
    let Mode::Click { click, .. } = &app.mode else { panic!("{:?}", app.mode) };
    let targets: Vec<&str> = click.links.iter().map(|l| l.target.as_str()).collect();
    let main = dir.join("src/main.rs").display().to_string();
    assert_eq!(targets, ["https://plain.example/x", main.as_str(), "https://hidden.example"]);
    // The last link is selected, and the status line shows it in full.
    let status = screen(&app)[23].clone();
    assert!(status.starts_with(" CLICK  3/3 link https://hidden.example"), "{status:?}");

    // k, then Enter opens it and goes back to Terminal mode.
    app.handle(ch('k'));
    app.handle(enter());
    assert_eq!(app.opened.take(), Some(main));
    assert_eq!(app.mode, Mode::Terminal);
    // g picks the first link; Enter opens it.
    app.handle(click_key());
    app.handle(ch('g'));
    app.handle(enter());
    assert_eq!(app.opened.take().as_deref(), Some("https://plain.example/x"));
    // y copies.
    app.handle(click_key());
    app.handle(ch('y'));
    assert_eq!(app.copied.take().as_deref(), Some("https://hidden.example"));
    app.handle(click_key());
    assert_eq!(app.mode, Mode::Terminal);
    // From Navigation mode, the panel covers links, which are then left out;
    // the key again goes back to Navigation mode.
    app.handle(toggle());
    app.handle(click_key());
    let Mode::Click { click, .. } = &app.mode else { panic!("{:?}", app.mode) };
    let targets: Vec<&str> = click.links.iter().map(|l| l.target.as_str()).collect();
    assert!(!targets.contains(&"https://hidden.example"), "under the panel: {targets:?}");
    assert_eq!(targets.len(), 3, "the panel's command shows the URL too: {targets:?}");
    app.handle(click_key());
    assert!(matches!(app.mode, Mode::Navigation { .. }), "{:?}", app.mode);
    app.shutdown();
    std::fs::remove_dir_all(dir).unwrap();
}

fn alt(c: char) -> Event {
    key(KeyCode::Char(c), KeyModifiers::ALT)
}

/// Feeds the app's events until `done` holds or the timeout expires. There
/// is no signal thread here, so SIGCHLD is delivered on every turn.
fn pump_app(app: &mut App, rx: &Receiver<Event>, done: impl Fn(&App) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app) {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false };
        if let Ok(e) = rx.recv_timeout(left.min(Duration::from_millis(50))) {
            app.handle(e);
        }
        app.handle(Event::Signal(libc::SIGCHLD));
    }
    true
}

fn float_text(app: &App) -> String {
    app.float.as_ref().map_or_else(String::new, |f| contents(&f.session))
}

#[test]
fn floats_close_on_success_and_stay_on_failure() {
    let (mut app, rx) = app_with(
        &[(
            "ide.json",
            r#"{"icons":"off","tabs":[{"name":"a","command":"cat"}],"popups":[
                {"name":"ok","command":"cat","key":"alt+e"},
                {"name":"fail","command":"printf boom; exit 3"}]}"#,
        )],
        std::env::temp_dir(),
    );
    // The key opens the float; typing goes to it, not to the tab.
    app.handle(alt('e'));
    assert_eq!(app.mode, Mode::Terminal);
    assert!(app.float.as_ref().is_some_and(|f| f.session.is_running() && !f.hidden));
    type_text(&mut app, "hi\r");
    assert!(pump_app(&mut app, &rx, |app| float_text(app).matches("hi").count() >= 2), "{:?}", float_text(&app));
    assert!(!contents(app.active_session()).contains("hi"));
    // Exiting with status 0 closes it.
    app.handle(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(pump_app(&mut app, &rx, |app| app.float.is_none()), "the float stayed");

    // From the Run window: the form, then r. A failure stays until a key.
    for e in [toggle(), ch('o'), ch('j'), enter()] {
        app.handle(e);
    }
    assert!(matches!(&app.mode, Mode::Launch { id, .. } if id == "popup:ide.json:fail"), "{:?}", app.mode);
    app.handle(ch('r'));
    let failed =
        |app: &App| app.float.as_ref().is_some_and(|f| f.session.status == Status::Exited("exit code 3".into()));
    assert!(pump_app(&mut app, &rx, failed));
    assert!(pump_app(&mut app, &rx, |app| float_text(app).contains("boom")));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(|frame| ide::ui::draw(frame, &app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let screen: String =
        (0..30).map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n").collect();
    assert!(screen.contains("fail · exit code 3 · any key closes"), "{screen}");
    app.handle(ch('z'));
    assert!(app.float.is_none());
    assert_eq!(app.mode, Mode::Terminal);
    app.shutdown();
}

#[test]
fn floats_hide_show_close_and_move_to_a_terminal() {
    let (mut app, _rx) = app_with(
        &[(
            "ide.json",
            r#"{"icons":"off","tabs":[{"name":"a","command":"cat"}],"popups":[{"name":"scratch","command":"cat","key":"alt+e"}]}"#,
        )],
        std::env::temp_dir(),
    );
    app.handle(alt('e'));
    // x asks while it runs; n keeps it.
    for e in [toggle(), ch('x')] {
        app.handle(e);
    }
    assert!(matches!(app.mode, Mode::Navigation { confirm: Some(Confirm::CloseFloat), .. }), "{:?}", app.mode);
    app.handle(ch('n'));
    assert!(app.float.is_some());
    // Esc goes back into it; opening a tab hides it, and its key shows it.
    app.handle(esc());
    assert!(app.float_shown().is_some() && app.mode == Mode::Terminal);
    for e in [toggle(), ch('1')] {
        app.handle(e);
    }
    assert!(app.float.as_ref().is_some_and(|f| f.hidden && f.session.is_running()));
    let id = app.float.as_ref().unwrap().session.id;
    // q asks while it runs, hidden or not.
    for e in [toggle(), ch('q')] {
        app.handle(e);
    }
    assert!(matches!(app.mode, Mode::Navigation { confirm: Some(Confirm::Quit), .. }), "{:?}", app.mode);
    for e in [esc(), esc()] {
        app.handle(e);
    }
    app.handle(alt('e'));
    assert_eq!(app.float_shown().map(|f| f.session.id), Some(id), "the same float is shown again");
    // m makes it a terminal in the Scripts folder, still running.
    for e in [toggle(), ch('m')] {
        app.handle(e);
    }
    assert!(app.float.is_none());
    assert_eq!(tree(&app), ["a", "Scripts[scratch]"]);
    assert_eq!(app.active, id);
    assert!(app.active_session().is_running() && app.active_session().tab.lazy);
    // A new float: x then y closes it.
    app.handle(alt('e'));
    for e in [toggle(), ch('x'), ch('y')] {
        app.handle(e);
    }
    assert!(app.float.is_none());
    app.shutdown();
}

#[test]
fn scripts_ask_for_variables_and_run_in_the_scripts_folder() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_project("scripts");
    let scripts = dir.join(".ide/scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = r#"#!/bin/sh
# @description Greets someone
# @key alt+g
# @var NAME "Name" default=world
# @var LOUD "Loud" type=bool
printf 'hello %s loud=%s\n' "$NAME" "$LOUD"
"#;
    std::fs::write(scripts.join("greet.sh"), script).unwrap();
    std::fs::set_permissions(scripts.join("greet.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(scripts.join("todo.sh"), "echo\n").unwrap();
    let (mut app, rx) =
        app_with(&[("ide.json", r#"{"icons":"off","tabs":[{"name":"a","command":"cat"}]}"#)], dir.clone());
    for e in [toggle(), ch('o')] {
        app.handle(e);
    }
    let names: Vec<String> = app.run_list("").into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["greet", "todo"]);
    // A script that can't run says why.
    for e in [ch('j'), enter()] {
        app.handle(e);
    }
    assert!(app.message.as_deref().is_some_and(|m| m.contains("chmod +x")), "{:?}", app.message);
    assert!(matches!(app.mode, Mode::Run { cursor: 1, .. }), "{:?}", app.mode);
    // Filtering, then the form: type a name, toggle the flag, run.
    for e in [ch('/'), ch('g'), ch('r'), enter()] {
        app.handle(e);
    }
    assert!(matches!(&app.mode, Mode::Launch { values, .. } if values == &["world", "false"]), "{:?}", app.mode);
    app.handle(enter());
    app.handle(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "ide");
    for e in [enter(), ch('j'), ch(' '), ch('r')] {
        app.handle(e);
    }
    assert_eq!(app.mode, Mode::Terminal);
    assert_eq!(tree(&app), ["a", "Scripts[greet]"]);
    let command = app.active_session().tab.command.clone();
    assert_eq!(command.as_deref(), Some("env NAME=ide LOUD=true ./.ide/scripts/greet.sh"));
    wait_for(&mut app, &rx, |text| text.contains("hello ide loud=true"));
    // The form starts with the last values; the key runs with them at once.
    for e in [toggle(), ch('o'), enter()] {
        app.handle(e);
    }
    assert!(matches!(&app.mode, Mode::Launch { values, .. } if values == &["ide", "true"]), "{:?}", app.mode);
    for e in [esc(), esc(), esc()] {
        app.handle(e);
    }
    app.handle(alt('g'));
    assert_eq!(tree(&app), ["a", "Scripts[greet,greet]"]);
    wait_for(&mut app, &rx, |text| text.contains("hello ide loud=true"));
    // Saving keeps the runs, lazy, with their values.
    for e in [toggle(), ch('s')] {
        app.handle(e);
    }
    let saved = std::fs::read_to_string(dir.join("ide.json")).unwrap();
    assert!(saved.contains(r#""command": "env NAME=ide LOUD=true ./.ide/scripts/greet.sh""#), "{saved}");
    assert!(saved.contains(r#""lazy": true"#), "{saved}");
    app.shutdown();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn runs_without_a_scripts_folder_and_temporary_files() {
    let (mut app, rx) = app_with(
        &[(
            "ide.json",
            r#"{"icons":"off","scriptsFolder":"","tabs":[{"name":"a","command":"cat"}],"popups":[
                {"name":"show","command":"echo FILE={tmpfile}; sleep 30","key":"alt+t"},
                {"name":"here","command":"cat","key":"alt+h","run":"folder"}]}"#,
        )],
        std::env::temp_dir(),
    );
    app.handle(alt('h'));
    assert_eq!(tree(&app), ["a", "here"]);
    app.handle(alt('t'));
    assert!(pump_app(&mut app, &rx, |app| float_text(app).contains(".txt")), "{:?}", float_text(&app));
    let text = float_text(&app);
    let path = PathBuf::from(text.split("FILE=").nth(1).unwrap().split_whitespace().next().unwrap());
    assert!(path.exists(), "{path:?}");
    for e in [toggle(), ch('x'), ch('y')] {
        app.handle(e);
    }
    assert!(!path.exists(), "the temporary file was left behind");
    app.shutdown();
}
