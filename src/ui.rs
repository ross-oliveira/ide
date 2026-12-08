//! Layout and rendering.

use crate::app::{App, Clipboard, Confirm, EntryKind, Float, Item, Mode, Prompt, Row, RowKind};
use crate::click::Click;
use crate::config::{self, RunIn};
use crate::scripts;
use crate::select::Select;
use crate::session::Status;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};
use unicode_width::UnicodeWidthChar;
use unicode_width::UnicodeWidthStr;

pub const SIDEBAR_WIDTH: u16 = 22;
/// The sidebar is only docked when the terminal keeps at least this many
/// columns; otherwise it is hidden (and shown as an overlay while navigating).
pub const MIN_CONTENT_WIDTH: u16 = 20;
/// Likewise for a bar: the rows the content must keep.
pub const MIN_CONTENT_HEIGHT: u16 = 5;

pub struct Layout {
    pub content: Rect,
    /// The docked tab list (sidebar or bar), if shown.
    pub tabs: Option<Rect>,
    /// Where the tab list goes over the content when it is not docked.
    pub overlay: Rect,
    pub status: Rect,
}

/// Splits the screen. A docked top or bottom bar is two lines: a rule next
/// to the content, and the mode badge with the tabs, which takes the place
/// of the status line.
pub fn layout(area: Rect, visible: bool, position: config::Layout) -> Layout {
    if position.is_bar() && visible && area.height >= 2 + MIN_CONTENT_HEIGHT {
        let top = position == config::Layout::Top;
        // An empty line keeps the bar's rule apart from the content.
        let height = 3;
        let tabs = Rect { y: if top { area.y } else { area.y + area.height - height }, height, ..area };
        let status = Rect { y: if top { area.y } else { area.y + area.height - 1 }, height: 1, ..area };
        let content = Rect { y: if top { area.y + height } else { area.y }, height: area.height - height, ..area };
        return Layout { content, tabs: Some(tabs), overlay: tabs, status };
    }
    let status_height = u16::from(area.height >= 2);
    let main = Rect { height: area.height - status_height, ..area };
    let status = Rect { y: area.y + main.height, height: status_height, ..area };
    if position.is_bar() {
        // Hidden or no room: shown over the content while navigating, by the
        // status line.
        let height = 2.min(main.height);
        let y = if position == config::Layout::Top { main.y } else { main.y + main.height - height };
        return Layout { content: main, tabs: None, overlay: Rect { y, height, ..main }, status };
    }
    let width = SIDEBAR_WIDTH.min(main.width);
    let x = if position == config::Layout::Right { main.x + main.width - width } else { main.x };
    let tabs = Rect { x, width, ..main };
    if !(visible && main.width >= SIDEBAR_WIDTH + MIN_CONTENT_WIDTH) {
        return Layout { content: main, tabs: None, overlay: tabs, status };
    }
    let content = match position {
        config::Layout::Right => Rect { width: main.width - tabs.width, ..main },
        _ => Rect { x: main.x + tabs.width, width: main.width - tabs.width, ..main },
    };
    Layout { content, tabs: Some(tabs), overlay: tabs, status }
}

/// PTY size (rows, cols) for a content area, never zero.
pub fn pty_size(content: Rect) -> (u16, u16) {
    (content.height.max(1), content.width.max(1))
}

/// The float's box in `bounds`: 90% of the width and 85% of the height,
/// centered, but no smaller than 20 x 5 where there is room.
pub fn float_rect(bounds: Rect) -> Rect {
    let width = (u32::from(bounds.width) * 9 / 10) as u16;
    let height = (u32::from(bounds.height) * 85 / 100) as u16;
    let (width, height) = (width.max(bounds.width.min(20)), height.max(bounds.height.min(5)));
    Rect { x: bounds.x + (bounds.width - width) / 2, y: bounds.y + (bounds.height - height) / 2, width, height }
}

/// The float's screen: its box without the border.
pub fn float_inner(outer: Rect) -> Rect {
    outer.inner(Margin::new(1, 1))
}

/// The float: its program's screen in a box titled with its name, and why
/// it stopped once it has.
fn draw_float(frame: &mut Frame, f: &Float, outer: Rect) {
    let s = &f.session;
    let (title, color) = match &s.status {
        Status::Exited(why) | Status::Failed(why) => (format!(" {} · {why} · any key closes ", s.tab.name), Color::Red),
        _ => (format!(" {} ", s.tab.name), Color::Cyan),
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(truncate(&title, usize::from(outer.width.saturating_sub(2))));
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);
    render_screen(s.parser.screen(), float_inner(outer), frame.buffer_mut());
}

