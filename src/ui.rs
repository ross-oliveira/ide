//! Layout and rendering.

use crate::app::{App, Clipboard, Confirm, Item, Mode, Prompt, Row};
use crate::session::Status;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};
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
    let l = layout(area, app.sidebar_visible());
    let screen = app.active_session().parser.screen();

    render_screen(screen, l.content, frame.buffer_mut());

    let navigating = app.mode != Mode::Terminal;
    let sidebar = l.sidebar.or_else(|| navigating.then(|| Rect { width: SIDEBAR_WIDTH.min(area.width), ..l.content }));
    let rows = app.rows();
    let mut cursor = None;
    if let Some(rect) = sidebar {
        let scroll = sidebar_scroll(app, &rows, rect);
        frame.render_widget(Clear, rect);
        frame.render_widget(sidebar_widget(app, &rows, rect, scroll), rect);
        if navigating {
            cursor = info_panel(frame, app, &rows, rect, scroll, l.status.y);
        }
    }
    frame.render_widget(Paragraph::new(status_line(app)), l.status);

    if let Mode::Prompt { prompt, text, .. } = &app.mode {
        let (badge, label) = prompt_labels(*prompt);
        let col = display_width(badge) + display_width(label) + display_width(text);
        if l.status.height > 0 && col < usize::from(l.status.width) {
            frame.set_cursor_position((l.status.x + col as u16, l.status.y));
        }
        return;
    }
    if let Some(position) = cursor {
        frame.set_cursor_position(position);
        return;
    }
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

// Nerd Font glyphs: nf-fa-folder, nf-fa-folder_open, nf-fa-terminal.
const FOLDER_ICON: &str = "\u{f07b} ";
const FOLDER_OPEN_ICON: &str = "\u{f07c} ";
const TERMINAL_ICON: &str = "\u{f120} ";

fn selected_row(app: &App) -> Option<usize> {
    (app.mode != Mode::Terminal).then(|| app.selected_row())
}

/// Lines scrolled off the top so the selected (or active) row stays visible
/// below the title.
fn sidebar_scroll(app: &App, rows: &[Row], rect: Rect) -> usize {
    let height = usize::from(rect.height.saturating_sub(1));
    // +1 for the gap line under the title.
    let focus = 1 + selected_row(app).unwrap_or_else(|| app.active_row(rows));
    (focus + 1).saturating_sub(height)
}

fn status_glyph(status: &Status) -> (char, Color) {
    match status {
        Status::Pending => ('◌', Color::DarkGray),
        Status::Running => ('●', Color::Green),
        Status::Exited(_) => ('○', Color::Yellow),
        Status::Failed(_) => ('✗', Color::Red),
    }
}

