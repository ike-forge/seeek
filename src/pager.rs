//! The focused preview: a vim-like cursor, selection and search over its lines.
//!
//! Positions are logical (line, grapheme); wrapping only changes the rows.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::preview::{Line, split_line};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    Chars,
    Lines,
}

/// Both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub from: Pos,
    pub to: Pos,
    pub kind: Select,
}

impl Range {
    pub fn covers(&self, at: Pos) -> bool {
        match self.kind {
            Select::Chars => (self.from..=self.to).contains(&at),
            Select::Lines => (self.from.line..=self.to.line).contains(&at.line),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub line: usize,
    pub from: usize,
    /// Excluded.
    pub to: usize,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub line: usize,
    /// Graphemes of the line in the rows above this one.
    pub start: usize,
    len: usize,
    pub spans: Line,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub enum Word {
    Next,
    Back,
    End,
}

#[derive(Debug, Clone, Default)]
pub struct Pager {
    pub rows: Vec<Row>,
    /// The first row of each line.
    firsts: Vec<usize>,
    pub cursor: Pos,
    /// The cell `j` and `k` aim for.
    want: usize,
    pub scroll: usize,
    /// Cells cut off on the left; only unwrapped lines scroll sideways.
    pub left: usize,
    anchor: Option<(Pos, Select)>,
    pub matches: Vec<Match>,
    /// Where the search started: typing searches from here, `Esc` returns.
    origin: Option<(Pos, usize, usize)>,
    height: usize,
    width: usize,
    wrapped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Other,
}

fn class(grapheme: &str) -> Class {
    match grapheme.chars().next() {
        Some(c) if c.is_whitespace() => Class::Blank,
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
        _ => Class::Other,
    }
}

impl Pager {
    /// Takes the lines anew; the cursor keeps its place as far as they allow.
    pub fn set(&mut self, lines: &[Line], wrap: Option<usize>, height: usize, width: usize) {
        self.rows.clear();
        self.firsts.clear();
        for (n, line) in lines.iter().enumerate() {
            self.firsts.push(self.rows.len());
            let parts = wrap.map_or_else(|| vec![line.clone()], |max| split_line(line, max));
            let mut start = 0;
            for spans in parts {
                let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                let len = text.graphemes(true).count();
                self.rows.push(Row { line: n, start, len, spans, text });
                start += len;
            }
        }
        (self.height, self.width, self.wrapped) = (height.max(1), width, wrap.is_some());
        let cursor = self.clamp(self.cursor);
        if cursor != self.cursor {
            self.cursor = cursor;
            self.anchor = None;
        }
        self.anchor = self.anchor.map(|(at, kind)| (self.clamp(at), kind));
        self.scroll = self.scroll.min(self.bottom());
    }

    pub fn lines(&self) -> usize {
        self.firsts.len()
    }

    fn rows_of(&self, line: usize) -> &[Row] {
        let from = self.firsts.get(line).copied().unwrap_or(self.rows.len());
        let to = self.firsts.get(line + 1).copied().unwrap_or(self.rows.len());
        &self.rows[from..to]
    }

    fn graphemes(&self, line: usize) -> Vec<&str> {
        self.rows_of(line).iter().flat_map(|r| r.text.graphemes(true)).collect()
    }

    fn len(&self, line: usize) -> usize {
        self.rows_of(line).iter().map(|r| r.len).sum()
    }

    /// As in vim's normal mode, never past the last grapheme.
    fn clamp(&self, at: Pos) -> Pos {
        let line = at.line.min(self.lines().saturating_sub(1));
        Pos { line, col: at.col.min(self.len(line).saturating_sub(1)) }
    }

    fn row_of(&self, at: Pos) -> usize {
        let first = self.firsts.get(at.line).copied().unwrap_or(0);
        let inner = self.rows_of(at.line).iter().rposition(|r| r.start <= at.col).unwrap_or(0);
        first + inner
    }

    /// The cell of the cursor within its row.
    fn cell(&self) -> usize {
        self.rows.get(self.row_of(self.cursor)).map_or(0, |r| {
            r.text.graphemes(true).take(self.cursor.col - r.start).map(UnicodeWidthStr::width).sum()
        })
    }

    /// The position at `cell` of `row`, or the row's last.
    fn at(&self, row: usize, cell: usize) -> Pos {
        let Some(row) = self.rows.get(row) else {
            return self.cursor;
        };
        let mut used = 0;
        let col = row
            .text
            .graphemes(true)
            .take_while(|g| {
                used += g.width();
                used <= cell
            })
            .count();
        Pos { line: row.line, col: row.start + col.min(row.len.saturating_sub(1)) }
    }

    fn bottom(&self) -> usize {
        self.rows.len().saturating_sub(self.height)
    }

    /// Scrolls until the cursor shows.
    pub fn follow(&mut self) {
        let row = self.row_of(self.cursor);
        self.scroll = self.scroll.min(row).max((row + 1).saturating_sub(self.height)).min(self.bottom());
        if self.wrapped || self.width == 0 {
            self.left = 0;
            return;
        }
        let cell = self.cell();
        self.left = self.left.min(cell).max((cell + 1).saturating_sub(self.width));
    }

    /// Scrolls the view; a cursor left outside is dragged along.
    pub fn scroll_to(&mut self, to: usize) {
        self.scroll = to.min(self.bottom());
        let row = self.row_of(self.cursor);
        let end = (self.scroll + self.height).min(self.rows.len()).saturating_sub(1);
        let inside = row.max(self.scroll).min(end);
        if inside != row {
            self.cursor = self.at(inside, self.want);
        }
    }

    pub fn goto_row(&mut self, row: usize) {
        self.cursor = self.at(row.min(self.rows.len().saturating_sub(1)), self.want);
        self.follow();
    }

    /// By rows, so that every part of a long wrapped line is reachable.
    pub fn vertical(&mut self, by: isize) {
        self.goto_row(self.row_of(self.cursor).saturating_add_signed(by));
    }

    /// Cursor and view together, as `ctrl-d`.
    pub fn page(&mut self, by: isize) {
        self.scroll = self.scroll.saturating_add_signed(by).min(self.bottom());
        self.vertical(by);
    }

    fn place(&mut self, at: Pos) {
        self.cursor = self.clamp(at);
        self.follow();
        self.want = self.cell();
    }

    /// False at the start of the line.
    pub fn back(&mut self) -> bool {
        let Some(col) = self.cursor.col.checked_sub(1) else {
            return false;
        };
        self.place(Pos { col, ..self.cursor });
        true
    }

    pub fn forward(&mut self) {
        self.place(Pos { col: self.cursor.col + 1, ..self.cursor });
    }

    pub fn line_start(&mut self) {
        self.place(Pos { col: 0, ..self.cursor });
    }

    /// `j` and `k` stay at the end afterwards.
    pub fn line_end(&mut self) {
        self.place(Pos { col: usize::MAX, ..self.cursor });
        self.want = usize::MAX;
    }

    /// vim's `w`, `b`, `e`; an empty line is a word to the first two.
    pub fn word(&mut self, motion: Word) {
        if self.rows.is_empty() {
            return;
        }
        let last = self.lines() - 1;
        let Pos { mut line, mut col } = self.cursor;
        let mut g = self.graphemes(line);
        match motion {
            Word::Next => {
                if let Some(start) = g.get(col).map(|s| class(s)).filter(|c| *c != Class::Blank) {
                    while g.get(col).is_some_and(|s| class(s) == start) {
                        col += 1;
                    }
                }
                loop {
                    while g.get(col).is_some_and(|s| class(s) == Class::Blank) {
                        col += 1;
                    }
                    if col < g.len() || line == last {
                        break;
                    }
                    (line, col) = (line + 1, 0);
                    g = self.graphemes(line);
                    if g.is_empty() {
                        break;
                    }
                }
            }
            Word::End => {
                col += 1;
                loop {
                    while g.get(col).is_some_and(|s| class(s) == Class::Blank) {
                        col += 1;
                    }
                    if col < g.len() || line == last {
                        break;
                    }
                    (line, col) = (line + 1, 0);
                    g = self.graphemes(line);
                }
                if let Some(run) = g.get(col).map(|s| class(s)) {
                    while g.get(col + 1).is_some_and(|s| class(s) == run) {
                        col += 1;
                    }
                }
            }
            Word::Back => loop {
                while col > 0 && class(g[col - 1]) == Class::Blank {
                    col -= 1;
                }
                if col > 0 {
                    let run = class(g[col - 1]);
                    while col > 0 && class(g[col - 1]) == run {
                        col -= 1;
                    }
                    break;
                }
                if line == 0 {
                    break;
                }
                line -= 1;
                g = self.graphemes(line);
                col = g.len();
                if col == 0 {
                    break;
                }
            },
        }
        self.place(Pos { line, col });
    }

    /// The row `y` of the view, `x` cells in.
    pub fn click(&mut self, y: usize, x: usize) {
        let row = self.scroll + y;
        if row < self.rows.len() && y < self.height {
            self.place(self.at(row, self.left + x));
        }
    }

    pub fn select(&mut self, kind: Select) {
        self.anchor = match self.anchor {
            _ if self.rows.is_empty() => None,
            Some((_, held)) if held == kind => None,
            Some((at, _)) => Some((at, kind)),
            None => Some((self.cursor, kind)),
        };
    }

    pub fn deselect(&mut self) -> bool {
        self.anchor.take().is_some()
    }

    pub fn selection(&self) -> Option<Range> {
        let (at, kind) = self.anchor?;
        Some(Range { from: at.min(self.cursor), to: at.max(self.cursor), kind })
    }

    /// The selection, else the cursor line. Spends the selection and returns to
    /// its start. Lines are joined without a final newline: pasted into a shell
    /// it would run.
    pub fn yank(&mut self) -> Option<(String, Range)> {
        if self.rows.is_empty() {
            return None;
        }
        let line = Range { from: self.cursor, to: self.cursor, kind: Select::Lines };
        let selected = self.selection();
        let range = selected.unwrap_or(line);
        let text: Vec<String> = (range.from.line..=range.to.line)
            .map(|n| {
                let g = self.graphemes(n);
                let (mut from, mut to) = (0, g.len());
                if range.kind == Select::Chars {
                    if n == range.from.line {
                        from = range.from.col.min(g.len());
                    }
                    if n == range.to.line {
                        to = (range.to.col + 1).min(g.len());
                    }
                }
                g[from..to.max(from)].concat()
            })
            .collect();
        if selected.is_some() {
            self.anchor = None;
            self.place(range.from);
        }
        Some((text.join("\n"), range))
    }

    pub fn begin_search(&mut self) {
        self.origin = Some((self.cursor, self.scroll, self.left));
        self.matches.clear();
    }

    pub fn cancel_search(&mut self) {
        if let Some((cursor, scroll, left)) = self.origin.take() {
            (self.cursor, self.scroll, self.left) = (self.clamp(cursor), scroll.min(self.bottom()), left);
        }
        self.matches.clear();
    }

    pub fn end_search(&mut self) {
        self.origin = None;
    }

    /// Case-insensitive, within a line.
    pub fn find(&mut self, query: &str) {
        let query = query.to_lowercase();
        self.matches.clear();
        if query.is_empty() {
            return;
        }
        for line in 0..self.lines() {
            // Lowercasing changes lengths: each byte remembers its grapheme.
            let mut text = String::new();
            let mut of = Vec::new();
            for (i, g) in self.graphemes(line).into_iter().enumerate() {
                text += &g.to_lowercase();
                of.resize(text.len(), i);
            }
            let found = text.match_indices(&query).map(|(at, m)| Match {
                line,
                from: of[at],
                to: of[at + m.len() - 1] + 1,
            });
            self.matches.extend(found);
        }
    }

    /// While typing: the first match from where the search started.
    pub fn search(&mut self, query: &str) {
        if let Some((cursor, scroll, left)) = self.origin {
            (self.cursor, self.scroll, self.left) = (self.clamp(cursor), scroll.min(self.bottom()), left);
        }
        self.find(query);
        let from = self.cursor;
        let hit = self.matches.iter().find(|m| m.start() >= from).or(self.matches.first());
        if let Some(at) = hit.map(|m| m.start()) {
            self.place(at);
        }
    }

    /// Wraps around. False without a match.
    pub fn next_match(&mut self, forward: bool) -> bool {
        let from = self.cursor;
        let hit = if forward {
            self.matches.iter().find(|m| m.start() > from).or(self.matches.first())
        } else {
            self.matches.iter().rev().find(|m| m.start() < from).or(self.matches.last())
        };
        let Some(at) = hit.map(|m| m.start()) else {
            return false;
        };
        self.place(at);
        true
    }

    /// The match at or before the cursor, counted from one.
    pub fn match_number(&self) -> usize {
        self.matches.partition_point(|m| m.start() <= self.cursor)
    }

    pub fn matched(&self, at: Pos) -> bool {
        let first = self.matches.partition_point(|m| (m.line, m.to) <= (at.line, at.col));
        self.matches.get(first).is_some_and(|m| m.line == at.line && m.from <= at.col)
    }
}

impl Match {
    fn start(self) -> Pos {
        Pos { line: self.line, col: self.from }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Span;
    use crate::theme::Role;

    fn pager(text: &str, wrap: Option<usize>) -> Pager {
        let lines: Vec<Line> =
            text.split('\n').map(|l| vec![Span { role: Role::text, text: l.into() }]).collect();
        let mut p = Pager::default();
        p.set(&lines, wrap, 3, 10);
        p
    }

    fn at(p: &Pager) -> (usize, usize) {
        (p.cursor.line, p.cursor.col)
    }

    #[test]
    fn j_and_k_remember_the_column_and_the_view_follows() {
        let mut p = pager("abcdef\nab\n\nabcdef\nx", None);
        p.forward();
        p.forward();
        p.forward();
        p.vertical(1);
        assert_eq!(at(&p), (1, 1));
        p.vertical(2);
        assert_eq!((at(&p), p.scroll), ((3, 3), 1));
        p.line_end();
        p.vertical(-3);
        assert_eq!((at(&p), p.scroll), ((0, 5), 0));
        p.scroll_to(2);
        assert_eq!(at(&p).0, 2);
    }

    #[test]
    fn words_cross_lines_as_in_vim() {
        let mut p = pager("foo.bar  baz\n\n  qux", None);
        let mut seen = vec![];
        for _ in 0..5 {
            p.word(Word::Next);
            seen.push(at(&p));
        }
        assert_eq!(seen, [(0, 3), (0, 4), (0, 9), (1, 0), (2, 2)]);
        p.word(Word::Back);
        p.word(Word::Back);
        assert_eq!(at(&p), (0, 9));
        p.word(Word::End);
        assert_eq!(at(&p), (0, 11));
        p.word(Word::End);
        assert_eq!(at(&p), (2, 4));
    }

    #[test]
    fn yanks_ignore_wrapping() {
        let mut p = pager("one two three four\nfive", Some(8));
        assert!(p.rows.len() > 2);
        assert_eq!(p.yank().unwrap().0, "one two three four");
        p.vertical(1);
        assert_eq!(p.cursor.line, 0);
        p.line_start();
        p.select(Select::Chars);
        p.goto_row(usize::MAX);
        assert_eq!(p.yank().unwrap().0, "one two three four\nf");
        p.select(Select::Lines);
        p.goto_row(usize::MAX);
        assert_eq!(p.yank().unwrap().0, "one two three four\nfive");
        assert_eq!(p.selection(), None);
    }

    #[test]
    fn search_is_incremental_and_escape_returns() {
        let mut p = pager("alpha\nbeta Al\nx\ny\nz\nALx", None);
        p.vertical(1);
        p.begin_search();
        p.search("al");
        assert_eq!((at(&p), p.matches.len()), ((1, 5), 3));
        p.search("alx");
        assert_eq!((at(&p), p.scroll), ((5, 0), 3));
        assert!(p.matched(Pos { line: 5, col: 2 }) && !p.matched(Pos { line: 1, col: 5 }));
        p.cancel_search();
        assert_eq!((at(&p), p.scroll, p.matches.len()), ((1, 0), 0, 0));
        p.find("al");
        assert!(p.next_match(true));
        assert!(p.next_match(true));
        assert!(p.next_match(true));
        assert_eq!(at(&p), (0, 0));
        assert!(p.next_match(false));
        assert_eq!(at(&p), (5, 0));
    }

    #[test]
    fn long_lines_scroll_sideways_and_wide_text_counts_cells() {
        let mut p = pager("日本語日本語日本語", None);
        p.line_end();
        assert_eq!((p.cursor.col, p.left), (8, 7));
        p.line_start();
        assert_eq!(p.left, 0);
    }
}