pub fn draw(frame: &mut Frame, app: &App) {
    if let Mode::Select { select, .. } = &app.mode {
        draw_select(frame, app, select);
        return;
    }
    if let Mode::Click { click, .. } = &app.mode {
        draw_click(frame, app, click);
        return;
    }
    let area = frame.area();
    let l = app.areas(area);
    render_screen(app.active_session().parser.screen(), l.content, frame.buffer_mut());

    let navigating = app.mode != Mode::Terminal;
    let running = matches!(app.mode, Mode::Run { .. } | Mode::Launch { .. });
    // While navigating, the tab list and info panel go over the float.
    let float = app.float_shown().map(|f| (f, app.float_outer(area)));
    if let Some((f, outer)) = float.filter(|_| navigating) {
        draw_float(frame, f, outer);
    }
    let tabs = l.tabs.or_else(|| navigating.then_some(l.overlay));
    let rows = app.rows();
    let mut cursor = None;
    // A docked bar's tab line doubles as the status line, except while a
    // prompt, form or question needs it.
    let merged = app.layout().is_bar() && l.tabs.is_some();
    let status_needed = matches!(app.mode, Mode::Prompt { .. } | Mode::Edit { .. })
        || running
        || matches!(app.mode, Mode::Navigation { confirm: Some(_), .. });
    if let Some(rect) = tabs {
        frame.render_widget(Clear, rect);
        let anchor = if app.layout().is_bar() {
            bar(frame, app, &rows, rect, merged)
        } else {
            let scroll = sidebar_scroll(app, &rows, rect);
            frame.render_widget(sidebar_widget(app, &rows, rect, scroll), rect);
            // Level with the selected row: title, gap line, then the rows.
            let y = rect.y + (2 + app.selected_row()).saturating_sub(scroll) as u16;
            match app.layout() {
                config::Layout::Right => Anchor::Left { x: rect.x, y },
                _ => Anchor::Right { x: rect.x + rect.width - 1, y },
            }
        };
        // While the float is shown, x and m act on it, not on the selected row.
        if navigating && !running && float.is_none() {
            // The panel may cover the content, not a bar or the status line.
            let bounds = if merged { l.content } else { Rect { height: l.status.y - area.y, ..area } };
            cursor = info_panel(frame, app, &rows, anchor, bounds);
        }
    }
    if let Some((f, outer)) = float.filter(|_| !navigating) {
        draw_float(frame, f, outer);
    }
    if !merged || status_needed {
        frame.render_widget(Clear, l.status);
        frame.render_widget(Paragraph::new(status_line(app)), l.status);
    }
    // The Run window and form go over everything but the status line.
    let above = Rect { height: l.status.y.saturating_sub(area.y), ..area };
    let window = if merged { l.content } else { above };
    match &app.mode {
        Mode::Run { cursor: at, filter, typing, .. } => cursor = draw_run(frame, app, window, *at, filter, *typing),
        Mode::Launch { id, field, values, run, input, .. } => {
            cursor = draw_launch(frame, app, window, id, *field, values, *run, input.as_deref());
        }
        _ => {}
    }

    if let Mode::Navigation { confirm: Some(Confirm::Overwrite { file, diff }), .. } = &app.mode {
        // Over everything but the status line, which asks the question.
        let above = Rect { height: l.status.y.saturating_sub(area.y), ..area };
        let bounds = if merged { l.content } else { above };
        draw_diff(frame, file, diff, bounds);
    }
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
    let (screen, content) = match float {
        Some((f, outer)) => (f.session.parser.screen(), float_inner(outer)),
        None => (app.active_session().parser.screen(), l.content),
    };
    let (row, col) = screen.cursor_position();
    let running = float.is_none_or(|(f, _)| f.session.is_running());
    if app.mode == Mode::Terminal && running && !screen.hide_cursor() && row < content.height && col < content.width {
        frame.set_cursor_position((content.x + col, content.y + row));
    }
}