fn sidebar_widget<'a>(app: &'a App, rows: &[Row], rect: Rect, scroll: usize) -> Paragraph<'a> {
    let selected = selected_row(app);
    // Columns left of the right border.
    let inner = usize::from(rect.width.saturating_sub(1));
    let icon = |glyph| if app.icons { glyph } else { "" };
    // The empty first line keeps a gap between the title and the list.
    let mut lines = vec![Line::default()];
    // Sessions and folders are numbered; config dividers are not.
    let mut numbered = 0;
    for (r, &row) in rows.iter().enumerate() {
        let number = match row {
            Row::Config(_) => ' ',
            _ => {
                numbered += 1;
                if numbered <= 9 { char::from(b'0' + numbered as u8) } else { ' ' }
            }
        };
        let mut style = Style::new();
        if app.clipboard.is_some() && app.clipboard == app.row_key(row).map(Clipboard::Cut) {
            style = style.add_modifier(Modifier::DIM);
        }
        if selected == Some(r) {
            style = style.add_modifier(Modifier::REVERSED);
        }
        let line = match row {
            Row::Config(_) => {
                let title = truncate(app.row_name(row), inner.saturating_sub(4));
                let rule = "─".repeat(inner.saturating_sub(3 + display_width(&title)));
                Line::from(Span::styled(format!("─ {title} {rule}"), style.fg(Color::DarkGray)))
            }
            Row::Folder(i) => {
                let Item::Folder(f) = &app.items[i] else { continue };
                let holds_active = f.collapsed && f.sessions.iter().any(|s| s.id == app.active);
                if holds_active {
                    style = style.add_modifier(Modifier::BOLD);
                }
                let marker = if holds_active { '>' } else { ' ' };
                // The open/closed folder icon shows the state; without icons
                // an arrow does.
                let symbol = match (app.icons, f.collapsed) {
                    (true, true) => FOLDER_ICON,
                    (true, false) => FOLDER_OPEN_ICON,
                    (false, true) => "▸ ",
                    (false, false) => "▾ ",
                };
                let name = truncate(&f.name, inner.saturating_sub(5));
                let pad = " ".repeat(inner.saturating_sub(5 + display_width(&name)));
                Line::from(vec![
                    Span::styled(format!("{marker}{number} {symbol}"), style),
                    Span::styled(format!("{name}{pad}"), style.fg(Color::Cyan)),
                ])
            }
            Row::Session { child, .. } => {
                let Some(s) = app.row_session(row) else { continue };
                let active = s.id == app.active;
                if active {
                    style = style.add_modifier(Modifier::BOLD);
                }
                let marker = if active { '>' } else { ' ' };
                let indent = if child.is_some() { "  " } else { "" };
                let prefix = format!("{marker}{number} {indent}{}", icon(TERMINAL_ICON));
                // Prefix, name, then a space and the status glyph.
                let name_width = inner.saturating_sub(display_width(&prefix) + 2);
                let name = truncate(&s.tab.name, name_width);
                let pad = " ".repeat(name_width.saturating_sub(display_width(&name)));
                let (glyph, color) = status_glyph(&s.status);
                Line::from(vec![
                    Span::styled(format!("{prefix}{name}{pad} "), style),
                    Span::styled(glyph.to_string(), style.fg(color)),
                ])
            }
        };
        lines.push(line);
    }
    let title = format!(" ide · {} ", app.project);
    Paragraph::new(lines)
        .scroll((scroll.min(usize::from(u16::MAX)) as u16, 0))
        .block(Block::new().borders(Borders::RIGHT).title(truncate(&title, usize::from(rect.width))))
}

const LABEL_WIDTH: usize = 15;

/// Details of the selected row (or the edit form) in a box to the right of
/// the sidebar, level with the row. Returns where the cursor goes while a
/// field is being typed.
fn info_panel(
    frame: &mut Frame,
    app: &App,
    rows: &[Row],
    sidebar: Rect,
    scroll: usize,
    bottom: u16,
) -> Option<(u16, u16)> {
    let selected = app.selected_row();
    let (target, edit) = match &app.mode {
        Mode::Edit { target, field, input, error, .. } => (*target, Some((*field, input.as_deref(), error.as_deref()))),
        _ => (*rows.get(selected)?, None),
    };
    let label = |text: &str| Span::styled(format!("{text:<LABEL_WIDTH$}"), Style::new().fg(Color::DarkGray));
    let mut lines = Vec::new();
    let mut cursor_line = None;
    for (i, field) in app.fields(target).iter().enumerate() {
        let current = edit.is_some_and(|(f, ..)| f == i);
        let typing = edit.and_then(|(_, input, _)| input).filter(|_| current);
        let mut style = Style::new();
        if current && typing.is_none() {
            style = style.add_modifier(Modifier::REVERSED);
        }
        if let Some(text) = typing {
            cursor_line = Some((lines.len(), LABEL_WIDTH + display_width(text)));
        }
        let value = typing.map_or(field.value.as_str(), |t| t);
        lines.push(Line::from(vec![label(field.label), Span::styled(value.to_string(), style)]));
    }
    if let Some((_, _, Some(error))) = edit {
        lines.push(Line::styled(error.to_string(), Style::new().fg(Color::Red)));
    }
    lines.push(Line::default());
    let config = app.config_of(target);
    match target {
        Row::Session { .. } => {
            let s = app.row_session(target)?;
            let status = match &s.status {
                Status::Pending => "not started (lazy)".to_string(),
                Status::Running => "running".to_string(),
                Status::Exited(why) => format!("exited: {why}"),
                Status::Failed(why) => format!("failed: {why}"),
            };
            lines.push(Line::from(vec![label("Status"), Span::raw(status)]));
            lines.push(Line::from(vec![label("Config"), Span::raw(config.file.clone())]));
        }
        Row::Folder(i) => {
            let Item::Folder(f) = &app.items[i] else { return None };
            lines.push(Line::from(vec![label("Config"), Span::raw(config.file.clone())]));
            lines.push(Line::from(label(&format!("{} terminal(s)", f.sessions.len()))));
            for s in &f.sessions {
                let (glyph, color) = status_glyph(&s.status);
                lines.push(Line::from(vec![
                    Span::styled(format!(" {glyph} "), Style::new().fg(color)),
                    Span::raw(s.tab.name.clone()),
                ]));
            }
        }
        Row::Config(i) => {
            let count = app.config_sessions(i).count();
            lines.push(Line::from(vec![label("File"), Span::raw(config.file.clone())]));
            lines.push(Line::from(vec![label("Terminals"), Span::raw(count.to_string())]));
            if i > 0 {
                lines.push(Line::styled(
                    "Key, sidebar and icons only apply when it overrides.",
                    Style::new().fg(Color::DarkGray),
                ));
            }
        }
    }
    if edit.is_some() {
        lines.push(Line::styled("Enter: change  j/k: field  Esc: back", Style::new().fg(Color::DarkGray)));
    }

    // Overlap the sidebar's right border so the panel hangs off it.
    let x = sidebar.x + sidebar.width - 1;
    let right = frame.area().x + frame.area().width;
    let widest = lines.iter().map(Line::width).max().unwrap_or(0) + 2;
    let width = (widest.clamp(30, 64) as u16).min(right.saturating_sub(x));
    let height = (lines.len() as u16 + 2).min(bottom.saturating_sub(sidebar.y));
    if width < 20 || height < 3 {
        return None;
    }
    // Level with the selected row: title, gap line, then the rows.
    let row_y = sidebar.y + (2 + selected).saturating_sub(scroll) as u16;
    let y = row_y.min(bottom.saturating_sub(height)).max(sidebar.y);
    let rect = Rect { x, y, width, height };
    let title = match target {
        Row::Config(_) => format!(" Config {} ", app.row_name(target)),
        Row::Folder(_) => format!(" Folder {} ", app.row_name(target)),
        Row::Session { .. } => format!(" {} ", app.row_name(target)),
    };
    let block = Block::bordered().border_type(BorderType::Rounded).title(truncate(&title, usize::from(width) - 2));
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
    let (line, col) = cursor_line?;
    let (cx, cy) = (rect.x + 1 + col as u16, rect.y + 1 + line as u16);
    (cx < rect.x + rect.width - 1 && cy < rect.y + rect.height - 1).then_some((cx, cy))
}

