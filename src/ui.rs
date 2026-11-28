//! Layout and rendering.

use crate::app::{App, Confirm, Mode};
use crate::session::Status;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthChar;

pub const SIDEBAR_WIDTH: u16 = 22;
/// The sidebar is only docked when the terminal keeps at least this many
/// columns; otherwise it is hidden (and shown as an overlay while navigating).
pub const MIN_CONTENT_WIDTH: u16 = 20;

pub struct Layout {
    pub content: Rect,
    pub sidebar: Option<Rect>,
    pub status: Rect,
}

pub fn layout(area: Rect, sidebar_visible: bool) -> Layout {
    let status_height = u16::from(area.height >= 2);
    let main = Rect { height: area.height - status_height, ..area };
    let status = Rect { y: area.y + main.height, height: status_height, ..area };
    if sidebar_visible && area.width >= SIDEBAR_WIDTH + MIN_CONTENT_WIDTH {
        let sidebar = Rect { width: SIDEBAR_WIDTH, ..main };
        let content = Rect { x: main.x + SIDEBAR_WIDTH, width: main.width - SIDEBAR_WIDTH, ..main };
        Layout { content, sidebar: Some(sidebar), status }
    } else {
        Layout { content: main, sidebar: None, status }
    }
}

/// PTY size (rows, cols) for a content area, never zero.
pub fn pty_size(content: Rect) -> (u16, u16) {
    (content.height.max(1), content.width.max(1))
}

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let l = layout(area, app.sidebar_visible);
    let screen = app.active_session().parser.screen();

    render_screen(screen, l.content, frame.buffer_mut());

    let navigating = matches!(app.mode, Mode::Navigation { .. });
    let sidebar = l.sidebar.or_else(|| navigating.then(|| Rect { width: SIDEBAR_WIDTH.min(area.width), ..l.content }));
    if let Some(rect) = sidebar {
        frame.render_widget(Clear, rect);
        frame.render_widget(sidebar_widget(app, rect.width), rect);
    }
    frame.render_widget(Paragraph::new(status_line(app)), l.status);

    let (row, col) = screen.cursor_position();
    if app.mode == Mode::Terminal && !screen.hide_cursor() && row < l.content.height && col < l.content.width {
        frame.set_cursor_position((l.content.x + col, l.content.y + row));
    }
}

/// Copies the visible part of a terminal screen into the frame buffer. The
/// host cursor is placed separately so its shape and blinking stay native.
fn render_screen(screen: &vt100::Screen, area: Rect, buf: &mut Buffer) {
    for row in 0..area.height {
        for col in 0..area.width {
            let Some(cell) = screen.cell(row, col) else { continue };
            // A wide character cut off by the edge cannot be drawn.
            if cell.is_wide() && col + 1 >= area.width {
                continue;
            }
            let mut modifier = Modifier::empty();
            for (on, m) in [
                (cell.bold(), Modifier::BOLD),
                (cell.dim(), Modifier::DIM),
                (cell.italic(), Modifier::ITALIC),
                (cell.underline(), Modifier::UNDERLINED),
                (cell.inverse(), Modifier::REVERSED),
            ] {
                if on {
                    modifier |= m;
                }
            }
            let out = &mut buf[(area.x + col, area.y + row)];
            if cell.has_contents() {
                out.set_symbol(cell.contents());
            }
            out.set_style(Style::reset().fg(color(cell.fgcolor())).bg(color(cell.bgcolor())).add_modifier(modifier));
        }
    }
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn sidebar_widget(app: &App, width: u16) -> Paragraph<'_> {
    let selected = match app.mode {
        Mode::Navigation { selected, .. } => Some(selected),
        Mode::Terminal => None,
    };
    // Inner width minus marker, number, two spaces and status glyph.
    let name_width = usize::from(width.saturating_sub(1)).saturating_sub(5);
    let lines: Vec<Line> = app
        .sessions
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let marker = if i == app.active { '>' } else { ' ' };
            let number = if i < 9 { char::from(b'1' + i as u8) } else { ' ' };
            let (glyph, color) = match s.status {
                Status::Running => ('●', Color::Green),
                Status::Exited(_) => ('○', Color::Yellow),
                Status::Failed(_) => ('✗', Color::Red),
            };
            let name = truncate(&s.tab.name, name_width);
            let pad = " ".repeat(name_width.saturating_sub(display_width(&name)));
            let mut style = Style::new();
            if i == app.active {
                style = style.add_modifier(Modifier::BOLD);
            }
            if selected == Some(i) {
                style = style.add_modifier(Modifier::REVERSED);
            }
            Line::from(vec![
                Span::styled(format!("{marker}{number} {name}{pad} "), style),
                Span::styled(glyph.to_string(), style.fg(color)),
            ])
        })
        .collect();
    let title = format!(" ide · {} ", app.project);
    Paragraph::new(lines).block(Block::new().borders(Borders::RIGHT).title(truncate(&title, usize::from(width))))
}

