//! Click mode: the links on a frozen copy of the screen, to step through
//! with `j`/`k` and open.
//!
//! Links are hyperlinks the programs printed (OSC 8), URLs in the text, and
//! paths to files that exist. Only lines the terminal itself wrapped are
//! joined; text a program wrapped in its own window is not.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// OSC 8: the URL is hidden behind the text.
    Hyperlink,
    Url,
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: Kind,
    /// The URL, or the full path of the file.
    pub target: String,
    /// The screen cells it covers: a row and its columns, per row.
    pub cells: Vec<(u16, Range<u16>)>,
}

/// Screen cells, row by row: a row and its columns.
pub type Cells = Vec<(u16, Range<u16>)>;

/// What a key press asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    None,
    Exit,
    Open(String),
    Copy(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Click {
    /// The screen as it was when click mode started.
    pub snapshot: Buffer,
    /// In reading order.
    pub links: Vec<Link>,
    pub selected: usize,
    pub message: Option<String>,
}

/// A character of a line of text, and where it is on the screen.
struct Glyph {
    text: String,
    y: u16,
    x: u16,
    width: u16,
}

fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
}

fn path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~/+@:".contains(c)
}

impl Click {
    /// Finds the links on `snapshot`. `rows` are the rows to read, with
    /// whether each wraps into the next; `hyperlinks` are the OSC 8 links
    /// already placed on the screen. `resolve` gives the full path of a file
    /// that exists, for text that looks like a path.
    pub fn new(
        snapshot: Buffer,
        rows: &[(u16, bool)],
        hyperlinks: Vec<(String, Cells)>,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Click {
        let mut links: Vec<Link> = hyperlinks
            .into_iter()
            .filter(|(url, cells)| !url.is_empty() && !cells.is_empty())
            .map(|(target, cells)| Link { kind: Kind::Hyperlink, target, cells })
            .collect();
        for line in lines(&snapshot, rows) {
            for link in find_links(&line, &resolve) {
                // A hyperlink's own text may look like a URL too.
                let taken = links.iter().any(|l| l.cells.iter().any(|c| link.cells.iter().any(|d| overlaps(c, d))));
                if !taken {
                    links.push(link);
                }
            }
        }
        links.sort_by_key(|l| (l.cells[0].0, l.cells[0].1.start));
        // The most recent output is usually at the bottom.
        let selected = links.len().saturating_sub(1);
        let message = links.is_empty().then(|| "No links on the screen".to_string());
        Click { snapshot, links, selected, message }
    }

    pub fn key(&mut self, key: &KeyEvent) -> Outcome {
        self.message = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let last = self.links.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Exit,
            KeyCode::Char('c' | '[') if ctrl => return Outcome::Exit,
            _ if self.links.is_empty() => self.message = Some("No links on the screen".into()),
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Tab if !ctrl => {
                self.selected = if self.selected >= last { 0 } else { self.selected + 1 };
            }
            KeyCode::Char('k') | KeyCode::Up | KeyCode::BackTab if !ctrl => {
                self.selected = if self.selected == 0 { last } else { self.selected - 1 };
            }
            KeyCode::Char('g') | KeyCode::Home if plain => self.selected = 0,
            KeyCode::Char('G') | KeyCode::End if plain => self.selected = last,
            KeyCode::Enter => return Outcome::Open(self.links[self.selected].target.clone()),
            KeyCode::Char('y') if plain => {
                self.message = Some("Copied the link".into());
                return Outcome::Copy(self.links[self.selected].target.clone());
            }
            _ => {}
        }
        Outcome::None
    }
}

fn overlaps(a: &(u16, Range<u16>), b: &(u16, Range<u16>)) -> bool {
    a.0 == b.0 && a.1.start < b.1.end && b.1.start < a.1.end
}