/// The startup question when several configurations set `override`: a box
/// in the middle of the screen listing their files.
pub fn draw_picker(frame: &mut Frame, files: &[String], selected: usize) {
    let area = frame.area();
    let mut lines = vec![
        Line::raw("Several configs have \"override\" set."),
        Line::raw("Which one do you want to use?"),
        Line::default(),
    ];
    for (i, file) in files.iter().enumerate() {
        let style = if i == selected { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
        let marker = if i == selected { '>' } else { ' ' };
        lines.push(Line::styled(format!("{marker} {file}"), style));
    }
    lines.push(Line::default());
    lines.push(Line::styled("j/k: select  Enter: open  Esc: quit", Style::new().fg(Color::DarkGray)));
    let width = (lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4).min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let rect = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
    frame.render_widget(Clear, rect);
    let block = Block::bordered().border_type(BorderType::Rounded).title(" ide ");
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

/// The notice listing configs that could not be loaded, drawn centered
/// before the app starts.
pub fn draw_skipped(frame: &mut Frame, errors: &[String]) {
    let area = frame.area();
    let mut lines = vec![
        Line::raw(if errors.len() == 1 {
            "A config could not be loaded:"
        } else {
            "Some configs could not be loaded:"
        }),
        Line::default(),
    ];
    lines.extend(errors.iter().map(|e| Line::styled(format!("• {e}"), Style::new().fg(Color::Red))));
    lines.push(Line::default());
    lines.push(Line::raw("ide opens without them; fix them and restart ide to load them."));
    lines.push(Line::raw("Saving over a broken file asks first."));
    lines.push(Line::default());
    lines.push(Line::styled("any key: continue  Esc: quit", Style::new().fg(Color::DarkGray)));
    let inner = area.width.saturating_sub(4).clamp(1, 76);
    let width = (lines.iter().map(Line::width).max().unwrap_or(0) as u16).min(inner);
    // Long errors wrap; count the rows each line takes at this width.
    // Word wrapping can take a row more than the plain count.
    let rows: u16 = lines
        .iter()
        .map(|l| match (l.width() as u16).max(1).div_ceil(width) {
            1 => 1,
            n => n + 1,
        })
        .sum();
    let (width, height) = ((width + 4).min(area.width), (rows + 2).min(area.height));
    let rect = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
    frame.render_widget(Clear, rect);
    let block = Block::bordered().border_type(BorderType::Rounded).title(" ide ").padding(Padding::horizontal(1));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), rect);
}