/// The Run window: popups, then scripts, then what the selected one runs.
/// Returns where the cursor goes while the filter is typed.
fn draw_run(frame: &mut Frame, app: &App, bounds: Rect, at: usize, filter: &str, typing: bool) -> Option<(u16, u16)> {
    let entries = app.run_list(filter);
    let dim = Style::new().fg(Color::DarkGray);
    let width = usize::from(bounds.width.saturating_sub(4)).min(76);
    let mut head = Vec::new();
    let mut cursor = None;
    if typing || !filter.is_empty() {
        if typing {
            cursor = Some((0, 1 + display_width(filter)));
        }
        head.push(Line::from(vec![Span::styled("/", Style::new().fg(Color::Yellow)), Span::raw(filter.to_string())]));
        head.push(Line::default());
    }
    let mut list = Vec::new();
    let mut focus = 0;
    let mut section = None;
    for (i, e) in entries.iter().enumerate() {
        let popup = matches!(e.kind, EntryKind::Popup { .. });
        if section != Some(popup) {
            section = Some(popup);
            let title = if popup { "Popups" } else { "Scripts" };
            list.push(Line::styled(title, Style::new().add_modifier(Modifier::BOLD)));
        }
        if i == at {
            focus = list.len();
        }
        let right = match &e.problem {
            Some(problem) => problem.clone(),
            None => e.key.map(|k| k.to_string()).unwrap_or_default(),
        };
        let right = truncate(&right, width.saturating_sub(16));
        let name_width = width.saturating_sub(4 + display_width(&right));
        let name = truncate(&e.name, name_width);
        let pad = " ".repeat(name_width.saturating_sub(display_width(&name)) + 2);
        let style = if i == at { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
        let (name_style, right_style) = match e.problem {
            Some(_) => (style.fg(Color::DarkGray), Style::new().fg(Color::Red)),
            None => (style, Style::new().fg(Color::Yellow)),
        };
        list.push(Line::from(vec![
            Span::raw(if i == at { "> " } else { "  " }),
            Span::styled(name, name_style),
            Span::raw(pad),
            Span::styled(right, right_style),
        ]));
    }
    if entries.is_empty() && filter.is_empty() {
        list.push(Line::styled("Nothing to run yet. Add \"popups\" to ide.json,", dim));
        list.push(Line::styled(format!("or executable files to ./{}/.", scripts::DIR), dim));
    } else if entries.is_empty() {
        list.push(Line::styled("Nothing matches.", dim));
    }
    let mut details = vec![Line::default()];
    if let Some(e) = entries.get(at) {
        if !e.description.is_empty() {
            details.push(Line::raw(truncate(&e.description, width)));
        }
        let what = match &e.kind {
            EntryKind::Popup { command, .. } => command.clone(),
            EntryKind::Script { file } => format!("./{}/{file}", scripts::DIR),
        };
        details.push(Line::styled(truncate(&what, width), Style::new().fg(Color::Cyan)));
        if !e.vars.is_empty() {
            let names: Vec<&str> = e.vars.iter().map(|v| v.name.as_str()).collect();
            details.push(Line::styled(truncate(&format!("Asks for {}", names.join(", ")), width), dim));
        }
        let place = match e.run {
            RunIn::Float => "a float",
            RunIn::Folder => "a new terminal",
        };
        details.push(Line::styled(format!("Runs in {place} unless you choose otherwise"), dim));
        details.push(Line::default());
    }
    details.push(Line::styled(
        if typing {
            "type to filter  ↑/↓: move  Enter: open  Esc: clear"
        } else {
            "j/k: move  Enter: open  /: filter  Esc: back"
        },
        dim,
    ));
    // The list scrolls to keep the selection in view.
    let room = usize::from(bounds.height.saturating_sub(2)).saturating_sub(head.len() + details.len()).max(1);
    let scroll = (focus + 1).saturating_sub(room).min(list.len().saturating_sub(room));
    let mut lines = head;
    lines.extend(list.into_iter().skip(scroll).take(room));
    lines.extend(details);
    centered_box(frame, " Run ", lines, bounds, cursor)
}

/// The launch form of a popup or script: its variables, where it runs, the
/// Run button, and the command it would run. Returns where the cursor goes
/// while a value is typed.
#[allow(clippy::too_many_arguments)]
fn draw_launch(
    frame: &mut Frame,
    app: &App,
    bounds: Rect,
    id: &str,
    field: usize,
    values: &[String],
    run: RunIn,
    input: Option<&str>,
) -> Option<(u16, u16)> {
    let entry = app.run_entries().into_iter().find(|e| e.id == id)?;
    let dim = Style::new().fg(Color::DarkGray);
    let width = usize::from(bounds.width.saturating_sub(4)).min(76);
    let label_width = entry.vars.iter().map(|v| display_width(&v.label)).chain([6]).max().unwrap_or(6).min(24) + 2;
    let label = |text: &str| {
        let text = truncate(text, label_width - 2);
        Span::styled(format!("{text}{}", " ".repeat(label_width - display_width(&text))), dim)
    };
    let current = |i: usize| {
        if i == field && input.is_none() { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() }
    };
    let mut lines = Vec::new();
    if !entry.description.is_empty() {
        lines.push(Line::raw(truncate(&entry.description, width)));
        lines.push(Line::default());
    }
    let mut cursor = None;
    for (i, (var, value)) in entry.vars.iter().zip(values).enumerate() {
        let shown = match input.filter(|_| i == field) {
            Some(text) => {
                cursor = Some((lines.len(), label_width + display_width(text)));
                text.to_string()
            }
            None if var.boolean => if value == "true" { "[x]" } else { "[ ]" }.into(),
            None if !var.choices.is_empty() => format!("‹{value}›"),
            None => value.clone(),
        };
        lines.push(Line::from(vec![label(&var.label), Span::styled(shown, current(i))]));
    }
    if !entry.vars.is_empty() {
        lines.push(Line::default());
    }
    let vars = entry.vars.len();
    let place = match (run, app.scripts_folder()) {
        (RunIn::Float, _) => " over the current tab".to_string(),
        (RunIn::Folder, "") => " a new terminal at the end of the config".to_string(),
        (RunIn::Folder, folder) => format!(" a new terminal in {folder}"),
    };
    let target = if run == RunIn::Float { "‹Float›" } else { "‹Folder›" };
    lines.push(Line::from(vec![label("Run in"), Span::styled(target, current(vars)), Span::styled(place, dim)]));
    lines.push(Line::default());
    lines.push(Line::from(vec![
        label(""),
        Span::styled("[r] ", Style::new().fg(Color::Yellow)),
        Span::styled("Run", current(vars + 1)),
    ]));
    lines.push(Line::default());
    let command = app.preview_command(&entry, values);
    lines.push(Line::styled(truncate(&format!("$ {command}"), width), Style::new().fg(Color::Cyan)));
    lines.push(Line::default());
    lines.push(Line::styled(
        if input.is_some() {
            "Enter: set  Esc: cancel  Ctrl+U: clear"
        } else {
            "j/k: choose  Enter/Space: change  r: run  Esc: back"
        },
        dim,
    ));
    centered_box(frame, &format!(" Run {} ", entry.name), lines, bounds, cursor)
}

/// A box with the lines, centered in `bounds`. `cursor` (line, column of
/// the text) becomes a screen position, if it is inside.
fn centered_box(
    frame: &mut Frame,
    title: &str,
    lines: Vec<Line>,
    bounds: Rect,
    cursor: Option<(usize, usize)>,
) -> Option<(u16, u16)> {
    let widest = lines.iter().map(Line::width).max().unwrap_or(0).max(display_width(title));
    let width = (widest as u16 + 4).clamp(44.min(bounds.width), bounds.width);
    let height = (lines.len() as u16 + 2).min(bounds.height);
    if width < 10 || height < 3 {
        return None;
    }
    let rect =
        Rect { x: bounds.x + (bounds.width - width) / 2, y: bounds.y + (bounds.height - height) / 2, width, height };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(truncate(title, usize::from(width) - 2))
        .padding(Padding::horizontal(1));
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
    let (line, col) = cursor?;
    let (x, y) = (rect.x + 2 + col as u16, rect.y + 1 + line as u16);
    (x < rect.x + rect.width - 1 && y < rect.y + rect.height - 1).then_some((x, y))
}

/// Select mode: the frozen screen with the selection shown reversed, and
/// the status line.
fn draw_select(frame: &mut Frame, app: &App, select: &Select) {
    let area = frame.area();
    let l = app.areas(area);
    let shot = &select.snapshot;
    let (width, height) = draw_snapshot(frame, shot);
    let buf = frame.buffer_mut();
    for (line, &y) in select.rows.iter().enumerate() {
        let Some(range) = select.highlight(line).filter(|_| y < height) else { continue };
        for x in range.start..range.end.min(width) {
            buf[(area.x + x, area.y + y)].modifier.toggle(Modifier::REVERSED);
        }
    }
    if l.status.height > 0 {
        frame.render_widget(Clear, l.status);
        frame.render_widget(Paragraph::new(status_line(app)), l.status);
    }
    if let Some((_, text)) = &select.prompt {
        let col = display_width(select.mode_name()) + 2 + display_width(text);
        if l.status.height > 0 && col < usize::from(l.status.width) {
            frame.set_cursor_position((l.status.x + col as u16, l.status.y));
        }
        return;
    }
    let (x, y) = select.cursor_xy();
    if x < width && y < height {
        frame.set_cursor_position((area.x + x, area.y + y));
    }
}

/// Draws a frozen screen; returns the size of the part that fits.
fn draw_snapshot(frame: &mut Frame, shot: &Buffer) -> (u16, u16) {
    let area = frame.area();
    let (width, height) = (area.width.min(shot.area.width), area.height.min(shot.area.height));
    let buf = frame.buffer_mut();
    for y in 0..height {
        for x in 0..width {
            buf[(area.x + x, area.y + y)] = shot[(shot.area.x + x, shot.area.y + y)].clone();
        }
    }
    (width, height)
}

/// Click mode: the frozen screen with its links underlined, the selected
/// one reversed.
fn draw_click(frame: &mut Frame, app: &App, click: &Click) {
    let area = frame.area();
    let l = app.areas(area);
    let (width, height) = draw_snapshot(frame, &click.snapshot);
    let buf = frame.buffer_mut();
    for (i, link) in click.links.iter().enumerate() {
        for (y, xs) in &link.cells {
            for x in xs.start..xs.end.min(width) {
                if *y >= height {
                    continue;
                }
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.modifier.insert(Modifier::UNDERLINED);
                if i == click.selected {
                    cell.modifier.toggle(Modifier::REVERSED);
                }
            }
        }
    }
    if l.status.height > 0 {
        frame.render_widget(Clear, l.status);
        frame.render_widget(Paragraph::new(status_line(app)), l.status);
    }
}

/// The status line of click mode: the selected link in full, or a message,
/// then the keys.
fn click_status<'a>(click: &Click, badge: Span<'a>) -> Line<'a> {
    let dim = Style::new().fg(Color::DarkGray);
    let mut spans = vec![badge];
    if let Some(message) = &click.message {
        spans.push(Span::raw(format!(" {message}")));
        spans.push(Span::styled("  Esc: back", dim));
    } else if let Some(link) = click.links.get(click.selected) {
        let kind = match link.kind {
            crate::click::Kind::Hyperlink => " link",
            _ => "",
        };
        spans.push(Span::raw(format!(" {}/{}{kind} ", click.selected + 1, click.links.len())));
        spans.push(Span::styled(link.target.clone(), Style::new().fg(Color::Cyan)));
        spans.push(Span::styled("  j/k: move  Enter: open  y: copy  Esc: back", dim));
    }
    Line::from(spans)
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
    // Columns beside the border.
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
    // The border faces the content.
    let border = if app.layout() == config::Layout::Right { Borders::LEFT } else { Borders::RIGHT };
    Paragraph::new(lines)
        .scroll((scroll.min(usize::from(u16::MAX)) as u16, 0))
        .block(Block::new().borders(border).title(truncate(&title, usize::from(rect.width))))
}

