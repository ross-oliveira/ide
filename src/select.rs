//! Select mode: a frozen copy of the screen to move around in and copy from
//! with Vim's normal and visual mode keys.
//!
//! Positions are glyph indices: a wide character is one glyph covering two
//! screen columns. The cursor can go anywhere on the screen; trailing blanks
//! count as blanks for word motions and are left out of copied text.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    /// Glyph index in the line. `len` stands for a line break in the
    /// motion helpers; the cursor never rests there.
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visual {
    Char,
    Line,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Glyph {
    text: String,
    /// Screen column, relative to the snapshot.
    x: u16,
    width: u16,
}

/// What a key press asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    None,
    /// Leave select mode.
    Exit,
    /// Copy the text (the message says what was copied).
    Copy(String),
    /// Paste the text into the active terminal, or the last copied text.
    Paste(Option<String>),
    /// Click at this screen position (`i`, or `a` just after the cursor)
    /// and go back to the terminal.
    Click(u16, u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Find {
    /// `f`: forward, onto the character.
    To,
    /// `t`: forward, up to the character.
    Till,
    /// `F`
    BackTo,
    /// `T`
    BackTill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Pending {
    #[default]
    None,
    G,
    Find(Find),
    /// `i` (false) or `a` (true) awaiting the object.
    Object(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastNonBlank,
    /// `w`/`W` (big)
    Word(bool),
    /// `b`/`B`
    WordBack(bool),
    /// `e`/`E`
    WordEnd(bool),
    /// `ge`/`gE`
    WordEndBack(bool),
    Find(Find, char),
    /// `;` (false) and `,` (true)
    RepeatFind(bool),
    Top,
    Middle,
    Bottom,
    /// `gg` (false) and `G` (true); a count is the line number.
    Goto(bool),
    ParagraphForward,
    ParagraphBack,
    HalfDown,
    HalfUp,
    /// `n` (false) and `N` (true)
    SearchNext(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Search {
    pattern: String,
    forward: bool,
    /// From `*` and `#`: whole keywords only.
    word: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Select {
    /// The screen as it was when select mode started.
    pub snapshot: Buffer,
    /// The screen row of each line; the status line is left out.
    pub rows: Vec<u16>,
    lines: Vec<Vec<Glyph>>,
    /// Whether a line goes on in the next one (a terminal line that wrapped).
    wrapped: Vec<bool>,
    pub cursor: Pos,
    /// The screen column `j`/`k` keep to; `u16::MAX` after `$`.
    want: u16,
    /// The kind of selection and its other end.
    pub visual: Option<(Visual, Pos)>,
    last_visual: Option<(Visual, Pos, Pos)>,
    pending: Pending,
    count: Option<usize>,
    /// `y` waiting for a motion, with the count typed before it.
    operator: Option<usize>,
    last_find: Option<(Find, char)>,
    last_search: Option<Search>,
    /// The search being typed after `/` (true) or `?` (false).
    pub prompt: Option<(bool, String)>,
    pub message: Option<String>,
}

const MAX_COUNT: usize = 99_999;

fn class(text: &str, big: bool) -> u8 {
    let c = text.chars().next().unwrap_or(' ');
    if text.trim().is_empty() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        2
    } else {
        1
    }
}

impl Select {
    /// Reads the text of `snapshot` row by row; `rows` are the rows to use,
    /// with whether each wraps into the next. `cursor` is the screen
    /// position to start at.
    pub fn new(snapshot: Buffer, rows: Vec<(u16, bool)>, cursor: (u16, u16)) -> Option<Select> {
        let area = snapshot.area;
        if rows.is_empty() || area.width == 0 {
            return None;
        }
        let mut lines = Vec::new();
        for &(y, _) in &rows {
            let mut line = Vec::new();
            let mut x = 0;
            while x < area.width {
                let symbol = snapshot[(area.x + x, area.y + y)].symbol();
                let (text, width) = match symbol.width() {
                    0 => (" ".to_string(), 1),
                    w => (symbol.to_string(), (w as u16).min(area.width - x)),
                };
                line.push(Glyph { text, x, width });
                x += width;
            }
            lines.push(line);
        }
        let wrapped = rows.iter().map(|&(_, w)| w).collect();
        let rows: Vec<u16> = rows.into_iter().map(|(y, _)| y).collect();
        let line = rows.iter().position(|&y| y == cursor.1).unwrap_or(rows.len() - 1);
        let mut select = Select {
            snapshot,
            rows,
            lines,
            wrapped,
            cursor: Pos { line, col: 0 },
            want: cursor.0,
            visual: None,
            last_visual: None,
            pending: Pending::None,
            count: None,
            operator: None,
            last_find: None,
            last_search: None,
            prompt: None,
            message: None,
        };
        select.cursor.col = select.col_at(line, cursor.0);
        Some(select)
    }

    /// The screen position of the cursor.
    pub fn cursor_xy(&self) -> (u16, u16) {
        (self.glyph(self.cursor).x, self.rows[self.cursor.line])
    }

    /// The selected columns of a line, as a screen column range.
    pub fn highlight(&self, line: usize) -> Option<std::ops::Range<u16>> {
        let (kind, anchor) = self.visual?;
        let (start, end) = (anchor.min(self.cursor), anchor.max(self.cursor));
        if line < start.line || line > end.line {
            return None;
        }
        let to_end = || self.text_end_x(line).max(1);
        match kind {
            Visual::Line => Some(0..to_end()),
            Visual::Block => {
                let (left, right) = self.block_columns(anchor);
                Some(left..right)
            }
            Visual::Char => {
                let from = if line == start.line { self.glyph(start).x } else { 0 };
                let to = if line == end.line {
                    let g = self.glyph(end);
                    g.x + g.width
                } else {
                    to_end().max(from + 1)
                };
                Some(from..to)
            }
        }
    }

    /// The mode badge: Vim's names for the kinds of selection.
    pub fn mode_name(&self) -> &'static str {
        match self.visual {
            None => " SELECT ",
            Some((Visual::Char, _)) => " VISUAL ",
            Some((Visual::Line, _)) => " V-LINE ",
            Some((Visual::Block, _)) => " V-BLOCK ",
        }
    }

    /// Keys typed so far of an unfinished command, like Vim's `showcmd`.
    pub fn pending_keys(&self) -> String {
        let mut out = String::new();
        if let Some(n) = self.operator {
            if n > 1 {
                out.push_str(&n.to_string());
            }
            out.push('y');
        }
        if let Some(n) = self.count {
            out.push_str(&n.to_string());
        }
        out.push_str(match self.pending {
            Pending::None => "",
            Pending::G => "g",
            Pending::Find(Find::To) => "f",
            Pending::Find(Find::Till) => "t",
            Pending::Find(Find::BackTo) => "F",
            Pending::Find(Find::BackTill) => "T",
            Pending::Object(false) => "i",
            Pending::Object(true) => "a",
        });
        out
    }

    fn glyph(&self, p: Pos) -> &Glyph {
        let line = &self.lines[p.line];
        &line[p.col.min(line.len() - 1)]
    }

    fn len(&self, line: usize) -> usize {
        self.lines[line].len()
    }

    fn last_pos(&self) -> Pos {
        let line = self.lines.len() - 1;
        Pos { line, col: self.len(line) - 1 }
    }

    /// The glyph covering screen column `x`, or the last one.
    fn col_at(&self, line: usize, x: u16) -> usize {
        let glyphs = &self.lines[line];
        if x == u16::MAX {
            return self.last_non_blank(line);
        }
        glyphs.iter().position(|g| x < g.x + g.width).unwrap_or(glyphs.len() - 1)
    }

    fn first_non_blank(&self, line: usize) -> usize {
        self.lines[line].iter().position(|g| class(&g.text, true) != 0).unwrap_or(0)
    }

    fn last_non_blank(&self, line: usize) -> usize {
        self.lines[line].iter().rposition(|g| class(&g.text, true) != 0).unwrap_or(0)
    }

    /// The screen column just past the line's last non-blank glyph.
    fn text_end_x(&self, line: usize) -> u16 {
        match self.lines[line].iter().rfind(|g| class(&g.text, true) != 0) {
            Some(g) => g.x + g.width,
            None => 0,
        }
    }

    fn is_blank_line(&self, line: usize) -> bool {
        self.lines[line].iter().all(|g| class(&g.text, true) == 0)
    }

    fn class_at(&self, p: Pos, big: bool) -> u8 {
        match self.lines[p.line].get(p.col) {
            Some(g) => class(&g.text, big),
            None => 0,
        }
    }

    /// The next position in reading order. The end of a line that does not
    /// wrap is a position of its own (`col == len`), a blank.
    fn step(&self, p: Pos, forward: bool) -> Option<Pos> {
        let len = self.len(p.line);
        if forward {
            if p.col + 1 < len {
                return Some(Pos { col: p.col + 1, ..p });
            }
            if p.col + 1 == len && !self.wrapped[p.line] && p.line + 1 < self.lines.len() {
                return Some(Pos { col: len, ..p });
            }
            (p.line + 1 < self.lines.len()).then_some(Pos { line: p.line + 1, col: 0 })
        } else {
            if p.col > 0 {
                return Some(Pos { col: (p.col - 1).min(len - 1), ..p });
            }
            let line = p.line.checked_sub(1)?;
            let len = self.len(line);
            Some(Pos { line, col: if self.wrapped[line] { len - 1 } else { len } })
        }
    }

    /// Off a line break onto a glyph.
    fn settle(&self, p: Pos) -> Pos {
        Pos { col: p.col.min(self.len(p.line) - 1), ..p }
    }

    /// `w` forward, `ge` backward: past the rest of the word and the blanks
    /// after it.
    fn leap(&self, from: Pos, forward: bool, big: bool) -> Pos {
        let end = if forward { self.last_pos() } else { Pos { line: 0, col: 0 } };
        let start = self.class_at(from, big);
        let mut p = from;
        if start != 0 {
            loop {
                match self.step(p, forward) {
                    Some(q) => {
                        p = q;
                        if self.class_at(q, big) != start {
                            break;
                        }
                    }
                    None => return end,
                }
            }
        }
        while self.class_at(p, big) == 0 {
            match self.step(p, forward) {
                Some(q) => p = q,
                None => return end,
            }
        }
        p
    }

    /// `e` forward, `b` backward: to the far end of the next word.
    fn word_edge(&self, from: Pos, forward: bool, big: bool) -> Pos {
        let Some(mut p) = self.step(from, forward) else { return from };
        while self.class_at(p, big) == 0 {
            match self.step(p, forward) {
                Some(q) => p = q,
                None => return self.settle(p),
            }
        }
        let class = self.class_at(p, big);
        while let Some(q) = self.step(p, forward).filter(|&q| self.class_at(q, big) == class) {
            p = q;
        }
        p
    }

    /// `f`, `t`, `F` and `T` within the line. `repeat` is for `;` and `,`.
    fn find(&self, from: Pos, find: Find, c: char, count: usize, repeat: bool) -> Option<Pos> {
        let line = &self.lines[from.line];
        let forward = matches!(find, Find::To | Find::Till);
        let till = matches!(find, Find::Till | Find::BackTill);
        let mut col = from.col;
        for n in 0..count {
            let mut i = col;
            loop {
                if forward {
                    i += 1;
                    if i >= line.len() {
                        return None;
                    }
                } else {
                    i = i.checked_sub(1)?;
                }
                // Repeating `t` from right before its character moves on
                // to the next one.
                let adjacent = if forward { i == col + 1 } else { i + 1 == col };
                if line[i].text.starts_with(c) && !(repeat && till && n == 0 && adjacent) {
                    break;
                }
            }
            col = i;
        }
        let col = match (till, forward) {
            (false, _) => col,
            (true, true) => col - 1,
            (true, false) => col + 1,
        };
        Some(Pos { col, ..from })
    }

    /// Where a motion goes from the cursor, and how it selects for `y`.
    fn target(&mut self, motion: Motion, count: Option<usize>) -> Option<(Pos, Kind)> {
        let n = count.unwrap_or(1).max(1);
        let c = self.cursor;
        let last_line = self.lines.len() - 1;
        let on_line = |line: usize, s: &Select| Pos { line, col: s.first_non_blank(line) };
        let mut p = c;
        let kind = match motion {
            Motion::Left => {
                p.col = c.col.saturating_sub(n);
                Kind::Exclusive
            }
            Motion::Right => {
                p.col = (c.col + n).min(self.len(c.line) - 1);
                Kind::Exclusive
            }
            Motion::Up | Motion::Down | Motion::HalfUp | Motion::HalfDown => {
                let half = (self.lines.len() / 2).max(1);
                p.line = match motion {
                    Motion::Up => c.line.saturating_sub(n),
                    Motion::Down => (c.line + n).min(last_line),
                    Motion::HalfUp => c.line.saturating_sub(half),
                    _ => (c.line + half).min(last_line),
                };
                p.col = self.col_at(p.line, self.want);
                Kind::Linewise
            }
            Motion::LineStart => {
                p.col = 0;
                Kind::Exclusive
            }
            Motion::FirstNonBlank => {
                p.col = self.first_non_blank(c.line);
                Kind::Exclusive
            }
            Motion::LineEnd | Motion::LastNonBlank => {
                p.line = (c.line + n - 1).min(last_line);
                p.col = self.last_non_blank(p.line);
                Kind::Inclusive
            }
            Motion::Word(big) => {
                for _ in 0..n {
                    p = self.leap(p, true, big);
                }
                Kind::Exclusive
            }
            Motion::WordEndBack(big) => {
                for _ in 0..n {
                    p = self.leap(p, false, big);
                }
                Kind::Inclusive
            }
            Motion::WordEnd(big) => {
                for _ in 0..n {
                    p = self.word_edge(p, true, big);
                }
                Kind::Inclusive
            }
            Motion::WordBack(big) => {
                for _ in 0..n {
                    p = self.word_edge(p, false, big);
                }
                Kind::Exclusive
            }
            Motion::Find(find, ch) => {
                p = self.find(c, find, ch, n, false)?;
                self.last_find = Some((find, ch));
                if matches!(find, Find::To | Find::Till) { Kind::Inclusive } else { Kind::Exclusive }
            }
            Motion::RepeatFind(reverse) => {
                let (find, ch) = self.last_find?;
                let find = if !reverse {
                    find
                } else {
                    match find {
                        Find::To => Find::BackTo,
                        Find::Till => Find::BackTill,
                        Find::BackTo => Find::To,
                        Find::BackTill => Find::Till,
                    }
                };
                p = self.find(c, find, ch, n, true)?;
                if matches!(find, Find::To | Find::Till) { Kind::Inclusive } else { Kind::Exclusive }
            }
            Motion::Top => {
                p = on_line((n - 1).min(last_line), self);
                Kind::Linewise
            }
            Motion::Middle => {
                p = on_line(last_line / 2, self);
                Kind::Linewise
            }
            Motion::Bottom => {
                p = on_line(last_line.saturating_sub(n - 1), self);
                Kind::Linewise
            }
            Motion::Goto(end) => {
                let line = match count {
                    Some(n) => n.max(1) - 1,
                    None if end => last_line,
                    None => 0,
                };
                p = on_line(line.min(last_line), self);
                Kind::Linewise
            }
            Motion::ParagraphForward | Motion::ParagraphBack => {
                let forward = motion == Motion::ParagraphForward;
                let mut line = c.line;
                let next = |l: usize| if forward { (l < last_line).then(|| l + 1) } else { l.checked_sub(1) };
                for _ in 0..n {
                    // Past the blank lines the cursor is on, then to the
                    // next blank line.
                    while self.is_blank_line(line) {
                        match next(line) {
                            Some(l) => line = l,
                            None => break,
                        }
                    }
                    while let Some(l) = next(line) {
                        line = l;
                        if self.is_blank_line(l) {
                            break;
                        }
                    }
                }
                p = match (forward, self.is_blank_line(line)) {
                    (true, false) => Pos { line, col: self.len(line) - 1 },
                    _ => Pos { line, col: 0 },
                };
                Kind::Exclusive
            }
            Motion::SearchNext(reverse) => {
                let search = self.last_search.clone()?;
                let forward = search.forward != reverse;
                for _ in 0..n {
                    match self.search_from(p, &search, forward) {
                        Some(q) => p = q,
                        None => {
                            self.message = Some(format!("Pattern not found: {}", search.pattern));
                            return None;
                        }
                    }
                }
                Kind::Exclusive
            }
        };
        Some((p, kind))
    }

    fn take_count(&mut self) -> Option<usize> {
        self.count.take()
    }

    /// The count for a motion, multiplied by the one typed before `y`.
    fn motion_count(&mut self) -> Option<usize> {
        let count = self.take_count();
        match (self.operator, count) {
            (Some(a), Some(b)) => Some((a * b).min(MAX_COUNT)),
            (Some(a), None) if a > 1 => Some(a),
            (_, count) => count,
        }
    }

    fn motion(&mut self, motion: Motion) -> Outcome {
        let count = self.motion_count();
        let target = self.target(motion, count);
        let operator = self.operator.take();
        let Some((mut to, kind)) = target else { return Outcome::None };
        if operator.is_some() {
            let from = self.cursor;
            let (mut start, mut end) = (from.min(to), from.max(to));
            if matches!(motion, Motion::Word(_)) && to.line > from.line {
                // Like Vim, `yw` on the last word of a line stops at its end.
                let mut p = to;
                while let Some(q) = self.step(p, false) {
                    p = q;
                    if self.class_at(p, true) != 0 || p <= from {
                        break;
                    }
                }
                end = p.max(from);
                return self.copy_range(start, end, Kind::Inclusive);
            }
            if kind == Kind::Exclusive {
                if end.col == 0 && end.line > start.line {
                    end.line -= 1;
                    end.col = self.len(end.line) - 1;
                    return self.copy_range(start, end, Kind::Inclusive);
                }
                if end == start {
                    return Outcome::None;
                }
                end = self.step(end, false).map(|p| self.settle(p)).unwrap_or(end);
            }
            start = self.settle(start);
            end = self.settle(end);
            return self.copy_range(start, end, kind);
        }
        to = self.settle(to);
        self.cursor = to;
        self.want = match motion {
            Motion::Up | Motion::Down | Motion::HalfUp | Motion::HalfDown => self.want,
            Motion::LineEnd => u16::MAX,
            _ => self.glyph(to).x,
        };
        Outcome::None
    }

    /// Copies from `start` to `end` (inclusive) and puts the cursor at the
    /// start, as Vim does after a yank.
    fn copy_range(&mut self, start: Pos, end: Pos, kind: Kind) -> Outcome {
        let text = match kind {
            Kind::Linewise => self.lines_text(start.line, end.line),
            _ => self.chars_text(start, end),
        };
        self.cursor = if kind == Kind::Linewise { Pos { col: self.cursor.col, ..start } } else { start };
        self.cursor.col = self.cursor.col.min(self.len(self.cursor.line) - 1);
        self.want = self.glyph(self.cursor).x;
        let lines = if kind == Kind::Linewise { end.line - start.line + 1 } else { 0 };
        self.copied(text, lines)
    }

    fn copied(&mut self, text: String, lines: usize) -> Outcome {
        let count = text.chars().count();
        self.message = Some(match lines {
            0 if count == 1 => "Copied 1 character".into(),
            0 => format!("Copied {count} characters"),
            1 => "Copied 1 line".into(),
            n => format!("Copied {n} lines"),
        });
        Outcome::Copy(text)
    }

    /// The glyphs `from..=to` of a line (`to: None` meaning to its end).
    /// The blanks after the line's text are left out, unless the line wraps
    /// into the next.
    fn piece(&self, line: usize, from: usize, to: Option<usize>) -> String {
        let glyphs = &self.lines[line];
        let to = to.unwrap_or(glyphs.len() - 1).min(glyphs.len() - 1);
        let text: String = glyphs.get(from..=to).unwrap_or_default().iter().map(|g| g.text.as_str()).collect();
        if self.wrapped[line] && to == glyphs.len() - 1 {
            text
        } else if to >= self.last_non_blank(line) {
            text.trim_end().to_string()
        } else {
            text
        }
    }

    fn join(&self, mut pieces: impl Iterator<Item = (usize, String)>) -> String {
        let mut out = String::new();
        let mut previous: Option<usize> = None;
        for (line, text) in pieces.by_ref() {
            if let Some(p) = previous
                && !self.wrapped[p]
            {
                out.push('\n');
            }
            out.push_str(&text);
            previous = Some(line);
        }
        out
    }

    fn chars_text(&self, start: Pos, end: Pos) -> String {
        self.join((start.line..=end.line).map(|line| {
            let from = if line == start.line { start.col } else { 0 };
            let to = if line == end.line { Some(end.col) } else { None };
            (line, self.piece(line, from, to))
        }))
    }

    fn lines_text(&self, first: usize, last: usize) -> String {
        self.join((first..=last).map(|line| (line, self.piece(line, 0, None))))
    }

    /// The screen columns of a block selection with this other corner.
    fn block_columns(&self, anchor: Pos) -> (u16, u16) {
        let (a, b) = (self.glyph(anchor), self.glyph(self.cursor));
        (a.x.min(b.x), (a.x + a.width).max(b.x + b.width))
    }

    fn block_text(&self, anchor: Pos) -> String {
        let (left, right) = self.block_columns(anchor);
        let (first, last) = (anchor.line.min(self.cursor.line), anchor.line.max(self.cursor.line));
        let lines: Vec<String> = (first..=last)
            .map(|line| {
                let text: String =
                    self.lines[line].iter().filter(|g| g.x >= left && g.x < right).map(|g| g.text.as_str()).collect();
                text.trim_end().to_string()
            })
            .collect();
        lines.join("\n")
    }

    /// The text of the visual selection; ends it and puts the cursor at its
    /// start.
    fn take_selection(&mut self, linewise: bool) -> Option<(String, usize)> {
        let (kind, anchor) = self.visual.take()?;
        self.last_visual = Some((kind, anchor, self.cursor));
        let (start, end) = (anchor.min(self.cursor), anchor.max(self.cursor));
        let lines = end.line - start.line + 1;
        let kind = if linewise { Visual::Line } else { kind };
        let result = match kind {
            Visual::Line => (self.lines_text(start.line, end.line), lines),
            Visual::Block => {
                let text = self.block_text(anchor);
                let left = self.block_columns(anchor).0;
                self.cursor = Pos { line: start.line, col: self.col_at(start.line, left) };
                self.want = left;
                return Some((text, 0));
            }
            Visual::Char => (self.chars_text(start, end), 0),
        };
        self.cursor = if result.1 > 0 { Pos { col: self.cursor.col, ..start } } else { start };
        self.cursor.col = self.cursor.col.min(self.len(self.cursor.line) - 1);
        self.want = self.glyph(self.cursor).x;
        Some(result)
    }

    fn toggle_visual(&mut self, kind: Visual) {
        self.visual = match self.visual {
            Some((k, anchor)) if k == kind => {
                self.last_visual = Some((k, anchor, self.cursor));
                None
            }
            Some((_, anchor)) => Some((kind, anchor)),
            None => Some((kind, self.cursor)),
        };
    }

    /// A text object (`iw`, `a"`, `i(` …) around the cursor: selected in
    /// visual mode, copied after `y`.
    fn object(&mut self, c: char, around: bool) -> Outcome {
        let operator = self.operator.take();
        let range = match c {
            'w' | 'W' => self.word_object(around, c == 'W'),
            '"' | '\'' | '`' => self.quote_object(c, around),
            '(' | ')' | 'b' => self.bracket_object('(', ')', around),
            '[' | ']' => self.bracket_object('[', ']', around),
            '{' | '}' | 'B' => self.bracket_object('{', '}', around),
            '<' | '>' => self.bracket_object('<', '>', around),
            _ => None,
        };
        let Some((start, end)) = range else { return Outcome::None };
        if operator.is_some() {
            return self.copy_range(start, end, Kind::Inclusive);
        }
        if self.visual.is_some() {
            self.visual = Some((Visual::Char, start));
            self.cursor = end;
            self.want = self.glyph(end).x;
        }
        Outcome::None
    }

    fn word_object(&self, around: bool, big: bool) -> Option<(Pos, Pos)> {
        let c = self.cursor;
        let line = &self.lines[c.line];
        let class_of = |i: usize| class(&line[i].text, big);
        let run = |i: usize| {
            let k = class_of(i);
            let mut a = i;
            while a > 0 && class_of(a - 1) == k {
                a -= 1;
            }
            let mut b = i;
            while b + 1 < line.len() && class_of(b + 1) == k {
                b += 1;
            }
            (a, b)
        };
        let (mut a, mut b) = run(c.col);
        if around {
            if class_of(c.col) == 0 {
                // Blanks and the word after them.
                if b + 1 < line.len() {
                    b = run(b + 1).1;
                }
            } else if b + 1 < line.len() && class_of(b + 1) == 0 {
                b = run(b + 1).1;
            } else if a > 0 && class_of(a - 1) == 0 {
                a = run(a - 1).0;
            }
        }
        Some((Pos { line: c.line, col: a }, Pos { line: c.line, col: b }))
    }

    fn quote_object(&self, quote: char, around: bool) -> Option<(Pos, Pos)> {
        let c = self.cursor;
        let line = &self.lines[c.line];
        let quotes: Vec<usize> = (0..line.len()).filter(|&i| line[i].text.starts_with(quote)).collect();
        let before = quotes.iter().filter(|&&i| i < c.col).count();
        let (open, close) = if quotes.contains(&c.col) {
            if before % 2 == 0 {
                (c.col, *quotes.iter().find(|&&i| i > c.col)?)
            } else {
                (*quotes.iter().rev().find(|&&i| i < c.col)?, c.col)
            }
        } else if before % 2 == 1 {
            (*quotes.iter().rev().find(|&&i| i < c.col)?, *quotes.iter().find(|&&i| i > c.col)?)
        } else {
            let mut after = quotes.iter().filter(|&&i| i > c.col);
            (*after.next()?, *after.next()?)
        };
        let (mut a, mut b) = if around { (open, close) } else { (open + 1, close.checked_sub(1)?) };
        if around {
            let blank = |i: usize| class(&line[i].text, true) == 0;
            if b + 1 < line.len() && blank(b + 1) {
                while b + 1 < line.len() && blank(b + 1) {
                    b += 1;
                }
            } else {
                while a > 0 && blank(a - 1) {
                    a -= 1;
                }
            }
        }
        (a <= b).then_some((Pos { line: c.line, col: a }, Pos { line: c.line, col: b }))
    }

    fn bracket_object(&self, open: char, close: char, around: bool) -> Option<(Pos, Pos)> {
        let at = |p: Pos| self.lines[p.line].get(p.col).map(|g| g.text.as_str());
        let is = |p: Pos, ch: char| at(p).is_some_and(|t| t.starts_with(ch));
        // The opening bracket enclosing the cursor (or under it).
        let mut depth = 0;
        let mut p = self.cursor;
        let start = loop {
            if is(p, open) {
                if depth == 0 {
                    break p;
                }
                depth -= 1;
            } else if is(p, close) && p != self.cursor {
                depth += 1;
            }
            p = self.step(p, false)?;
        };
        let mut depth = 0;
        let mut p = start;
        let end = loop {
            p = self.step(p, true)?;
            if is(p, open) {
                depth += 1;
            } else if is(p, close) {
                if depth == 0 {
                    break p;
                }
                depth -= 1;
            }
        };
        if around {
            return Some((start, end));
        }
        let a = self.step(start, true)?;
        let b = self.step(end, false)?;
        if a > b {
            return None;
        }
        // A line break right inside a bracket is not part of its contents.
        let a = if a.col >= self.len(a.line) { Pos { line: a.line + 1, col: 0 } } else { a };
        Some((a, self.settle(b)))
    }

    /// The next match of a search after (or before) `from`, wrapping around.
    fn search_from(&self, from: Pos, search: &Search, forward: bool) -> Option<Pos> {
        let n = self.lines.len();
        let fold = !search.pattern.chars().any(char::is_uppercase);
        let pattern = if fold { search.pattern.to_lowercase() } else { search.pattern.clone() };
        if pattern.is_empty() {
            return None;
        }
        for k in 0..=n {
            let line = if forward { (from.line + k) % n } else { (from.line + n * 2 - k) % n };
            let mut found = self.matches(line, &pattern, fold, search.word);
            if !forward {
                found.reverse();
            }
            let pick = found.into_iter().find(|&col| match k {
                0 if forward => col > from.col,
                0 => col < from.col,
                k if k == n && forward => col <= from.col,
                k if k == n => col >= from.col,
                _ => true,
            });
            if let Some(col) = pick {
                return Some(Pos { line, col });
            }
        }
        None
    }

    /// Glyph indices where `pattern` starts on a line.
    fn matches(&self, line: usize, pattern: &str, fold: bool, word: bool) -> Vec<usize> {
        let glyphs = &self.lines[line];
        let mut text = String::new();
        let mut starts = Vec::with_capacity(glyphs.len());
        for g in glyphs {
            starts.push(text.len());
            if fold {
                text.push_str(&g.text.to_lowercase());
            } else {
                text.push_str(&g.text);
            }
        }
        let keyword = |i: usize| glyphs.get(i).is_some_and(|g| class(&g.text, false) == 2);
        let mut out = Vec::new();
        for (byte, m) in text.match_indices(pattern) {
            let Ok(first) = starts.binary_search(&byte) else { continue };
            let last = match starts.binary_search(&(byte + m.len())) {
                Ok(i) => i,
                Err(i) if byte + m.len() == text.len() => i,
                Err(_) => continue,
            };
            if word && ((first > 0 && keyword(first - 1)) || keyword(last)) {
                continue;
            }
            out.push(first);
        }
        out
    }

    fn search_key(&mut self, key: &KeyEvent) -> Outcome {
        let Some((forward, text)) = &mut self.prompt else { return Outcome::None };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Char('c' | '[') if ctrl => self.prompt = None,
            KeyCode::Char('u') if ctrl => text.clear(),
            KeyCode::Backspace if text.is_empty() => self.prompt = None,
            KeyCode::Backspace => drop(text.pop()),
            KeyCode::Enter => {
                let (forward, text) = (*forward, std::mem::take(text));
                self.prompt = None;
                if !text.is_empty() {
                    self.last_search = Some(Search { pattern: text, forward, word: false });
                } else if let Some(s) = &mut self.last_search {
                    s.forward = forward;
                }
                if self.last_search.is_none() {
                    return Outcome::None;
                }
                return self.motion(Motion::SearchNext(false));
            }
            KeyCode::Char(c) if !ctrl && !c.is_control() => text.push(c),
            _ => {}
        }
        Outcome::None
    }

    /// `*` and `#`: the keyword under the cursor.
    fn search_word(&mut self, forward: bool) -> Outcome {
        let Some((a, b)) = self.word_object(false, false) else { return Outcome::None };
        if self.class_at(a, false) == 0 {
            self.message = Some("No word under the cursor".into());
            return Outcome::None;
        }
        let pattern: String = self.lines[a.line][a.col..=b.col].iter().map(|g| g.text.as_str()).collect();
        let word = self.class_at(a, false) == 2;
        self.last_search = Some(Search { pattern, forward, word });
        // From the word's start, so `#` skips the word under the cursor.
        self.cursor = a;
        self.motion(Motion::SearchNext(false))
    }

    fn reset(&mut self) {
        self.pending = Pending::None;
        self.count = None;
        self.operator = None;
    }

    pub fn key(&mut self, key: &KeyEvent) -> Outcome {
        self.message = None;
        if self.prompt.is_some() {
            return self.search_key(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let char = match key.code {
            KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => Some(c),
            _ => None,
        };
        match std::mem::take(&mut self.pending) {
            Pending::None => {}
            Pending::Find(find) => {
                return match char {
                    Some(c) => self.motion(Motion::Find(find, c)),
                    None => {
                        self.reset();
                        Outcome::None
                    }
                };
            }
            Pending::Object(around) => {
                self.count = None;
                return match char {
                    Some(c) => self.object(c, around),
                    None => {
                        self.reset();
                        Outcome::None
                    }
                };
            }
            Pending::G => {
                let motion = match char {
                    Some('g') => Motion::Goto(false),
                    Some('e') => Motion::WordEndBack(false),
                    Some('E') => Motion::WordEndBack(true),
                    Some('_') => Motion::LastNonBlank,
                    Some('v') if self.operator.is_none() => {
                        self.count = None;
                        if let Some((kind, anchor, cursor)) = self.last_visual {
                            self.visual = Some((kind, anchor));
                            self.cursor = cursor;
                        }
                        return Outcome::None;
                    }
                    _ => {
                        self.reset();
                        return Outcome::None;
                    }
                };
                return self.motion(motion);
            }
        }
        if let Some(c @ '0'..='9') = char
            && (c != '0' || self.count.is_some())
        {
            let digit = c as usize - '0' as usize;
            self.count = Some((self.count.unwrap_or(0) * 10 + digit).min(MAX_COUNT));
            return Outcome::None;
        }
        let motion = match (key.code, ctrl) {
            (KeyCode::Char('h'), false) | (KeyCode::Left, _) | (KeyCode::Backspace, _) => Some(Motion::Left),
            (KeyCode::Char('l' | ' '), false) | (KeyCode::Right, _) => Some(Motion::Right),
            (KeyCode::Char('j'), false) | (KeyCode::Down, _) | (KeyCode::Char('n' | 'j'), true) => Some(Motion::Down),
            (KeyCode::Char('k'), false) | (KeyCode::Up, _) | (KeyCode::Char('p'), true) => Some(Motion::Up),
            (KeyCode::Char('0'), false) | (KeyCode::Home, _) => Some(Motion::LineStart),
            (KeyCode::Char('^'), false) => Some(Motion::FirstNonBlank),
            (KeyCode::Char('$'), false) | (KeyCode::End, _) => Some(Motion::LineEnd),
            (KeyCode::Char('w'), false) => Some(Motion::Word(false)),
            (KeyCode::Char('W'), false) => Some(Motion::Word(true)),
            (KeyCode::Char('b'), false) => Some(Motion::WordBack(false)),
            (KeyCode::Char('B'), false) => Some(Motion::WordBack(true)),
            (KeyCode::Char('e'), false) => Some(Motion::WordEnd(false)),
            (KeyCode::Char('E'), false) => Some(Motion::WordEnd(true)),
            (KeyCode::Char(';'), false) => Some(Motion::RepeatFind(false)),
            (KeyCode::Char(','), false) => Some(Motion::RepeatFind(true)),
            (KeyCode::Char('H'), false) => Some(Motion::Top),
            (KeyCode::Char('M'), false) => Some(Motion::Middle),
            (KeyCode::Char('L'), false) => Some(Motion::Bottom),
            (KeyCode::Char('G'), false) => Some(Motion::Goto(true)),
            (KeyCode::Char('}'), false) => Some(Motion::ParagraphForward),
            (KeyCode::Char('{'), false) => Some(Motion::ParagraphBack),
            (KeyCode::Char('d'), true) | (KeyCode::PageDown, _) => Some(Motion::HalfDown),
            (KeyCode::Char('u'), true) | (KeyCode::PageUp, _) => Some(Motion::HalfUp),
            (KeyCode::Char('n'), false) => Some(Motion::SearchNext(false)),
            (KeyCode::Char('N'), false) => Some(Motion::SearchNext(true)),
            _ => None,
        };
        if let Some(motion) = motion {
            return self.motion(motion);
        }
        let find = |f| Some(Pending::Find(f));
        let pending = match char {
            Some('g') => Some(Pending::G),
            Some('f') => find(Find::To),
            Some('t') => find(Find::Till),
            Some('F') => find(Find::BackTo),
            Some('T') => find(Find::BackTill),
            Some(c @ ('i' | 'a')) if self.operator.is_some() || self.visual.is_some() => {
                Some(Pending::Object(c == 'a'))
            }
            _ => None,
        };
        if let Some(pending) = pending {
            self.pending = pending;
            return Outcome::None;
        }

        let count = self.take_count();
        let operator = self.operator.take();
        match (key.code, ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c' | '['), true) => {
                if operator.is_none() && count.is_none() {
                    if self.visual.is_none() {
                        return Outcome::Exit;
                    }
                    self.toggle_visual(self.visual.map_or(Visual::Char, |v| v.0));
                }
                Outcome::None
            }
            (KeyCode::Char('q'), false) => Outcome::Exit,
            (KeyCode::Char('v'), false) => {
                self.toggle_visual(Visual::Char);
                Outcome::None
            }
            (KeyCode::Char('V'), false) => {
                self.toggle_visual(Visual::Line);
                Outcome::None
            }
            (KeyCode::Char('v'), true) => {
                self.toggle_visual(Visual::Block);
                Outcome::None
            }
            (KeyCode::Char(c @ ('o' | 'O')), false) => {
                let Some((kind, anchor)) = self.visual else { return Outcome::None };
                let cursor = self.cursor;
                let (anchor, cursor) = if kind == Visual::Block && c == 'O' {
                    // The other corner on the same line.
                    let (ax, cx) = (self.glyph(anchor).x, self.glyph(cursor).x);
                    (
                        Pos { line: anchor.line, col: self.col_at(anchor.line, cx) },
                        Pos { line: cursor.line, col: self.col_at(cursor.line, ax) },
                    )
                } else {
                    (cursor, anchor)
                };
                self.visual = Some((kind, anchor));
                self.cursor = cursor;
                self.want = self.glyph(cursor).x;
                Outcome::None
            }
            (KeyCode::Char(c @ ('y' | 'Y')), false) if self.visual.is_some() => {
                let Some((text, lines)) = self.take_selection(c == 'Y') else { return Outcome::None };
                self.copied(text, lines)
            }
            (KeyCode::Char('y'), false) if operator.is_none() => {
                self.operator = Some(count.unwrap_or(1));
                Outcome::None
            }
            // `yy`, `Y`: whole lines.
            (KeyCode::Char('y'), false) | (KeyCode::Char('Y'), false) => {
                let n = operator.unwrap_or(1) * count.unwrap_or(1);
                let last = (self.cursor.line + n - 1).min(self.lines.len() - 1);
                let (start, end) = (Pos { line: self.cursor.line, col: 0 }, Pos { line: last, col: 0 });
                self.copy_range(start, end, Kind::Linewise)
            }
            (KeyCode::Char('p' | 'P'), false) => match self.take_selection(false) {
                Some((text, _)) => Outcome::Paste(Some(text)),
                None => Outcome::Paste(None),
            },
            // Like Vim's insert and append: back to the terminal with its
            // cursor on the character, or just after it.
            (KeyCode::Char(c @ ('i' | 'a')), false) => {
                let g = self.glyph(self.cursor);
                let x = if c == 'a' { g.x + g.width } else { g.x };
                Outcome::Click(x, self.rows[self.cursor.line])
            }
            (KeyCode::Char('/'), false) => {
                self.prompt = Some((true, String::new()));
                Outcome::None
            }
            (KeyCode::Char('?'), false) => {
                self.prompt = Some((false, String::new()));
                Outcome::None
            }
            (KeyCode::Char('*'), false) => self.search_word(true),
            (KeyCode::Char('#'), false) => self.search_word(false),
            _ => Outcome::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    fn screen(lines: &[&str]) -> Select {
        let width = lines.iter().map(|l| l.width()).max().unwrap_or(1).max(1) as u16 + 4;
        let mut buf = Buffer::empty(Rect::new(0, 0, width, lines.len() as u16));
        for (y, line) in lines.iter().enumerate() {
            buf.set_string(0, y as u16, line, ratatui::style::Style::new());
        }
        let rows = (0..lines.len() as u16).map(|y| (y, false)).collect();
        Select::new(buf, rows, (0, 0)).unwrap()
    }

    fn keys(s: &mut Select, text: &str) -> Vec<Outcome> {
        let mut out = Vec::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            let key = match c {
                '<' if chars.as_str().starts_with("Esc>") => {
                    chars.nth(3);
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
                }
                '<' if chars.as_str().starts_with("C-v>") => {
                    chars.nth(3);
                    KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)
                }
                '<' if chars.as_str().starts_with("CR>") => {
                    chars.nth(2);
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
                }
                c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            };
            out.push(s.key(&key));
        }
        out
    }

    /// The text copied by the last key.
    fn copy(s: &mut Select, text: &str) -> String {
        match keys(s, text).pop() {
            Some(Outcome::Copy(t)) => t,
            other => panic!("{text:?} copied nothing: {other:?}"),
        }
    }

    fn at(s: &Select) -> (usize, usize) {
        (s.cursor.line, s.cursor.col)
    }

    const TEXT: &[&str] = &["$ cargo build --release", "   Compiling foo-bar v0.1.0", "", "error: oops (see `x`)"];

    #[test]
    fn hjkl_counts_and_line_motions() {
        let mut s = screen(TEXT);
        keys(&mut s, "jll");
        assert_eq!(at(&s), (1, 2));
        keys(&mut s, "3l^");
        assert_eq!(at(&s), (1, 3));
        keys(&mut s, "$");
        assert_eq!(at(&s), (1, 26));
        // After $, j/k stay at line ends.
        keys(&mut s, "k");
        assert_eq!(at(&s), (0, 22));
        keys(&mut s, "0G");
        assert_eq!(at(&s), (3, 0));
        keys(&mut s, "2gg");
        assert_eq!(at(&s), (1, 3));
        keys(&mut s, "gg10j");
        assert_eq!(at(&s).0, 3, "counts stop at the last line");
    }

    #[test]
    fn word_motions_cross_lines() {
        let mut s = screen(TEXT);
        keys(&mut s, "w");
        assert_eq!(at(&s), (0, 2));
        keys(&mut s, "ww");
        assert_eq!(at(&s), (0, 14), "-- is punctuation, a word of its own");
        keys(&mut s, "ww");
        assert_eq!(at(&s), (1, 3), "on to the next line");
        keys(&mut s, "W");
        assert_eq!(at(&s), (1, 13));
        keys(&mut s, "e");
        assert_eq!(at(&s), (1, 15));
        keys(&mut s, "E");
        assert_eq!(at(&s), (1, 19));
        keys(&mut s, "b");
        assert_eq!(at(&s), (1, 17));
        keys(&mut s, "B");
        assert_eq!(at(&s), (1, 13));
        keys(&mut s, "ge");
        assert_eq!(at(&s), (1, 11));
        keys(&mut s, "w}");
        assert_eq!(at(&s), (2, 0));
    }

    #[test]
    fn find_and_repeat() {
        let mut s = screen(TEXT);
        keys(&mut s, "fe");
        assert_eq!(at(&s), (0, 17));
        keys(&mut s, ";");
        assert_eq!(at(&s), (0, 19));
        keys(&mut s, ",");
        assert_eq!(at(&s), (0, 17));
        keys(&mut s, "0tb");
        assert_eq!(at(&s), (0, 7));
        keys(&mut s, "$Fr");
        assert_eq!(at(&s), (0, 16));
    }

    #[test]
    fn visual_selections() {
        let mut s = screen(TEXT);
        assert_eq!(copy(&mut s, "wvey"), "cargo");
        assert_eq!(at(&s), (0, 2), "the cursor goes to the start");
        assert!(s.visual.is_none());
        // Blanks inside the text are kept, those after it are not.
        assert_eq!(copy(&mut s, "vjly"), "cargo build --release\n   C");
        assert_eq!(copy(&mut s, "Vjy"), "$ cargo build --release\n   Compiling foo-bar v0.1.0");
        // o swaps ends; a selection made upwards copies the same.
        assert_eq!(copy(&mut s, "veeohy"), " cargo build");
        assert_eq!(copy(&mut s, "jvky"), " cargo build --release\n  ");
        // Block selections copy a column from each line.
        let mut s = screen(&["ab12", "cd34", "ef56"]);
        assert_eq!(copy(&mut s, "ll<C-v>jjly"), "12\n34\n56");
        assert_eq!(s.message.as_deref(), Some("Copied 8 characters"));
        // gv reselects; Esc leaves visual mode, then select mode.
        keys(&mut s, "gv");
        assert!(matches!(s.visual, Some((Visual::Block, _))));
        assert_eq!(keys(&mut s, "<Esc><Esc>"), [Outcome::None, Outcome::Exit]);
    }

    #[test]
    fn yank_with_motions_and_objects() {
        let mut s = screen(TEXT);
        assert_eq!(copy(&mut s, "wyw"), "cargo ");
        assert_eq!(copy(&mut s, "y2w"), "cargo build ");
        assert_eq!(copy(&mut s, "ye"), "cargo");
        assert_eq!(copy(&mut s, "y$"), "cargo build --release");
        assert_eq!(copy(&mut s, "yy"), "$ cargo build --release");
        assert_eq!(copy(&mut s, "2Y"), "$ cargo build --release\n   Compiling foo-bar v0.1.0");
        assert_eq!(s.message.as_deref(), Some("Copied 2 lines"));
        // yw on the last word of a line stops at its end.
        assert_eq!(copy(&mut s, "$byw"), "release");
        assert_eq!(copy(&mut s, "jyiW"), "foo-bar");
        assert_eq!(copy(&mut s, "yaw"), " foo");
        assert_eq!(copy(&mut s, "Gfeyi("), "see `x`");
        assert_eq!(copy(&mut s, "ya)"), "(see `x`)");
        assert_eq!(copy(&mut s, "fxyi`"), "x");
        assert_eq!(copy(&mut s, "ya`"), " `x`");
        // Visual mode picks objects too.
        assert_eq!(copy(&mut s, "0viwy"), "error");
        // Esc cancels a pending y.
        assert_eq!(keys(&mut s, "y<Esc>w"), [Outcome::None, Outcome::None, Outcome::None]);
    }

    #[test]
    fn search() {
        let mut s = screen(TEXT);
        keys(&mut s, "/o<CR>");
        assert_eq!(at(&s), (0, 6));
        keys(&mut s, "n");
        assert_eq!(at(&s), (1, 4));
        keys(&mut s, "N");
        assert_eq!(at(&s), (0, 6));
        // Lowercase is case-insensitive, and searches wrap around.
        keys(&mut s, "?CARGO<CR>");
        assert!(s.message.is_some(), "uppercase is exact");
        keys(&mut s, "?cargo<CR>");
        assert_eq!(at(&s), (0, 2));
        keys(&mut s, "/<Esc>x");
        assert_eq!(at(&s), (0, 2));
        // * finds the whole keyword.
        let mut s = screen(&["foo foobar", "a foo"]);
        keys(&mut s, "*");
        assert_eq!(at(&s), (1, 2));
    }

    #[test]
    fn paste_keys() {
        let mut s = screen(TEXT);
        assert_eq!(keys(&mut s, "p"), [Outcome::Paste(None)]);
        assert_eq!(keys(&mut s, "wvep").pop(), Some(Outcome::Paste(Some("cargo".into()))));
    }

    #[test]
    fn insert_and_append_click() {
        let mut s = screen(TEXT);
        assert_eq!(keys(&mut s, "wi"), [Outcome::None, Outcome::Click(2, 0)]);
        assert_eq!(keys(&mut s, "a"), [Outcome::Click(3, 0)]);
        assert_eq!(keys(&mut s, "ja"), [Outcome::None, Outcome::Click(3, 1)]);
        // After y or while selecting, i and a still start text objects.
        assert_eq!(copy(&mut s, "kyiw"), "cargo");
        assert_eq!(copy(&mut s, "viwy"), "cargo");
    }

    #[test]
    fn wide_characters_and_wrapped_lines() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 2));
        buf.set_string(0, 0, "a界bcd", ratatui::style::Style::new());
        buf.set_string(0, 1, "ef", ratatui::style::Style::new());
        let mut s = Select::new(buf, vec![(0, true), (1, false)], (0, 0)).unwrap();
        keys(&mut s, "l");
        assert_eq!(s.cursor_xy(), (1, 0));
        keys(&mut s, "l");
        assert_eq!(s.cursor_xy(), (3, 0), "a wide character is one step");
        // A wrapped line copies as one.
        assert_eq!(copy(&mut s, "0vjly"), "a界bcdef");
        keys(&mut s, "gv");
        assert_eq!(s.highlight(0), Some(0..6));
    }
}