/// The text of the snapshot as lines; rows that wrap are joined to the next.
fn lines(snapshot: &Buffer, rows: &[(u16, bool)]) -> Vec<Vec<Glyph>> {
    let area = snapshot.area;
    let mut out = Vec::new();
    let mut line = Vec::new();
    for &(y, wrapped) in rows {
        let mut x = 0;
        while x < area.width {
            let symbol = snapshot[(area.x + x, area.y + y)].symbol();
            let (text, width) = match symbol.width() {
                0 => (" ".to_string(), 1),
                w => (symbol.to_string(), (w as u16).min(area.width - x)),
            };
            line.push(Glyph { text, y, x, width });
            x += width;
        }
        if !wrapped {
            out.push(std::mem::take(&mut line));
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The cells covered by glyphs `range` of a line, row by row.
fn cells(line: &[Glyph], range: Range<usize>) -> Vec<(u16, Range<u16>)> {
    let mut out: Vec<(u16, Range<u16>)> = Vec::new();
    for g in &line[range] {
        match out.last_mut() {
            Some((y, r)) if *y == g.y => r.end = g.x + g.width,
            _ => out.push((g.y, g.x..g.x + g.width)),
        }
    }
    out
}

fn find_links(line: &[Glyph], resolve: &impl Fn(&str) -> Option<String>) -> Vec<Link> {
    // One char per glyph; anything wider than a char can't be in a link.
    let chars: Vec<char> = line
        .iter()
        .map(|g| {
            let mut c = g.text.chars();
            match (c.next(), c.next()) {
                (Some(ch), None) => ch,
                _ => ' ',
            }
        })
        .collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let starts_with = |i: usize, prefix: &str| prefix.chars().enumerate().all(|(k, p)| lower.get(i + k) == Some(&p));
    let mut links = Vec::new();
    let mut i = 0;
    // URLs.
    let mut urls: Vec<Range<usize>> = Vec::new();
    while i < chars.len() {
        let prefix = ["https://", "http://", "file://", "ftp://", "www."].into_iter().find(|p| starts_with(i, p));
        let after_word = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '.');
        let Some(prefix) = prefix.filter(|_| !after_word) else {
            i += 1;
            continue;
        };
        let mut end = i;
        while end < chars.len() && url_char(chars[end]) {
            end += 1;
        }
        let end = trim_url(&chars, i, end);
        if end > i + prefix.len() {
            let text: String = chars[i..end].iter().collect();
            let target = if prefix == "www." { format!("https://{text}") } else { text };
            links.push(Link { kind: Kind::Url, target, cells: cells(line, i..end) });
            urls.push(i..end);
            i = end;
        } else {
            i += 1;
        }
    }
    // Paths of files that exist: runs of path characters with a slash.
    let mut i = 0;
    while i < chars.len() {
        if !path_char(chars[i]) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < chars.len() && path_char(chars[end]) {
            end += 1;
        }
        let run = i..end;
        i = end;
        if urls.iter().any(|u| u.start < run.end && run.start < u.end) {
            continue;
        }
        let Some((start, end)) = trim_path(&chars, run) else { continue };
        let text: String = chars[start..end].iter().collect();
        // `src/app.rs:12:5` opens the file.
        let file = strip_position(&text);
        if file.contains('/')
            && !file.contains("//")
            && let Some(target) = resolve(file)
        {
            links.push(Link { kind: Kind::Path, target, cells: cells(line, start..end) });
        }
    }
    links
}

/// Leaves out punctuation that ends a sentence rather than the URL, and
/// closing brackets without an opening one in the URL.
fn trim_url(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start {
        let c = chars[end - 1];
        let count = |ch: char| chars[start..end].iter().filter(|&&x| x == ch).count();
        let unbalanced = match c {
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if ".,;:!?'*".contains(c) || unbalanced {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn trim_path(chars: &[char], run: Range<usize>) -> Option<(usize, usize)> {
    let (mut start, mut end) = (run.start, run.end);
    while start < end && ":.,".contains(chars[start]) && !(chars[start] == '.' && chars.get(start + 1) == Some(&'/')) {
        start += 1;
    }
    while end > start && ".,:".contains(chars[end - 1]) {
        end -= 1;
    }
    (end > start).then_some((start, end))
}

/// `file:12` and `file:12:5` without the line and column.
fn strip_position(text: &str) -> &str {
    let mut file = text;
    for _ in 0..2 {
        match file.rsplit_once(':') {
            Some((rest, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => file = rest,
            _ => break,
        }
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    fn buffer(lines: &[&str], width: u16) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, width, lines.len() as u16));
        for (y, line) in lines.iter().enumerate() {
            buf.set_string(0, y as u16, line, Style::new());
        }
        buf
    }

    fn click(lines: &[&str]) -> Click {
        let rows: Vec<(u16, bool)> = (0..lines.len() as u16).map(|y| (y, false)).collect();
        let resolve = |p: &str| (p == "src/app.rs").then(|| format!("/proj/{p}"));
        Click::new(buffer(lines, 60), &rows, Vec::new(), resolve)
    }

    fn targets(c: &Click) -> Vec<&str> {
        c.links.iter().map(|l| l.target.as_str()).collect()
    }

    fn press(c: &mut Click, keys: &str) -> Vec<Outcome> {
        keys.chars().map(|k| c.key(&KeyEvent::new(KeyCode::Char(k), KeyModifiers::NONE))).collect()
    }

    #[test]
    fn finds_urls_and_paths() {
        let c = click(&[
            "See https://example.com/a_(b)?q=1&x=2. Or (www.rust-lang.org).",
            "│http://localhost:5173/│ xhttps://no.pe",
            "error at src/app.rs:120:5, not src/gone.rs or app.rs",
        ]);
        assert_eq!(
            targets(&c),
            [
                "https://example.com/a_(b)?q=1&x=2",
                "https://www.rust-lang.org",
                "http://localhost:5173/",
                "/proj/src/app.rs",
            ]
        );
        assert_eq!(c.links[0].cells, [(0, 4..37)]);
        assert_eq!(c.links[3].cells, [(2, 9..25)], "with the line and column");
        assert_eq!(c.selected, 3, "the last link is selected");
    }

    #[test]
    fn wrapped_rows_join_and_hyperlinks_win() {
        let buf = buffer(&["go to https://exa", "mple.com/x now"], 17);
        let link = ("https://hidden.example".to_string(), vec![(1, 11..14)]);
        let c = Click::new(buf, &[(0, true), (1, false)], vec![link], |_| None);
        assert_eq!(targets(&c), ["https://example.com/x", "https://hidden.example"]);
        assert_eq!(c.links[0].cells, [(0, 6..17), (1, 0..10)]);
        assert_eq!(c.links[1].kind, Kind::Hyperlink);
        // Text under a hyperlink is not found again as a URL.
        let buf = buffer(&["https://shown.example"], 30);
        let link = ("https://real.example".to_string(), vec![(0, 0..21)]);
        let c = Click::new(buf, &[(0, false)], vec![link], |_| None);
        assert_eq!(targets(&c), ["https://real.example"]);
    }

    #[test]
    fn keys() {
        let mut c = click(&["a https://one.example b https://two.example", "https://three.example"]);
        assert_eq!(press(&mut c, "j"), [Outcome::None]);
        assert_eq!(c.selected, 0, "j wraps around");
        press(&mut c, "jk");
        assert_eq!(c.selected, 0);
        assert_eq!(
            c.key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Open("https://one.example".into())
        );
        assert_eq!(press(&mut c, "Gy"), [Outcome::None, Outcome::Copy("https://three.example".into())]);
        assert_eq!(press(&mut c, "gq"), [Outcome::None, Outcome::Exit]);
        assert_eq!(c.selected, 0);
    }

    #[test]
    fn no_links() {
        let mut c = click(&["nothing here"]);
        assert!(c.message.is_some());
        assert_eq!(press(&mut c, "jy"), [Outcome::None, Outcome::None]);
        assert_eq!(press(&mut c, "q"), [Outcome::Exit]);
    }
}