/// Drops the first `skip` columns of a run of styled text.
fn skip_columns(parts: Vec<(String, Style)>, mut skip: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (text, style) in parts {
        if skip == 0 {
            out.push(Span::styled(text, style));
            continue;
        }
        let mut kept = String::new();
        for c in text.chars() {
            if skip > 0 {
                skip = skip.saturating_sub(c.width().unwrap_or(0));
            } else {
                kept.push(c);
            }
        }
        if !kept.is_empty() {
            out.push(Span::styled(kept, style));
        }
    }
    out
}

/// The worst state among sessions, for the hints at the ends of a bar: a
/// failed or exited session in a configuration that is not shown.
fn trouble<'a>(sessions: impl Iterator<Item = &'a crate::session::Session>) -> Option<(char, Color)> {
    let mut worst = None;
    for s in sessions {
        match s.status {
            Status::Failed(_) => return Some(status_glyph(&s.status)),
            Status::Exited(_) => worst = Some(status_glyph(&s.status)),
            _ => {}
        }
    }
    worst
}

/// What the rule of a docked bar says between its ends: a message, why the
/// active session stopped, or the keys.
fn rule_text(app: &App) -> String {
    if let Some(message) = &app.message {
        return message.clone();
    }
    let key = app.nav_key().to_string();
    let select = app.select_key();
    match &app.mode {
        Mode::Terminal if app.float.is_some() => float_note(app),
        Mode::Terminal => match &app.active_session().status {
            Status::Exited(why) | Status::Failed(why) => {
                format!("{} stopped: {why} · {key} r: restart", app.active_session().tab.name)
            }
            _ => format!("ide · {} · {key}: navigate · {select}: select · {}: links", app.project, app.click_key()),
        },
        _ => format!(
            "h/l: move  j/k: config  Enter/1-9: open  n: new terminal  f: new folder  c: config  s: save  b: hide  \
             o: run  {select}: select text  {}: open links  q: quit",
            app.click_key()
        ),
    }
}

