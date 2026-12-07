use crossterm::cursor::{SetCursorStyle, Show};
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, Event as TermEvent, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use ide::app::{App, Event};
use ide::config::{Config, Source};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::process::ExitCode;
use std::sync::mpsc;

const USAGE: &str = "\
Usage: ide [CONFIG.json]

Opens the sessions configured in ./ide.json and every ./ide.<name>.json
(each below a divider), or only the given file (relative to the current
directory). A config with \"override\": true is opened alone. Without any
configuration, one shell is opened.
Only run ide with configurations you trust: they run arbitrary commands.

Keys: the navigation key (default Ctrl+Space) toggles Navigation mode, where
j/k select, h/l jump between configs (the other way round in a top or
bottom bar), Enter
or 1-9 open a session or fold a folder, n adds a new terminal, f a new
folder, e opens the selection's window, c its config's window, x closes,
r restarts, d/y/p cut, copy and paste, s saves the selected config, o opens
the Run window (popups and .ide/scripts), b toggles the tab list and q quits.
The select key (default Ctrl+Alt+Space) freezes the screen in any mode so you
can move with Vim keys and select (v, V, Ctrl+V), copy (y) and paste into the
terminal (p). The click key (default Alt+O) finds the links on the screen:
j/k step through them and Enter opens one.
See README.md for details.";

/// Restores the host terminal when dropped, including during unwinding.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> std::io::Result<TerminalGuard> {
        let guard = TerminalGuard;
        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn restore_terminal() {
    let _ = execute!(
        std::io::stdout(),
        DisableBracketedPaste,
        SetCursorStyle::DefaultUserShape,
        LeaveAlternateScreen,
        Show
    );
    let _ = disable_raw_mode();
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => None,
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["-V" | "--version"] => {
            println!("ide {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [file] if !file.starts_with('-') => Some(std::path::PathBuf::from(file)),
        _ => {
            eprintln!("ide: unexpected arguments {args:?}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let root = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("ide: cannot determine current directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    // A named file is opened on its own; otherwise ide.json and every
    // ide.<name>.json are.
    // A broken file named on the command line stops ide; broken discovered
    // files are skipped and reported once the screen is up.
    let loaded = match &file {
        Some(f) => {
            Config::load(&root, Some(f)).map(|config| (vec![Source { file: f.display().to_string(), config }], vec![]))
        }
        None => Config::discover(&root),
    };
    let (sources, errors) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("ide: invalid configuration: {e}\nFix it and run ide again.");
            return ExitCode::from(2);
        }
    };
    match run(sources, errors, root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ide: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut sources: Vec<Source>, errors: Vec<String>, root: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = mpsc::sync_channel::<Event>(256);

    // SIGCHLD reports exits; the others end ide cleanly.
    let signals = [libc::SIGCHLD, libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT];
    let mut signals = signal_hook::iterator::Signals::new(signals)?;
    let signal_tx = tx.clone();
    std::thread::spawn(move || {
        for sig in signals.forever() {
            if signal_tx.send(Event::Signal(sig)).is_err() {
                break;
            }
        }
    });

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    let _guard = TerminalGuard::enter()?;
    // Buffered so that each frame reaches the host terminal in one write.
    let stdout = std::io::BufWriter::with_capacity(1 << 16, std::io::stdout());
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    terminal.clear()?;
    let size = terminal.size()?;

    let input_tx = tx.clone();
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if input_tx.send(Event::Term(event)).is_err() {
                break;
            }
        }
    });

    if !errors.is_empty() && !acknowledge(&mut terminal, &rx, &errors)? {
        return Ok(());
    }

    // A config with "override" is opened alone; with several, ask which.
    let overriding: Vec<usize> = (0..sources.len()).filter(|&i| sources[i].config.overrides).collect();
    let chosen = match overriding[..] {
        [] => None,
        [i] => Some(i),
        _ => {
            let files: Vec<String> = overriding.iter().map(|&i| sources[i].file.clone()).collect();
            match pick(&mut terminal, &rx, &files)? {
                Some(n) => Some(overriding[n]),
                None => return Ok(()),
            }
        }
    };
    if let Some(i) = chosen {
        sources = vec![sources.swap_remove(i)];
    }

    let mut app = App::new(sources, root, (size.width, size.height), tx);
    let result = app.run(&mut terminal, &rx);
    app.shutdown();
    result
}

/// Asks which of several override configs to open. `None` means quit.
/// Shows the configs that were skipped until a key is pressed. Returns
/// false when the user chose to quit instead.
fn acknowledge<W: std::io::Write>(
    terminal: &mut Terminal<CrosstermBackend<W>>,
    events: &mpsc::Receiver<Event>,
    errors: &[String],
) -> std::io::Result<bool> {
    loop {
        terminal.draw(|frame| ide::ui::draw_skipped(frame, errors))?;
        match events.recv() {
            Ok(Event::Term(TermEvent::Key(key))) if key.kind != KeyEventKind::Release => {
                let ctrl_c =
                    key.code == KeyCode::Char('c') && key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL);
                return Ok(!(ctrl_c || matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))));
            }
            Ok(Event::Term(TermEvent::Resize(..))) => {}
            Ok(Event::Signal(sig)) if sig != libc::SIGCHLD => return Ok(false),
            Ok(_) => {}
            Err(_) => return Ok(false),
        }
    }
}

fn pick<W: std::io::Write>(
    terminal: &mut Terminal<CrosstermBackend<W>>,
    events: &mpsc::Receiver<Event>,
    files: &[String],
) -> std::io::Result<Option<usize>> {
    let mut selected = 0;
    loop {
        terminal.draw(|frame| ide::ui::draw_picker(frame, files, selected))?;
        match events.recv() {
            Ok(Event::Term(TermEvent::Key(key))) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Char('j') | KeyCode::Down => selected = (selected + 1).min(files.len() - 1),
                KeyCode::Char('k') | KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Enter => return Ok(Some(selected)),
                KeyCode::Esc | KeyCode::Char('q') => return Ok(None),
                // Raw mode delivers Ctrl+C as a key.
                KeyCode::Char('c') if key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL) => {
                    return Ok(None);
                }
                _ => {}
            },
            Ok(Event::Signal(sig)) if sig != libc::SIGCHLD => return Ok(None),
            Ok(_) => {}
            Err(_) => return Ok(None),
        }
    }
}