fn status_line(app: &App) -> Line<'_> {
    let badge = |text: &'static str, color| {
        Span::styled(text, Style::new().fg(Color::Black).bg(color).add_modifier(Modifier::BOLD))
    };
    let key = app.nav_key.to_string();
    let session = app.active_session();
    match app.mode {
        Mode::Terminal => {
            let state = match &session.status {
                Status::Running => String::new(),
                Status::Exited(why) => format!(" · exited: {why} · {key} r: restart"),
                Status::Failed(why) => format!(" · failed: {why} · {key} r: restart"),
            };
            Line::from(vec![
                badge(" TERMINAL ", Color::Blue),
                Span::raw(format!(" {} · {key}: navigate{state}", session.tab.name)),
            ])
        }
        Mode::Navigation { selected, confirm: Some(confirm) } => {
            let name = &app.sessions[selected].tab.name;
            let question = match confirm {
                Confirm::Close => format!("Close running {name:?}?"),
                Confirm::Restart => format!("Restart running {name:?}?"),
                Confirm::Quit => {
                    let n = app.sessions.iter().filter(|s| s.is_running()).count();
                    format!("Quit ide and stop {n} running session(s)?")
                }
            };
            Line::from(vec![badge(" CONFIRM ", Color::Red), Span::raw(format!(" {question} y: yes  n/Esc: no"))])
        }
        Mode::Navigation { .. } => Line::from(vec![
            badge(" NAVIGATE ", Color::Yellow),
            Span::raw(" j/k: select  Enter/1-9: open  n: new  x: close  r: restart  b: sidebar  q: quit  Esc: back"),
        ]),
    }
}

fn display_width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Truncates to at most `width` columns, ending with `…` when shortened.
fn truncate(s: &str, width: usize) -> String {
    if display_width(s) <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// The host cursor style for the style requested by the active child.
pub fn cursor_style(style: vt100::CursorStyle) -> crossterm::cursor::SetCursorStyle {
    use crossterm::cursor::SetCursorStyle::*;
    use vt100::CursorStyle as V;
    match style {
        V::BlinkBlock => BlinkingBlock,
        V::SteadyBlock => SteadyBlock,
        V::BlinkUnderline => BlinkingUnderScore,
        V::SteadyUnderline => SteadyUnderScore,
        V::BlinkVerticalBar => BlinkingBar,
        V::SteadyVerticalBar => SteadyBar,
        _ => DefaultUserShape,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_with_sidebar() {
        let l = layout(Rect::new(0, 0, 100, 30), true);
        assert_eq!(l.sidebar, Some(Rect::new(0, 0, SIDEBAR_WIDTH, 29)));
        assert_eq!(l.content, Rect::new(SIDEBAR_WIDTH, 0, 100 - SIDEBAR_WIDTH, 29));
        assert_eq!(l.status, Rect::new(0, 29, 100, 1));
        assert_eq!(pty_size(l.content), (29, 78));
    }

    #[test]
    fn hidden_sidebar_gives_full_width() {
        let l = layout(Rect::new(0, 0, 100, 30), false);
        assert_eq!(l.sidebar, None);
        assert_eq!(l.content, Rect::new(0, 0, 100, 29));
    }

    #[test]
    fn small_terminals() {
        let l = layout(Rect::new(0, 0, SIDEBAR_WIDTH + MIN_CONTENT_WIDTH - 1, 10), true);
        assert_eq!(l.sidebar, None);
        assert_eq!(l.content.width, SIDEBAR_WIDTH + MIN_CONTENT_WIDTH - 1);
        let l = layout(Rect::new(0, 0, 5, 1), true);
        assert_eq!(l.status.height, 0);
        assert_eq!(l.content, Rect::new(0, 0, 5, 1));
        assert_eq!(pty_size(layout(Rect::new(0, 0, 0, 0), true).content), (1, 1));
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("Editor", 10), "Editor");
        assert_eq!(truncate("Development server", 8), "Develop…");
        assert_eq!(truncate("界界界界", 5), "界界…");
        assert_eq!(display_width(&truncate("界界界界", 5)), 5);
    }
}