/// What the status line says about the float in Terminal mode.
fn float_note(app: &App) -> String {
    let Some(f) = &app.float else { return String::new() };
    let key = app.nav_key();
    let name = &f.session.tab.name;
    let shows = app
        .run_entries()
        .into_iter()
        .find(|e| e.id == f.id)
        .and_then(|e| e.key)
        .map_or_else(|| format!("{key} o, Enter"), |k| k.to_string());
    match &f.session.status {
        Status::Exited(why) | Status::Failed(why) if f.hidden => {
            format!("{name} (hidden) stopped: {why} · {shows}: show it")
        }
        Status::Exited(why) | Status::Failed(why) => format!("{name} stopped: {why} · any key closes it"),
        _ if f.hidden => format!("{name} runs hidden · {shows}: show it"),
        _ => format!("{name} · {key}: navigate, then x: close  m: move to a terminal"),
    }
}

/// The TERMINAL or NAVIGATE badge.
fn mode_badge(app: &App) -> Span<'static> {
    let (text, color) = match app.mode {
        Mode::Terminal => (" TERMINAL ", Color::Blue),
        Mode::Run { .. } | Mode::Launch { .. } => (" RUN ", Color::Green),
        _ => (" NAVIGATE ", Color::Yellow),
    };
    Span::styled(text, Style::new().fg(Color::Black).bg(color).add_modifier(Modifier::BOLD))
}

