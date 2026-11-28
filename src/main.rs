use crossterm::cursor::{SetCursorStyle, Show};
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use ide::app::{App, Event};
use ide::config::{self, Config};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::process::ExitCode;
use std::sync::mpsc;

const USAGE: &str = "\
Usage: ide

Opens the sessions configured in ./ide.json (or one shell if there is none).
Only run ide in projects whose ide.json you trust: it runs arbitrary commands.

Keys: the navigation key (default Ctrl+Space) toggles Navigation mode, where
j/k select, Enter or 1-9 open, n opens a shell, x closes, r restarts,
b toggles the sidebar and q quits. See README.md for details.";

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
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("-V" | "--version") => {
            println!("ide {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(arg) => {
            eprintln!("ide: unexpected argument {arg:?}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    let root = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("ide: cannot determine current directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    let config = match Config::load(&root) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("ide: invalid configuration: {e}\nFix {} and run ide again.", config::FILE_NAME);
            return ExitCode::from(2);
        }
    };
    match run(config, root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ide: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: Config, root: std::path::PathBuf) -> std::io::Result<()> {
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

    let mut app = App::new(config, root, (size.width, size.height), tx);
    let result = app.run(&mut terminal, &rx);
    app.shutdown();
    result
}