/// The badge and label shown before the text being typed into a prompt.
fn prompt_labels(prompt: Prompt) -> (&'static str, &'static str) {
    match prompt {
        Prompt::NewFolder => (" NEW FOLDER ", " Name: "),
        Prompt::NewConfig => (" NEW CONFIG ", " Name (saved as ide.<name>.json): "),
        Prompt::Save => (" SAVE ", " Save as ./"),
    }
}

fn status_line(app: &App) -> Line<'_> {
    let badge = |text: &'static str, color| {
        Span::styled(text, Style::new().fg(Color::Black).bg(color).add_modifier(Modifier::BOLD))
    };
    let key = app.nav_key().to_string();
    let session = app.active_session();
    match &app.mode {
        Mode::Terminal => {
            let state = match &session.status {
                Status::Running => String::new(),
                Status::Pending => " · lazy, not started".into(),
                Status::Exited(why) => format!(" · exited: {why} · {key} r: restart"),
                Status::Failed(why) => format!(" · failed: {why} · {key} r: restart"),
            };
            Line::from(vec![
                badge(" TERMINAL ", Color::Blue),
                Span::raw(format!(" {} · {key}: navigate{state}", session.tab.name)),
            ])
        }
        Mode::Prompt { prompt, text, error, .. } => {
            let (title, label) = prompt_labels(*prompt);
            let hint = match error {
                Some(e) => Span::styled(format!("  {e}"), Style::new().fg(Color::Red)),
                None => Span::raw("  Enter: ok  Esc: cancel"),
            };
            Line::from(vec![badge(title, Color::Magenta), Span::raw(format!("{label}{text}")), hint])
        }
        Mode::Edit { input, .. } => {
            let hint = match (&app.message, input) {
                (Some(message), _) => format!(" {message}"),
                (None, Some(_)) => " Enter: save  Esc: cancel  Ctrl+U: clear".into(),
                (None, None) => " j/k: field  Enter/Space: change  Esc: back".into(),
            };
            Line::from(vec![badge(" EDIT ", Color::Cyan), Span::raw(hint)])
        }
        Mode::Navigation { selected, confirm: Some(confirm) } => {
            let row = app.rows().get(*selected).copied();
            let name = row.map_or("", |r| app.row_name(r));
            let running = |sessions: &mut dyn Iterator<Item = &crate::session::Session>| {
                sessions.filter(|s| s.is_running()).count()
            };
            let question = match (confirm, row) {
                (Confirm::Close, Some(Row::Folder(i))) => {
                    let n = match &app.items[i] {
                        Item::Folder(f) => running(&mut f.sessions.iter()),
                        _ => 0,
                    };
                    format!("Close folder {name:?} and stop {n} running session(s)?")
                }
                (Confirm::Close, Some(Row::Config(i))) => {
                    let n = running(&mut app.config_sessions(i));
                    format!("Close config {name:?} for this run and stop {n} running session(s)?")
                }
                (Confirm::Close, _) => format!("Close running {name:?}?"),
                (Confirm::Restart, _) => format!("Restart running {name:?}?"),
                (Confirm::Overwrite(file), _) => format!("Overwrite ./{file}?"),
                (Confirm::Quit, _) => {
                    let n = running(&mut app.sessions());
                    format!("Quit ide and stop {n} running session(s)?")
                }
            };
            Line::from(vec![badge(" CONFIRM ", Color::Red), Span::raw(format!(" {question} y: yes  n/Esc: no"))])
        }
        Mode::Navigation { .. } => Line::from(vec![
            badge(" NAVIGATE ", Color::Yellow),
            match &app.message {
                Some(message) => Span::raw(format!(" {message}")),
                None => Span::raw(
                    " j/k: move  h/l: config  Enter/1-9: open/fold  n/f/N: new shell/folder/config  c: edit  \
                     o: config settings  x: close  r: restart  d/y/p/P: cut/copy/paste  z: lazy  s: save  \
                     b: sidebar  q: quit  Esc: back",
                ),
            },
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