/// Draws the tab list as a bar of two lines: a rule next to the content and
/// a line with the tabs of one configuration, the one holding the selection
/// (or the active session). The rule's ends name the previous and next
/// configurations, reached with k and j. Folders show their open contents in
/// brackets. When `merged`, the tab line also is the status line and starts
/// with the mode badge. Returns where the info panel hangs from.
fn bar(frame: &mut Frame, app: &App, rows: &[Row], rect: Rect, merged: bool) -> Anchor {
    let top = app.layout() == config::Layout::Top;
    // A docked bottom bar starts with its empty line.
    let bottom_y = rect.y + rect.height.saturating_sub(1);
    let (line_y, rule_y) = if top { (rect.y, rect.y + 1) } else { (bottom_y, bottom_y.saturating_sub(1)) };
    // The panel goes beside the rule, leaving its hints and messages visible.
    let anchor = |x| {
        if top {
            Anchor::Below { x, y: rect.y + rect.height }
        } else {
            Anchor::Above { x, y: rect.y.saturating_sub(1) }
        }
    };
    if rect.height < 2 {
        return anchor(rect.x);
    }
    let inner = Rect { y: line_y, height: 1, ..rect };

    let selected = selected_row(app);
    let focus = selected.unwrap_or_else(|| app.active_row(rows));
    let nav = app.nav_rows(rows);
    let shown = nav.get(focus).map_or(0, |r| r.config);
    let starts = app.config_starts();
    let name = |c: usize| match &app.items[starts[c]] {
        Item::Config(h) if c == 0 && h.file == config::FILE_NAME => "main",
        Item::Config(h) => h.title(),
        _ => "",
    };
    let dim = Style::new().fg(Color::DarkGray);

    // The rule: "─ 0 ‹ main ✗ ── text ── local › 9 ─", with a glyph when a
    // session on that side failed or exited.
    let mut left: Vec<(String, Style)> = vec![("─".into(), dim)];
    if shown > 0 {
        left.push((format!(" ‹ {}", name(shown - 1)), dim));
        if let Some((glyph, color)) = trouble(starts[..shown].iter().flat_map(|&s| app.config_sessions(s))) {
            left.push((format!(" {glyph}"), Style::new().fg(color)));
        }
        left.push((" ─".into(), dim));
    }
    let mut right: Vec<(String, Style)> = Vec::new();
    if shown + 1 < starts.len() {
        right.push((" ".into(), dim));
        if let Some((glyph, color)) = trouble(starts[shown + 1..].iter().flat_map(|&s| app.config_sessions(s))) {
            right.push((format!("{glyph} "), Style::new().fg(color)));
        }
        right.push((format!("{} › ", name(shown + 1)), dim));
    }
    right.push(("─".into(), dim));
    let ends = |parts: &[(String, Style)]| parts.iter().map(|(t, _)| t.width()).sum::<usize>();
    let fill = usize::from(rect.width).saturating_sub(ends(&left) + ends(&right));
    let text = truncate(&rule_text(app), fill.saturating_sub(4));
    let text_style = if app.message.is_some() { Style::new() } else { dim };
    let mut rule: Vec<Span> = left.into_iter().map(|(t, s)| Span::styled(t, s)).collect();
    rule.push(Span::styled(" ", dim));
    rule.push(Span::styled(text.clone(), text_style));
    rule.push(Span::styled(format!(" {}", "─".repeat(fill.saturating_sub(text.width() + 2))), dim));
    rule.extend(right.into_iter().map(|(t, s)| Span::styled(t, s)));
    frame.render_widget(Paragraph::new(Line::from(rule)), Rect { y: rule_y, height: 1, ..rect });

    // The configuration's own name, then its tabs.
    let mut parts: Vec<(String, Style)> = Vec::new();
    let columns = |parts: &[(String, Style)]| parts.iter().map(|(t, _)| t.width()).sum::<usize>();
    let mut focus_span = None;
    if starts.len() > 1 {
        let divider = nav.iter().position(|r| r.config == shown && r.kind == RowKind::Config);
        let mut style = Style::new().add_modifier(Modifier::BOLD);
        if divider.is_some() && divider == selected {
            style = style.add_modifier(Modifier::REVERSED);
            focus_span = Some((0, name(shown).width()));
        }
        parts.push((name(shown).into(), style));
        parts.push((":".into(), dim));
    }
    let mut numbered = 0;
    let mut in_folder = false;
    for (r, &row) in rows.iter().enumerate() {
        if nav[r].config != shown || nav[r].kind == RowKind::Config {
            continue;
        }
        numbered += 1;
        let number = if numbered <= 9 { format!("{numbered} ") } else { String::new() };
        let child = matches!(row, Row::Session { child: Some(_), .. });
        if in_folder && !child {
            parts.push((" ]".into(), dim));
            in_folder = false;
        }
        // Two spaces between tabs, one after an opening bracket or the name.
        let opened = parts.last().is_some_and(|(t, _)| t == " [" || t == ":");
        if !parts.is_empty() {
            parts.push((if opened { " " } else { "  " }.into(), Style::new()));
        }
        let mut style = Style::new();
        if app.clipboard.is_some() && app.clipboard == app.row_key(row).map(Clipboard::Cut) {
            style = style.add_modifier(Modifier::DIM);
        }
        if selected == Some(r) {
            style = style.add_modifier(Modifier::REVERSED);
        }
        let start = columns(&parts);
        match row {
            Row::Folder(i) => {
                let Item::Folder(f) = &app.items[i] else { continue };
                if f.collapsed && f.sessions.iter().any(|s| s.id == app.active) {
                    style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
                let symbol = match (app.icons, f.collapsed) {
                    (true, true) => FOLDER_ICON,
                    (true, false) => FOLDER_OPEN_ICON,
                    (false, true) => "▸ ",
                    (false, false) => "▾ ",
                };
                parts.push((format!("{number}{symbol}"), style));
                parts.push((f.name.clone(), style.fg(Color::Cyan)));
                if r == focus {
                    focus_span = Some((start, columns(&parts)));
                }
                if !f.collapsed && !f.sessions.is_empty() {
                    parts.push((" [".into(), dim));
                    in_folder = true;
                }
            }
            Row::Session { .. } => {
                let Some(s) = app.row_session(row) else { continue };
                if s.id == app.active {
                    style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
                let icon = if app.icons { TERMINAL_ICON } else { "" };
                let (glyph, color) = status_glyph(&s.status);
                parts.push((format!("{number}{icon}{} ", s.tab.name), style));
                parts.push((glyph.to_string(), style.fg(color)));
                if r == focus {
                    focus_span = Some((start, columns(&parts)));
                }
            }
            Row::Config(_) => {}
        }
    }
    if in_folder {
        parts.push((" ]".into(), dim));
    }

    // The badge, then the tabs, scrolled sideways to keep the focused one
    // in view.
    let mut spans = Vec::new();
    if merged {
        spans.push(mode_badge(app));
    }
    let left_cols = spans.iter().map(Span::width).sum::<usize>();
    let room = usize::from(inner.width).saturating_sub(left_cols + 1);
    let offset = focus_span.map_or(0, |(start, end)| end.saturating_sub(room).min(start));
    spans.push(Span::raw(" "));
    spans.extend(skip_columns(parts, offset));
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
    let x = focus_span.map_or(0, |(start, _)| left_cols + 1 + start - offset);
    anchor(inner.x + x.min(usize::from(inner.width.saturating_sub(1))) as u16)
}

const LABEL_WIDTH: usize = 15;

/// Where the info panel hangs from: the point on the tab list's border next
/// to the selected row, and the side the panel goes.
#[derive(Clone, Copy)]
enum Anchor {
    /// Right of a left sidebar: the panel's left edge at `x`, top at `y`.
    Right { x: u16, y: u16 },
    /// Left of a right sidebar: the panel's right edge at `x`, top at `y`.
    Left { x: u16, y: u16 },
    /// Above a bottom bar: the panel's bottom edge at `y`, left edge at `x`.
    Above { x: u16, y: u16 },
    /// Below a top bar: the panel's top edge at `y`, left edge at `x`.
    Below { x: u16, y: u16 },
}

/// Details of the selected row (or the edit form) in a box hanging off the
/// tab list next to the row. Returns where the cursor goes while a field is
/// being typed.
fn info_panel(frame: &mut Frame, app: &App, rows: &[Row], anchor: Anchor, bounds: Rect) -> Option<(u16, u16)> {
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
    // A window's buttons follow its settings, one per line as j/k moves,
    // lined up with the values.
    if let Some((field, ..)) = edit {
        let fields = app.fields(target).len();
        for (i, button) in app.buttons(target).into_iter().enumerate() {
            let style = if field == fields + i { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
            lines.push(Line::from(vec![
                label(""),
                Span::styled(format!("[{}] ", button.key()), Style::new().fg(Color::Yellow)),
                Span::styled(button.label(), style),
            ]));
        }
        lines.push(Line::default());
    }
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
                    "Key, layout, tab list and icons only apply when it overrides.",
                    Style::new().fg(Color::DarkGray),
                ));
            }
        }
    }
    let hint = |text: &str| Line::styled(text.to_string(), Style::new().fg(Color::DarkGray));
    if edit.is_some() {
        lines.push(hint("j/k: choose  Enter: change or press  Esc: back"));
    } else {
        // The keys that act on the selected row, so the status line can
        // keep to the general ones.
        lines.push(Line::default());
        let first = match target {
            Row::Session { .. } => "e: edit  r: restart  x: close",
            Row::Folder(_) => "Enter: fold  e: edit  x: close",
            Row::Config(0) => "e: edit",
            Row::Config(_) => "e: edit  x: close",
        };
        lines.push(hint(first));
        lines.push(hint(match target {
            Row::Config(_) => "p/P: paste below/above",
            _ => "d/y: cut/copy  p/P: paste below/above",
        }));
    }

    // The panel overlaps the tab list's border so it hangs off it.
    let (right, bottom) = (bounds.x + bounds.width, bounds.y + bounds.height);
    let widest = lines.iter().map(Line::width).max().unwrap_or(0) + 2;
    let wanted = (widest.clamp(30, 64) as u16, lines.len() as u16 + 2);
    let rect = match anchor {
        Anchor::Right { x, y } | Anchor::Left { x, y } => {
            let room = match anchor {
                Anchor::Right { .. } => right.saturating_sub(x),
                _ => (x + 1).saturating_sub(bounds.x),
            };
            let (width, height) = (wanted.0.min(room), wanted.1.min(bounds.height));
            let x = if let Anchor::Right { .. } = anchor { x } else { x + 1 - width };
            Rect { x, y: y.min(bottom.saturating_sub(height)).max(bounds.y), width, height }
        }
        Anchor::Above { x, y } | Anchor::Below { x, y } => {
            let room = match anchor {
                Anchor::Above { .. } => (y + 1).saturating_sub(bounds.y),
                _ => bottom.saturating_sub(y),
            };
            let (width, height) = (wanted.0.min(bounds.width), wanted.1.min(room));
            let y = if let Anchor::Above { .. } = anchor { y + 1 - height } else { y };
            Rect { x: x.min(right.saturating_sub(width)).max(bounds.x), y, width, height }
        }
    };
    if rect.width < 20 || rect.height < 3 {
        return None;
    }
    let width = rect.width;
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

/// What saving over `file` would change, in a box in the middle of `bounds`.
fn draw_diff(frame: &mut Frame, file: &str, diff: &[String], bounds: Rect) {
    let room = usize::from(bounds.height.saturating_sub(4));
    let mut lines: Vec<Line> = diff
        .iter()
        .take(if diff.len() > room { room.saturating_sub(1) } else { room })
        .map(|line| {
            let color = match line.chars().next() {
                Some('+') => Color::Green,
                Some('-') => Color::Red,
                _ => Color::DarkGray,
            };
            Line::styled(line.clone(), Style::new().fg(color))
        })
        .collect();
    if diff.len() > lines.len() {
        let more = diff.len() - lines.len();
        lines.push(Line::styled(format!("… {more} more line(s)"), Style::new().fg(Color::DarkGray)));
    }
    lines.push(Line::default());
    lines.push(Line::styled("y: overwrite  n/Esc: keep the file", Style::new().fg(Color::DarkGray)));
    let title = format!(" ./{file} exists; saving changes it: ");
    let widest = lines.iter().map(Line::width).max().unwrap_or(0).max(display_width(&title));
    let width = (widest as u16 + 4).min(bounds.width);
    let height = (lines.len() as u16 + 2).min(bounds.height);
    if width < 10 || height < 3 {
        return;
    }
    let x = bounds.x + (bounds.width - width) / 2;
    let rect = Rect { x, y: bounds.y + (bounds.height - height) / 2, width, height };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(truncate(&title, usize::from(width) - 2))
        .padding(Padding::horizontal(1));
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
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
    let select_key = app.select_key();
    let session = app.active_session();
    match &app.mode {
        Mode::Terminal if app.float.is_some() => {
            Line::from(vec![badge(" TERMINAL ", Color::Blue), Span::raw(format!(" {}", float_note(app)))])
        }
        Mode::Terminal => {
            let state = match &session.status {
                Status::Running => String::new(),
                Status::Pending => " · lazy, not started".into(),
                Status::Exited(why) => format!(" · exited: {why} · {key} r: restart"),
                Status::Failed(why) => format!(" · failed: {why} · {key} r: restart"),
            };
            Line::from(vec![
                badge(" TERMINAL ", Color::Blue),
                Span::raw(format!(
                    " {} · {key}: navigate · {select_key}: select · {}: links{state}",
                    session.tab.name,
                    app.click_key()
                )),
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
                (None, None) => " j/k: choose  Enter/Space: change or press  [key]: button  Esc: back".into(),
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
                (Confirm::CloseFloat, _) => {
                    let name = app.float.as_ref().map_or("", |f| f.session.tab.name.as_str());
                    format!("Close {name:?} and stop it?")
                }
                (Confirm::Overwrite { file, .. }, _) => format!("Overwrite ./{file}? (see the changes)"),
                (Confirm::Quit, _) => {
                    let n = running(&mut app.sessions().chain(app.float.iter().map(|f| &f.session)));
                    format!("Quit ide and stop {n} running session(s)?")
                }
            };
            Line::from(vec![badge(" CONFIRM ", Color::Red), Span::raw(format!(" {question} y: yes  n/Esc: no"))])
        }
        Mode::Select { select, .. } => select_status(app, select, badge(select.mode_name(), Color::Green)),
        Mode::Click { click, .. } => click_status(click, badge(" CLICK ", Color::Magenta)),
        Mode::Run { typing, .. } => {
            let hint = match &app.message {
                Some(message) => message.clone(),
                None if *typing => "type to filter  ↑/↓: move  Enter: open  Esc: clear".into(),
                None => "j/k: move  Enter: open  /: filter  Esc: back".into(),
            };
            Line::from(vec![badge(" RUN ", Color::Green), Span::raw(format!(" {hint}"))])
        }
        Mode::Launch { input, .. } => {
            let hint = match (&app.message, input) {
                (Some(message), _) => message.clone(),
                (None, Some(_)) => "Enter: set  Esc: cancel  Ctrl+U: clear".into(),
                (None, None) => "j/k: choose  Enter/Space: change  r: run  Esc: back".into(),
            };
            Line::from(vec![badge(" RUN ", Color::Green), Span::raw(format!(" {hint}"))])
        }
        Mode::Navigation { .. } => Line::from(vec![
            badge(" NAVIGATE ", Color::Yellow),
            match &app.message {
                Some(message) => Span::raw(format!(" {message}")),
                None if app.float_shown().is_some() => {
                    let name = app.float.as_ref().map_or("", |f| f.session.tab.name.as_str());
                    Span::raw(format!(
                        " float {name}: x: close  m: move to a terminal  Esc: back to it  \
                         Enter/1-9: open a tab (hides it)  o: run"
                    ))
                }
                None => {
                    let moves = if app.layout().is_bar() {
                        "h/l: move  j/k: config  Enter/1-9: open/fold"
                    } else {
                        "j/k: move  h/l: config  Enter/1-9: open/fold"
                    };
                    Span::raw(format!(
                        " {moves}  n: new terminal  f: new folder  o: run  s: save  c: config  b: tab list  \
                         {select_key}: select text  {}: open links  q: quit  Esc: back",
                        app.click_key()
                    ))
                }
            },
        ]),
    }
}

/// The status line of select mode: the search being typed, a message, or
/// the keys.
fn select_status<'a>(app: &App, select: &Select, badge: Span<'a>) -> Line<'a> {
    if let Some((forward, text)) = &select.prompt {
        return Line::from(vec![badge, Span::raw(format!(" {}{text}", if *forward { '/' } else { '?' }))]);
    }
    let pending = select.pending_keys();
    let text = match (&app.message, &select.message) {
        (Some(message), _) | (None, Some(message)) => message.clone(),
        _ if !pending.is_empty() => pending,
        _ if select.visual.is_some() => "move to extend  y: copy  p: copy and paste into the terminal  \
                                         o: other end  iw/i\"/i(…: select word, quotes, brackets  Esc: cancel"
            .into(),
        _ => format!(
            "h/j/k/l w/b/e 0/$ gg/G f/t: move  v/V/Ctrl+V: select  yy: copy line  p: paste into the terminal  \
             i/a: put the terminal cursor here  /: search  Esc/{}: back",
            app.select_key()
        ),
    };
    Line::from(vec![badge, Span::raw(format!(" {text}"))])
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
        let l = layout(Rect::new(0, 0, 100, 30), true, config::Layout::Left);
        assert_eq!(l.tabs, Some(Rect::new(0, 0, SIDEBAR_WIDTH, 29)));
        assert_eq!(l.content, Rect::new(SIDEBAR_WIDTH, 0, 100 - SIDEBAR_WIDTH, 29));
        assert_eq!(l.status, Rect::new(0, 29, 100, 1));
        assert_eq!(pty_size(l.content), (29, 78));
    }

    #[test]
    fn right_sidebar_and_bars() {
        let area = Rect::new(0, 0, 100, 30);
        let l = layout(area, true, config::Layout::Right);
        assert_eq!(l.tabs, Some(Rect::new(100 - SIDEBAR_WIDTH, 0, SIDEBAR_WIDTH, 29)));
        assert_eq!(l.content, Rect::new(0, 0, 100 - SIDEBAR_WIDTH, 29));
        // A docked bar is the rule plus the tab line, which is also the
        // status line.
        let l = layout(area, true, config::Layout::Bottom);
        assert_eq!(l.tabs, Some(Rect::new(0, 27, 100, 3)));
        assert_eq!(l.content, Rect::new(0, 0, 100, 27));
        assert_eq!(l.status, Rect::new(0, 29, 100, 1));
        let l = layout(area, true, config::Layout::Top);
        assert_eq!(l.tabs, Some(Rect::new(0, 0, 100, 3)));
        assert_eq!(l.status, Rect::new(0, 0, 100, 1));
        assert_eq!(l.content, Rect::new(0, 3, 100, 27));
        // Hidden, it only shows over the content, by the usual status line.
        let l = layout(area, false, config::Layout::Bottom);
        assert_eq!((l.tabs, l.content, l.overlay), (None, Rect::new(0, 0, 100, 29), Rect::new(0, 27, 100, 2)));
        assert_eq!(l.status, Rect::new(0, 29, 100, 1));
    }

    #[test]
    fn hidden_sidebar_gives_full_width() {
        let l = layout(Rect::new(0, 0, 100, 30), false, config::Layout::Left);
        assert_eq!(l.tabs, None);
        assert_eq!(l.content, Rect::new(0, 0, 100, 29));
    }

    #[test]
    fn small_terminals() {
        let l = layout(Rect::new(0, 0, SIDEBAR_WIDTH + MIN_CONTENT_WIDTH - 1, 10), true, config::Layout::Left);
        assert_eq!(l.tabs, None);
        assert_eq!(l.content.width, SIDEBAR_WIDTH + MIN_CONTENT_WIDTH - 1);
        let l = layout(Rect::new(0, 0, 5, 1), true, config::Layout::Bottom);
        assert_eq!(l.status.height, 0);
        assert_eq!(l.content, Rect::new(0, 0, 5, 1));
        assert_eq!(pty_size(layout(Rect::new(0, 0, 0, 0), true, config::Layout::Top).content), (1, 1));
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("Editor", 10), "Editor");
        assert_eq!(truncate("Development server", 8), "Develop…");
        assert_eq!(truncate("界界界界", 5), "界界…");
        assert_eq!(display_width(&truncate("界界界界", 5)), 5);
    }
}
