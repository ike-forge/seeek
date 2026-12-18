//! Draws [`App`]; decides nothing.

use std::ops::Range;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::{
    App, CONFLICT, Cut, Edit, Field, Find, Flash, Focus, Info, Listing, Lit, Overlay, Phase, Picker, Scan,
    Shown, Stage, Tone, overlay_offset,
};
use crate::config::{Choice, Credentials};
use crate::fuzzy::Fuzzy;
use crate::keys::Action;
use crate::layout::{FOOTER, MIN_HEIGHT, MIN_WIDTH};
use crate::location::Location;
use crate::pager::{Pos, Row};
use crate::preview::Tab;
use crate::s3::{Entry, Kind, Target};
use crate::text::{Input, clean, date, size, truncate, width};
use crate::theme::{Role, Theme};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Nerd,
    Unicode,
    Ascii,
}

#[derive(Clone, Copy)]
enum Glyph {
    Bucket,
    Prefix,
    File,
    Text,
    Data,
    Image,
    Archive,
    Cursor,
    Ellipsis,
    Down,
    Dot,
    Done,
    Failed,
    Warning,
    Bookmark,
    Filled,
    Unfilled,
}

impl Level {
    fn of(app: &App) -> Self {
        match app.config.get("glyphs") {
            "unicode" => Self::Unicode,
            "ascii" => Self::Ascii,
            _ => Self::Nerd,
        }
    }

    const fn glyph(self, glyph: Glyph) -> &'static str {
        let (nerd, unicode, ascii) = match glyph {
            Glyph::Bucket => ("\u{f1c0}", "◉", "@"),
            Glyph::Prefix => ("\u{f07b}", "▸", "/"),
            Glyph::File => ("\u{f15b}", "·", "-"),
            Glyph::Text => ("\u{f0f6}", "≡", "-"),
            Glyph::Data => ("\u{f1c9}", "#", "#"),
            Glyph::Image => ("\u{f1c5}", "▣", "-"),
            Glyph::Archive => ("\u{f1c6}", "▤", "-"),
            Glyph::Cursor => ("▌", "▌", ">"),
            Glyph::Ellipsis => ("…", "…", "~"),
            Glyph::Down => ("\u{f019}", "↓", "v"),
            Glyph::Dot => ("·", "·", "-"),
            Glyph::Done => ("✓", "✓", "+"),
            Glyph::Failed => ("✗", "✗", "!"),
            Glyph::Warning => ("\u{f071}", "⚠", "!"),
            Glyph::Bookmark => ("\u{f02e}", "◆", "*"),
            Glyph::Filled => ("━", "━", "="),
            Glyph::Unfilled => ("─", "─", "-"),
        };
        match self {
            Self::Nerd => nerd,
            Self::Unicode => unicode,
            Self::Ascii => ascii,
        }
    }

    fn cut(self, text: &str, max: usize) -> String {
        truncate(text, max, self.glyph(Glyph::Ellipsis))
    }

    fn spinner(self, tick: u64) -> &'static str {
        let frames: &[&str] = match self {
            Self::Ascii => &["|", "/", "-", "\\"],
            Self::Nerd | Self::Unicode => &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
        };
        frames[(tick % frames.len() as u64) as usize]
    }

    fn border(self) -> border::Set<'static> {
        match self {
            Self::Ascii => border::Set {
                top_left: "+",
                top_right: "+",
                bottom_left: "+",
                bottom_right: "+",
                vertical_left: "|",
                vertical_right: "|",
                horizontal_top: "-",
                horizontal_bottom: "-",
            },
            Self::Nerd | Self::Unicode => border::ROUNDED,
        }
    }
}

/// Span colours are dropped: inverted, each would become its own background.
fn flash(line: &mut Line<'_>) -> Style {
    for span in &mut line.spans {
        span.style = Style::default();
    }
    Style::default().add_modifier(Modifier::REVERSED)
}

/// `text` split at `ranges`, the hits in `matched` over `base`. `ranges` are
/// sorted, disjoint and on character boundaries; past `keep` they are dropped,
/// so a cut string does not light its ellipsis.
fn lit(text: &str, ranges: &[Range<usize>], keep: usize, base: Style, matched: Style) -> Vec<Span<'static>> {
    let matched = base.patch(matched);
    let mut spans = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut at = 0;
    for range in ranges {
        let end = range.end.min(keep);
        if range.start < at || range.start >= end || !text.is_char_boundary(end) {
            continue;
        }
        if at < range.start {
            spans.push(Span::styled(text[at..range.start].to_owned(), base));
        }
        spans.push(Span::styled(text[range.start..end].to_owned(), matched));
        at = end;
    }
    if at < text.len() || spans.is_empty() {
        spans.push(Span::styled(text[at..].to_owned(), base));
    }
    spans
}

/// The palette matches the name alone first, then the name and help as one
/// string; the hits split back into the two.
fn palette_hits(fuzzy: Option<&Fuzzy>, name: &str, help: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let Some(fuzzy) = fuzzy else { return (vec![], vec![]) };
    if let Some(hit) = fuzzy.find(name) {
        return (hit.ranges, vec![]);
    }
    let Some(hit) = fuzzy.find(&format!("{name} {help}")) else { return (vec![], vec![]) };
    let skip = name.len() + 1;
    let named = hit.ranges.iter().filter(|r| r.start < name.len()).map(|r| r.start..r.end.min(name.len()));
    let helped = hit.ranges.iter().filter(|r| r.end > skip).map(|r| r.start.max(skip) - skip..r.end - skip);
    (named.collect(), helped.collect())
}

fn icon(entry: &Entry) -> (Glyph, Role) {
    match entry.kind {
        Kind::Bucket => (Glyph::Bucket, Role::bucket),
        Kind::Prefix => (Glyph::Prefix, Role::prefix),
        Kind::Object => {
            let ext = entry.name.rsplit_once('.').map_or("", |e| e.1).to_ascii_lowercase();
            let glyph = match ext.as_str() {
                "md" | "txt" | "log" | "html" | "htm" | "rst" => Glyph::Text,
                "json" | "jsonl" | "csv" | "tsv" | "yaml" | "yml" | "toml" | "xml" | "parquet" | "avro" => {
                    Glyph::Data
                }
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => Glyph::Image,
                "gz" | "zip" | "tar" | "tgz" | "zst" | "bz2" | "xz" | "7z" => Glyph::Archive,
                _ => Glyph::File,
            };
            (glyph, Role::object)
        }
    }
}

struct Ui<'a, 'f> {
    app: &'a App,
    theme: Theme,
    level: Level,
    frame: &'a mut Frame<'f>,
}

pub fn draw(app: &App, frame: &mut Frame<'_>) {
    let theme = app.style();
    let area = frame.area();
    frame.render_widget(Block::new().style(theme.base()), area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        frame.render_widget(Paragraph::new("too small; q quits"), area);
        return;
    }
    let mut ui = Ui { app, theme, level: Level::of(app), frame };
    let areas = app.drawn();
    ui.header(areas.header);
    ui.parent(areas.parent);
    ui.objects(areas.objects);
    ui.preview(areas.preview);
    ui.status(areas.status);
    ui.bar(areas.bar);
    if let Some(overlay) = &app.overlay {
        ui.overlay(overlay, app.dialog_area(overlay));
    }
}

impl Ui<'_, '_> {
    fn fg(&self, role: Role) -> Style {
        self.theme.fg(role)
    }

    fn span<'s>(&self, role: Role, text: impl Into<std::borrow::Cow<'s, str>>) -> Span<'s> {
        Span::styled(text, self.fg(role))
    }

    /// `text` cut to `cells` and padded to them, what `fuzzy` hit in it lit.
    fn found(&self, text: &str, fuzzy: Option<&Fuzzy>, cells: usize, base: Style) -> Vec<Span<'static>> {
        let ranges = fuzzy.and_then(|f| f.find(text)).map(|h| h.ranges).unwrap_or_default();
        self.hits(text, &ranges, cells, base)
    }

    fn hits(&self, text: &str, ranges: &[Range<usize>], cells: usize, base: Style) -> Vec<Span<'static>> {
        let cut = self.level.cut(text, cells);
        let marker = self.level.glyph(Glyph::Ellipsis);
        let keep = if cut == text { cut.len() } else { cut.strip_suffix(marker).unwrap_or(&cut).len() };
        let mut spans = lit(&cut, ranges, keep, base, self.theme.matched());
        let pad = cells.saturating_sub(width(&cut));
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), base));
        }
        spans
    }

    fn line(&mut self, area: Rect, y: u16, line: Line<'_>, wash: Option<Style>) {
        if y >= area.height {
            return;
        }
        let row = Rect::new(area.x, area.y + y, area.width, 1);
        if let Some(wash) = wash {
            self.frame.buffer_mut().set_style(row, wash);
        }
        self.frame.render_widget(line, row);
    }

    fn dialog(&mut self, area: Rect, title: &str) -> Rect {
        self.frame.render_widget(Clear, area);
        let block = Block::bordered()
            .border_set(self.level.border())
            .border_style(self.fg(Role::border_focused))
            .style(self.theme.base())
            .title(Span::styled(
                format!(" {title} "),
                self.fg(Role::border_focused).add_modifier(Modifier::BOLD),
            ));
        let mut inner = block.inner(area);
        self.frame.render_widget(block, area);
        let overlay = self.app.overlay.as_ref();
        for button in overlay.map(|o| self.app.buttons(o, area)).unwrap_or_default() {
            let band = self.theme.wash(Role::marked_bg);
            let line = Line::from(vec![
                self.span(Role::shortcut, format!(" {}", button.glyph)),
                self.span(Role::text, format!(" {} ", button.name)),
            ]);
            self.line(button.area, 0, line, Some(band));
        }
        inner.height = inner.height.saturating_sub(FOOTER);
        inner
    }

    fn panel(&mut self, area: Rect, title: Line<'_>, focused: bool) -> Rect {
        let role = if focused { Role::border_focused } else { Role::border };
        let block =
            Block::bordered().border_set(self.level.border()).border_style(self.fg(role)).title(title);
        let inner = block.inner(area);
        self.frame.render_widget(block, area);
        inner
    }

    fn focused(&self, focus: Focus) -> bool {
        self.app.overlay.is_none() && self.app.focus == focus
    }

    fn header(&mut self, area: Rect) {
        let app = self.app;
        let conn = if app.choosing { "not connected".into() } else { clean(&app.conn.label()) };
        let uri = clean(&app.at.uri());
        let room = usize::from(area.width).saturating_sub(2);
        // Always shown whole; the connection gives way first.
        let access = if app.choosing { "" } else { app.conn.access() };
        let room = room.saturating_sub(width(access) + 1);
        let conn = self.level.cut(&conn, room / 3);
        let left = room.saturating_sub(width(&conn) + 2);
        // The end of the path is what tells locations apart.
        let uri = if width(&uri) > left {
            let mut tail: &str = &uri;
            while width(tail) + 1 > left {
                let mut chars = tail.chars();
                if chars.next().is_none() {
                    break;
                }
                tail = chars.as_str();
            }
            format!("{}{tail}", self.level.glyph(Glyph::Ellipsis))
        } else {
            uri
        };
        let gap = room.saturating_sub(width(&uri) + width(&conn));
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled(uri, self.fg(Role::accent).add_modifier(Modifier::BOLD)),
            Span::raw(" ".repeat(gap)),
            self.span(Role::text_dim, conn),
            Span::raw(" "),
            if app.conn.writable {
                Span::styled(access, self.fg(Role::warning).add_modifier(Modifier::BOLD))
            } else {
                self.span(Role::text_faint, access)
            },
        ]);
        self.line(area, 0, line, None);
    }

    fn row(
        &self,
        bucket: &str,
        entry: &Entry,
        cells: usize,
        detail: bool,
        fuzzy: Option<&Fuzzy>,
    ) -> Line<'static> {
        let (glyph, role) = icon(entry);
        // In the shortcut colour, so it differs from a mark's band and from every kind's icon.
        let (glyph, badge) = if self.app.bookmarked(bucket, entry) {
            (Glyph::Bookmark, Role::shortcut)
        } else {
            (glyph, role)
        };
        let mut name = entry.name.clone();
        if entry.kind == Kind::Bucket {
            name.push('/');
        }
        let when = entry.modified.map(date).unwrap_or_default();
        let bytes = if entry.kind == Kind::Object { size(entry.size) } else { String::new() };
        let info = match detail {
            false => String::new(),
            true if cells >= 52 => format!(" {bytes:>6}  {when:16}"),
            true if cells >= 34 => format!(" {bytes:>6}  {:10}", when.get(..10).unwrap_or("")),
            true => format!(" {bytes:>6}"),
        };
        let room = cells.saturating_sub(width(&info) + 2);
        let mut spans = vec![self.span(badge, format!("{} ", self.level.glyph(glyph)))];
        spans.extend(self.found(&name, fuzzy, room, self.fg(role)));
        spans.push(self.span(Role::text_faint, info));
        Line::from(spans)
    }

    fn parent(&mut self, area: Rect) {
        if area.width == 0 {
            return;
        }
        let app = self.app;
        let Some(column) = app.parent_rows() else {
            self.panel(area, Line::default(), false);
            return;
        };
        let (entries, filter) = (column.rows, column.filter);
        let mut title = vec![self.span(Role::text_dim, column.title)];
        if !filter.is_empty() {
            title.push(self.span(Role::text_faint, format!(" /{}", clean(filter))));
        }
        let inner = self.panel(area, Line::from(title), false);
        let fuzzy = Fuzzy::new(filter);
        let at = column.here.and_then(|here| entries.iter().position(|e| e.key == here));
        let rows = usize::from(inner.height);
        let offset = overlay_offset(at.unwrap_or(0), rows);
        for (y, entry) in entries.iter().enumerate().skip(offset).take(rows) {
            let here = Some(y) == at;
            let mark = if here { self.level.glyph(Glyph::Cursor) } else { " " };
            let mut line = self.row(
                &app.at.bucket,
                entry,
                usize::from(inner.width).saturating_sub(1),
                false,
                fuzzy.as_ref(),
            );
            line.spans.insert(0, self.span(Role::text_dim, mark));
            let wash = here.then(|| self.theme.wash(Role::marked_bg));
            self.line(inner, (y - offset) as u16, line, wash);
        }
    }

    fn objects(&mut self, area: Rect) {
        if area.width == 0 {
            return;
        }
        let app = self.app;
        let focused = self.focused(Focus::Objects);
        let empty = Listing::default();
        let listing = app.listing().unwrap_or(&empty);
        let more = if listing.next.is_some() { "+" } else { "" };
        let total = listing.entries.len();
        let count = if app.filter.text.is_empty() {
            format!("{total}{more}")
        } else {
            format!("{} of {total}{more}", app.visible.len())
        };
        let name = if app.finding { "Found" } else { "Objects" };
        let mut title = vec![
            self.span(if focused { Role::border_focused } else { Role::text_dim }, name),
            self.span(Role::text_faint, format!(" {count}")),
        ];
        let arrow = if app.reverse { " reversed" } else { "" };
        if app.sort != crate::app::Sort::Name || app.reverse {
            title.push(self.span(Role::text_faint, format!(" by {}{arrow}", app.sort.name())));
        }
        if let Some(find) = app.found() {
            title.push(self.scan_state(find));
        }
        let inner = self.panel(area, Line::from(title), focused);
        if app.visible.is_empty() {
            self.vacant(inner, listing, &app.at);
            return;
        }
        let cells = usize::from(inner.width).saturating_sub(1);
        let fuzzy = Fuzzy::new(&app.filter.text);
        for (y, row) in (app.offset..app.visible.len()).take(usize::from(inner.height)).enumerate() {
            let Some(entry) = listing.entries.get(app.visible[row]) else {
                continue;
            };
            let cursor = row == app.cursor;
            let marked = app.marks.contains(&entry.key) || app.ranged(row);
            let mut line = self.row(&app.at.bucket, entry, cells, true, fuzzy.as_ref());
            let bar = if cursor { self.level.glyph(Glyph::Cursor) } else { " " };
            line.spans.insert(0, self.span(Role::border_focused, if focused { bar } else { " " }));
            let lit =
                matches!(&app.flash, Some(Flash { lit: Lit::Rows(keys), .. }) if keys.contains(&entry.key));
            let wash = if lit {
                Some(flash(&mut line))
            } else if cursor && focused {
                Some(self.theme.wash(Role::selection))
            } else if marked || cursor {
                Some(self.theme.wash(Role::marked_bg))
            } else {
                None
            };
            self.line(inner, y as u16, line, wash);
        }
    }

    /// How far the search got; a cut or a failure is never left out.
    fn scan_state(&self, find: &Find) -> Span<'static> {
        let (glyph, role, text) = match (find.cut, &find.scan) {
            (Some(Cut::Limit(n)), _) => {
                (Glyph::Warning, Role::warning, format!("cut at {}", crate::text::grouped(n as u64)))
            }
            (Some(Cut::Stopped), _) => (Glyph::Warning, Role::warning, "stopped".into()),
            (None, Scan::Failed(_)) => (Glyph::Failed, Role::error, "incomplete".into()),
            (None, Scan::Running) => {
                return self.span(Role::info, format!(" {} scanning", self.level.spinner(self.app.ticks)));
            }
            (None, Scan::Done) => return self.span(Role::text_faint, " complete"),
        };
        Span::styled(
            format!(" {} {text}", self.level.glyph(glyph)),
            self.fg(role).add_modifier(Modifier::BOLD),
        )
    }

    fn vacant(&mut self, area: Rect, listing: &Listing, at: &Location) {
        let key = |a| self.app.keymap.label(a).to_owned();
        if let Some(find) = self.app.found() {
            let (mut text, role) = match &find.scan {
                Scan::Failed(e) if listing.entries.is_empty() => (e.message.clone(), Role::error),
                Scan::Running if listing.entries.is_empty() => ("scanning".into(), Role::text_dim),
                _ if listing.entries.is_empty() => {
                    ("Nothing below here. Esc goes back.".into(), Role::text_dim)
                }
                _ => ("Nothing matches. Esc clears the query.".into(), Role::text_dim),
            };
            if let Some(gap) = find.gap() {
                text += &format!("\n\n{} The {gap}.", self.level.glyph(Glyph::Warning));
            }
            self.wrapped(area, &text, role);
            return;
        }
        let (text, role) = if self.app.choosing {
            ("Not connected.".into(), Role::text_dim)
        } else if let Some(error) = &listing.error {
            let hint = if error.denied() && at.is_root() {
                format!("These credentials cannot list buckets. {} opens one by name.", key(Action::Goto))
            } else {
                format!("{}: retry. {}: another connection.", key(Action::Refresh), key(Action::Connections))
            };
            let asked = clean(&self.app.conn.label());
            (format!("{}\n\nAsked as {asked}.\n\n{hint}", error.message), Role::error)
        } else if listing.loading {
            ("loading".into(), Role::text_dim)
        } else if !self.app.filter.text.is_empty() {
            ("Nothing matches the filter. Esc clears it.".into(), Role::text_dim)
        } else if at.is_root() {
            (format!("No buckets. {} opens one by name.", key(Action::Goto)), Role::text_dim)
        } else {
            (format!("Nothing here. h: parent. {}: refresh.", key(Action::Refresh)), Role::text_dim)
        };
        self.wrapped(area, &text, role);
    }

    fn wrapped(&mut self, area: Rect, text: &str, role: Role) {
        let body =
            Paragraph::new(text.to_owned()).style(self.fg(role)).wrap(ratatui::widgets::Wrap { trim: false });
        self.frame.render_widget(body, area);
    }

    fn preview(&mut self, area: Rect) {
        if area.width == 0 {
            return;
        }
        let app = self.app;
        let focused = self.focused(Focus::Preview);
        if app.preview.is_none() {
            // A folder: its contents, no tabs.
            let mut title = vec![self.span(Role::text_dim, "Contents")];
            let at = app.entry().and_then(|e| App::child(&app.at, e));
            if let Some(listing) = at.and_then(|at| app.listings.get(&at)).filter(|l| !l.loading) {
                title.push(self.span(Role::text_faint, format!(" {}", listing.entries.len())));
            }
            let inner = self.panel(area, Line::from(title), focused);
            self.child(inner);
            return;
        }
        let mut title = vec![];
        for (i, tab) in Tab::ALL.into_iter().enumerate() {
            if i > 0 {
                title.push(self.span(Role::text_faint, " - "));
            }
            title.push(if tab == app.tab {
                let role = if focused { Role::border_focused } else { Role::text };
                Span::styled(tab.name(), self.fg(role).add_modifier(Modifier::BOLD | Modifier::UNDERLINED))
            } else {
                self.span(Role::text_faint, tab.name())
            });
        }
        let cut = app
            .preview
            .as_ref()
            .is_some_and(|p| matches!(&p.shown, Shown::Ready { doc, .. } if doc.truncated));
        if cut && app.tab != Tab::Info {
            title.push(self.span(Role::warning, " truncated"));
        }
        let inner = self.panel(area, Line::from(title), focused);
        match app.preview.as_ref().map(|p| &p.shown) {
            Some(Shown::Loading) => self.wrapped(inner, "loading", Role::text_dim),
            Some(Shown::Failed(e)) => {
                let text = format!("{}\n\n{}: retry", e.message, app.keymap.label(Action::Refresh));
                let body = Rect { x: inner.x + 1, width: inner.width.saturating_sub(1), ..inner };
                self.wrapped(body, &text, Role::error);
            }
            Some(Shown::Ready { .. }) => {
                let rows = usize::from(inner.height);
                for (y, row) in app.pager.rows.iter().skip(app.pager.scroll).take(rows).enumerate() {
                    let here = focused && row.line == app.pager.cursor.line;
                    let wash =
                        (here && app.pager.selection().is_none()).then(|| self.theme.wash(Role::marked_bg));
                    let line = self.text_row(row, usize::from(inner.width), focused);
                    self.line(inner, y as u16, line, wash);
                }
            }
            None => {}
        }
    }

    /// A row of the preview from the cell the pager scrolled to, with matches,
    /// selection, flash and cursor laid over its colours.
    fn text_row(&self, row: &Row, cells: usize, focused: bool) -> Line<'static> {
        let app = self.app;
        let pager = &app.pager;
        let selected = pager.selection().filter(|_| focused);
        let lit = match &app.flash {
            Some(Flash { lit: Lit::Text(range), .. }) => Some(*range),
            _ => None,
        };
        let cursor = (focused && pager.cursor.line == row.line).then_some(pager.cursor.col);
        let style = |col: usize, role: Role| {
            let at = Pos { line: row.line, col };
            if lit.is_some_and(|r| r.covers(at)) {
                return Style::default().add_modifier(Modifier::REVERSED);
            }
            let mut style = self.fg(role);
            if selected.is_some_and(|r| r.covers(at)) {
                style = style.patch(self.theme.wash(Role::selection));
            } else if pager.matched(at) {
                style = style.patch(self.theme.wash(Role::match_bg));
            }
            if cursor == Some(col) {
                // Without colour the selection is reversed already.
                style = if style.add_modifier.contains(Modifier::REVERSED) {
                    style.remove_modifier(Modifier::REVERSED)
                } else {
                    style.add_modifier(Modifier::REVERSED)
                };
            }
            style
        };
        let mut spans: Vec<Span<'static>> = vec![];
        let mut push = |text: &str, style: Style| match spans.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push_str(text),
            _ => spans.push(Span::styled(text.to_owned(), style)),
        };
        let (mut col, mut x) = (row.start, 0);
        let mut roles = row.spans.iter().map(|s| (s.text.len(), s.role));
        let (mut end, mut role) = (0, Role::text);
        for (byte, g) in row.text.grapheme_indices(true) {
            while byte >= end {
                let Some(next) = roles.next() else { break };
                (end, role) = (end + next.0, next.1);
            }
            let w = width(g);
            if x >= pager.left + cells {
                break;
            }
            if x >= pager.left {
                push(g, style(col, role));
            } else if x + w > pager.left {
                push(&" ".repeat(x + w - pager.left), style(col, role));
            }
            x += w;
            col += 1;
        }
        // An empty line still shows the cursor and the selection.
        if row.text.is_empty() {
            push(" ", style(0, Role::text));
        }
        Line::from(spans)
    }

    fn child(&mut self, area: Rect) {
        let app = self.app;
        let Some(at) = app.entry().and_then(|e| App::child(&app.at, e)) else {
            return;
        };
        let Some(listing) = app.listings.get(&at) else {
            self.wrapped(area, "loading", Role::text_dim);
            return;
        };
        if listing.entries.is_empty() {
            let text = match &listing.error {
                Some(e) => (e.message.clone(), Role::error),
                None if listing.loading => ("loading".into(), Role::text_dim),
                None => ("empty".into(), Role::text_dim),
            };
            self.wrapped(area, &text.0, text.1);
            return;
        }
        for (y, entry) in listing.entries.iter().take(usize::from(area.height)).enumerate() {
            let line = self.row(&at.bucket, entry, usize::from(area.width), true, None);
            self.line(area, y as u16, line, None);
        }
    }

    fn status(&mut self, area: Rect) {
        let app = self.app;
        if app.filtering || app.searching {
            let (label, input) = match (app.searching, app.finding) {
                (true, _) => ("search: ", &app.search),
                (false, true) => ("find: ", &app.filter),
                (false, false) => ("filter: ", &app.filter),
            };
            // What the search left out stays beside the query, at most half the row.
            let gap = app.found().and_then(Find::gap).filter(|_| !app.searching).map(|gap| {
                let text = format!("{} {gap} ", self.level.glyph(Glyph::Warning));
                self.level.cut(&text, usize::from(area.width) / 2)
            });
            let used = gap.as_deref().map_or(0, width) as u16;
            let left = Rect { width: area.width - used, ..area };
            if let Some(gap) = gap {
                let right = Rect { x: area.x + left.width, width: used, ..area };
                self.line(right, 0, Line::from(self.span(Role::warning, gap)), None);
            }
            self.input(left, label, input);
            return;
        }
        let mut spans = vec![Span::raw(" ")];
        for job in &app.jobs {
            let down = self.level.glyph(Glyph::Down);
            let text = match &job.phase {
                Phase::Planning => format!("{down} listing what to download  "),
                Phase::Running { done, files, bytes, total, .. } => {
                    let percent = (bytes * 100).checked_div(*total).unwrap_or(100);
                    format!("{down} {done}/{files} files {} of {} {percent}%  ", size(*bytes), size(*total))
                }
            };
            spans.push(self.span(Role::info, text));
        }
        if let Some(d) = &app.deleting {
            let text = format!("{} deleting {}/{} objects  ", self.level.spinner(app.ticks), d.done, d.total);
            spans.push(self.span(Role::warning, text));
        }
        if let Some(toast) = &app.toast {
            let (role, prefix) = match toast.tone {
                Tone::Info => (Role::text_dim, ""),
                Tone::Success => (Role::success, ""),
                Tone::Warning => (Role::warning, self.level.glyph(Glyph::Warning)),
                Tone::Error => (Role::error, "error: "),
            };
            let gap = if prefix.is_empty() || prefix.ends_with(' ') { "" } else { " " };
            spans.push(self.span(role, format!("{prefix}{gap}{}", toast.text)));
        } else {
            let dot = self.level.glyph(Glyph::Dot);
            let mut facts = vec![];
            if !app.visible.is_empty() {
                facts.push(format!("{}/{}", app.cursor + 1, app.visible.len()));
            }
            if !app.marks.is_empty() || app.anchor.is_some() {
                let picked = app.selection();
                facts.push(format!(
                    "{} selected {}",
                    picked.len(),
                    size(picked.iter().map(|t| t.size).sum())
                ));
            }
            if !app.filter.text.is_empty() {
                let label = if app.finding { "find" } else { "filter" };
                facts.push(format!("{label}: {}", app.filter.text));
            }
            if app.listing().is_some_and(|l| l.loading) {
                facts.push("loading".into());
            }
            if app.listing().is_some_and(|l| l.error.is_some() && !l.entries.is_empty()) {
                facts.push("listing incomplete, r retries".into());
            }
            let pager = &app.pager;
            if !app.search.text.is_empty() {
                facts.push(format!("match {} of {}", pager.match_number(), pager.matches.len()));
            }
            if app.focus == Focus::Preview && !pager.rows.is_empty() {
                let at = pager.cursor;
                facts.push(format!("line {} of {} col {}", at.line + 1, pager.lines(), at.col + 1));
            }
            spans.push(self.span(Role::text_dim, facts.join(&format!(" {dot} "))));
            if let Some(gap) = app.found().and_then(Find::gap) {
                let sep = if facts.is_empty() { "" } else { "  " };
                let text = format!("{sep}{} {gap}", self.level.glyph(Glyph::Warning));
                spans.push(self.span(Role::warning, text));
            }
        }
        self.line(area, 0, Line::from(spans), None);
    }

    fn bar(&mut self, area: Rect) {
        let mut spans = vec![];
        // Each entry but the last takes " key name |", the width `bar_at` counts.
        let shown = self.app.bar_shown();
        let last = shown.len().saturating_sub(1);
        for (i, (key, name, _)) in shown.into_iter().enumerate() {
            spans.push(Span::raw(" "));
            spans.push(self.span(Role::shortcut, key));
            spans.push(self.span(Role::text_dim, format!(" {name} ")));
            if i < last {
                spans.push(self.span(Role::border, "|"));
            }
        }
        self.line(area, 0, Line::from(spans), None);
    }

    fn input(&mut self, area: Rect, label: &str, input: &Input) {
        let room = usize::from(area.width).saturating_sub(width(label) + 2).max(1);
        let mut before = &input.text[..input.cursor];
        while width(before) >= room {
            let mut chars = before.chars();
            chars.next();
            before = chars.as_str();
        }
        let shown = format!("{before}{}", &input.text[input.cursor..]);
        let x = area.x + 1 + (width(label) + width(before)) as u16;
        let line = Line::from(vec![
            Span::raw(" "),
            self.span(Role::accent, label.to_owned()),
            self.span(Role::text, shown),
        ]);
        self.line(area, 0, line, None);
        self.frame.set_cursor_position(Position::new(x.min(area.right().saturating_sub(1)), area.y));
    }

    fn below(area: Rect, y: u16) -> Rect {
        let y = y.min(area.height);
        Rect::new(area.x, area.y + y, area.width, area.height - y)
    }

    /// The search shows beside the buttons, and only once there is one.
    fn picker(&mut self, area: Rect, inner: Rect, picker: &Picker, rows: Vec<Line<'_>>) {
        self.choices(inner, picker.cursor, rows);
        if !picker.searching {
            return;
        }
        let overlay = self.app.overlay.as_ref();
        let buttons = overlay.map(|o| self.app.buttons(o, area)).unwrap_or_default();
        let right = buttons.iter().map(|b| b.area.x).min().unwrap_or(inner.right());
        let width = right.saturating_sub(inner.x);
        if area.height >= 3 + FOOTER {
            self.input(Rect::new(inner.x, area.bottom() - 2, width, 1), "/", &picker.search);
        }
    }

    fn choices(&mut self, area: Rect, cursor: usize, rows: Vec<Line<'_>>) {
        let shown = usize::from(area.height);
        let offset = overlay_offset(cursor, shown);
        let flashed = match &self.app.flash {
            Some(Flash { lit: Lit::Log(row), .. })
                if matches!(self.app.overlay, Some(Overlay::Log { .. })) =>
            {
                Some(*row)
            }
            _ => None,
        };
        for (y, mut line) in rows.into_iter().enumerate().skip(offset).take(shown) {
            let here = y == cursor;
            let mark = if here { self.level.glyph(Glyph::Cursor) } else { " " };
            line.spans.insert(0, self.span(Role::border_focused, mark));
            let wash = if flashed == Some(y) {
                Some(flash(&mut line))
            } else {
                here.then(|| self.theme.wash(Role::selection))
            };
            self.line(area, (y - offset) as u16, line, wash);
        }
    }

    fn overlay(&mut self, overlay: &Overlay, area: Rect) {
        let app = self.app;
        match overlay {
            Overlay::Palette(picker) => {
                let inner = self.dialog(area, "Commands");
                let fuzzy = Fuzzy::new(&picker.search.text);
                let rows = app
                    .palette_rows(&picker.search.text)
                    .into_iter()
                    .map(|s| {
                        // A disabled command is greyed out whole, its help unchanged.
                        let off = app.unavailable(s.action).is_some();
                        let role = |on| if off { Role::border } else { on };
                        let (name, help) = palette_hits(fuzzy.as_ref(), s.name, s.help);
                        let mut spans = vec![
                            self.span(
                                role(Role::shortcut),
                                format!("{:<9}", app.keymap.label_in(s.action, app.focus == Focus::Preview)),
                            ),
                            self.span(role(Role::text_faint), format!("{:<8} ", s.group)),
                        ];
                        let cells = width(s.name).max(21);
                        spans.extend(self.hits(s.name, &name, cells, self.fg(role(Role::text))));
                        spans.extend(self.hits(s.help, &help, width(s.help), self.fg(role(Role::text_dim))));
                        Line::from(spans)
                    })
                    .collect();
                self.picker(area, inner, picker, rows);
            }
            Overlay::Themes { cursor, .. } => {
                let inner = self.dialog(area, "Theme");
                let rows =
                    app.themes.iter().map(|t| Line::from(self.span(Role::text, t.0.as_str()))).collect();
                self.choices(inner, *cursor, rows);
            }
            Overlay::Connections(picker) => {
                let inner = self.dialog(area, "Connection");
                let fuzzy = Fuzzy::new(&picker.search.text);
                let choices = app.connection_rows(&picker.search.text);
                if choices.is_empty() {
                    let text = if picker.search.text.is_empty() {
                        "None found. Add a profile to ~/.aws/credentials or a [connections.name] table to the config."
                    } else {
                        "No match."
                    };
                    self.wrapped(inner, text, Role::text_dim);
                    self.picker(area, inner, picker, vec![]);
                    return;
                }
                // The name column fits the longest name, up to a third of the row;
                // the host takes what is left, both cut with an ellipsis.
                let room = usize::from(inner.width).saturating_sub(1 + 13);
                let names: Vec<String> = choices
                    .iter()
                    .map(|c| match c {
                        Choice::Connection(n) | Choice::Profile(n) => clean(n),
                    })
                    .collect();
                let column = names.iter().map(|n| width(n)).max().unwrap_or(0).clamp(24, (room / 3).max(24));
                let rows = choices
                    .iter()
                    .zip(names)
                    .map(|(c, name)| {
                        let kind = match c {
                            Choice::Connection(_) => "seeek config",
                            Choice::Profile(_) => "AWS profile",
                        };
                        let conn = app.config.pick(c);
                        let access = if conn.writable { " read-write" } else { "" };
                        let mut spans = vec![self.span(Role::text_faint, format!("{kind:<12} "))];
                        spans.extend(self.found(&name, fuzzy.as_ref(), column, self.fg(Role::text)));
                        let left = room.saturating_sub(column + 1 + access.len());
                        spans.push(Span::raw(" "));
                        spans.push(self.span(Role::text_dim, self.level.cut(&clean(conn.place()), left)));
                        if !access.is_empty() {
                            spans.push(self.span(Role::warning, access));
                        }
                        Line::from(spans)
                    })
                    .collect();
                self.picker(area, inner, picker, rows);
            }
            Overlay::Goto(input) => {
                let inner = self.dialog(area, "Go to bucket or prefix");
                self.input(inner, "", input);
            }
            Overlay::Download { input, targets, error, hints } => {
                self.download(area, input, targets, error.as_deref(), hints)
            }
            Overlay::Conflict { plan, cursor, .. } => {
                let inner = self.dialog(area, "Files exist");
                let text = format!("{} of {} files already exist in", plan.conflicts, plan.items.len());
                self.line(inner, 0, Line::from(self.span(Role::warning, text)), None);
                let dest = self.level.cut(&clean(&plan.dest.to_string_lossy()), usize::from(inner.width));
                self.line(inner, 1, Line::from(self.span(Role::text, dest)), None);
                if !plan.rejected.is_empty() {
                    let text = format!("{} keys have no safe local path", plan.rejected.len());
                    self.line(inner, 2, Line::from(self.span(Role::warning, text)), None);
                }
                let rows = CONFLICT.iter().map(|c| Line::from(self.span(Role::text, *c))).collect();
                self.choices(Self::below(inner, 4), *cursor, rows);
            }
            Overlay::Delete { targets, removal, .. } => self.delete(area, targets, removal.as_ref()),
            Overlay::Edit(edit) => self.edit(area, edit),
            Overlay::Copy { targets, cursor } => self.copy(area, targets, *cursor),
            Overlay::ReadOnly => {
                let inner = self.dialog(area, "Read-only");
                let text = format!(
                    "{} is read-only; nothing was deleted.\n\nSet access = \"read-write\" on the connection to allow deleting.",
                    clean(&app.conn.label())
                );
                let body = Rect { x: inner.x + 1, width: inner.width.saturating_sub(1), ..inner };
                self.wrapped(body, &text, Role::error);
            }
            Overlay::Quit => {
                let inner = self.dialog(area, "Quit");
                let mut y = 0;
                if !app.jobs.is_empty() {
                    let text = format!(
                        "{} download(s) still running; unfinished files are discarded.",
                        app.jobs.len()
                    );
                    self.line(inner, y, Line::from(self.span(Role::warning, text)), None);
                    y += 1;
                }
                if app.deleting.is_some() {
                    let text = "A deletion is still running; quitting stops it part way.";
                    self.line(inner, y, Line::from(self.span(Role::warning, text)), None);
                }
            }
            Overlay::Info(info) => self.info(area, info),
            Overlay::Log { cursor } => {
                let inner = self.dialog(area, "Command log");
                if app.log.is_empty() {
                    self.wrapped(inner, "Nothing ran yet.", Role::text_dim);
                }
                let room = usize::from(inner.width).saturating_sub(3);
                let rows = app
                    .log
                    .iter()
                    .map(|(tone, text)| {
                        let (role, sign) = match tone {
                            Tone::Error => (Role::error, "! "),
                            Tone::Warning => (Role::warning, "! "),
                            _ => (Role::text, "$ "),
                        };
                        let text = self.level.cut(&clean(text), room);
                        Line::from(vec![self.span(Role::text_faint, sign), self.span(role, text)])
                    })
                    .collect();
                self.choices(inner, *cursor, rows);
            }
            Overlay::Diagnostics { scroll } => {
                let inner = self.dialog(area, "Configuration");
                let notes: Vec<String> = app.diagnostics.iter().skip(*scroll).map(|n| clean(n)).collect();
                if notes.is_empty() {
                    self.wrapped(inner, "No problems.", Role::text_dim);
                } else {
                    self.wrapped(inner, &notes.join("\n"), Role::warning);
                }
            }
        }
    }

    /// What is counted and how far stay put; the totals scroll below them.
    fn info(&mut self, area: Rect, info: &Info) {
        let inner = self.dialog(area, "Info");
        let room = usize::from(inner.width).saturating_sub(1);
        let subject = self.level.cut(&info.subject, room);
        self.line(inner, 0, Line::from(self.span(Role::text_dim, format!(" {subject}"))), None);
        let (sign, role) = match info.scan {
            _ if info.policy => ("", Role::text_dim),
            Scan::Running => (self.level.spinner(self.app.ticks), Role::info),
            Scan::Done => (self.level.glyph(Glyph::Done), Role::success),
            Scan::Failed(_) => (self.level.glyph(Glyph::Failed), Role::error),
        };
        let state = self.level.cut(format!("{sign} {}", info.state()).trim_start(), room);
        self.line(inner, 1, Line::from(self.span(role, format!(" {state}"))), None);
        let body = Self::below(inner, 3);
        let rows = info.rows();
        let from = info.scroll.min(rows.len().saturating_sub(usize::from(body.height)));
        for (y, (label, value)) in rows.into_iter().skip(from).take(usize::from(body.height)).enumerate() {
            let label = if info.policy { String::new() } else { format!("{label:<15}") };
            let line = Line::from(vec![
                self.span(Role::text_dim, format!(" {label}")),
                self.span(Role::text, value),
            ]);
            self.line(body, y as u16, line, None);
        }
    }

    /// Each row shows what it copies of the first target that has it.
    fn copy(&mut self, area: Rect, targets: &[Target], cursor: usize) {
        let app = self.app;
        let inner = self.dialog(area, "Copy");
        let room = usize::from(inner.width).saturating_sub(1);
        let what = match targets {
            [one] => one.uri(),
            many => format!("{} entries of {}", many.len(), app.at.uri()),
        };
        let what = self.level.cut(&clean(&what), room);
        self.line(inner, 0, Line::from(self.span(Role::text_dim, format!(" {what}"))), None);
        let room = room.saturating_sub(2 + 14);
        let anonymous = app.conn.credentials == Credentials::Anonymous;
        let rows = Field::ALL
            .iter()
            .map(|&field| {
                let had: Vec<&Target> = targets.iter().filter(|t| field.applies(t.kind)).collect();
                let value = match (field, had.first()) {
                    (_, None) => None,
                    (Field::Version, Some(_)) => Some(format!("asks S3 for {} object(s)", had.len())),
                    (Field::Presigned, Some(_)) if anonymous => None,
                    (Field::Presigned, Some(_)) => {
                        Some(format!("valid ‹ {} ›  h l to change, for {} object(s)", app.ttl().0, had.len()))
                    }
                    (_, Some(first)) => {
                        let more =
                            if had.len() > 1 { format!("  +{} more", had.len() - 1) } else { String::new() };
                        app.copy_value(field, first)
                            .map(|v| self.level.cut(&clean(&v), room.saturating_sub(more.len())) + &more)
                    }
                };
                let off = value.is_none();
                let why = if field == Field::Presigned && anonymous {
                    "an anonymous connection cannot sign"
                } else {
                    field.only()
                };
                let role = |on| if off { Role::border } else { on };
                Line::from(vec![
                    self.span(role(Role::shortcut), format!("{} ", field.key())),
                    self.span(role(Role::text), format!("{:<14}", field.label())),
                    self.span(role(Role::text_dim), value.unwrap_or_else(|| why.to_owned())),
                ])
            })
            .collect();
        self.choices(Self::below(inner, 2), cursor, rows);
    }

    fn delete(&mut self, area: Rect, targets: &[Target], removal: Option<&crate::s3::Removal>) {
        let app = self.app;
        let inner = self.dialog(area, "Delete");
        let room = usize::from(inner.width).saturating_sub(1);
        let what = match targets {
            [one] if one.kind == Kind::Object => one.uri(),
            [one] => format!("{} and everything below it", one.uri()),
            many => format!("{} entries of {}", many.len(), app.at.uri()),
        };
        let what = self.level.cut(&clean(&what), room);
        self.line(inner, 0, Line::from(self.span(Role::text, format!(" {what}"))), None);
        let (text, role) = match removal {
            None => (format!("{} listing what is below", self.level.spinner(app.ticks)), Role::info),
            Some(r) => {
                let n = r.keys.len();
                let s = if n == 1 { "" } else { "s" };
                (format!("y deletes {n} object{s} ({}) for good", size(r.bytes)), Role::warning)
            }
        };
        let text = self.level.cut(&text, room);
        let style = self.fg(role).add_modifier(Modifier::BOLD);
        self.line(inner, 1, Line::from(Span::styled(format!(" {text}"), style)), None);
        let asked = self.level.cut(&format!("as {}", clean(&app.conn.label())), room);
        self.line(inner, 2, Line::from(self.span(Role::text_dim, format!(" {asked}"))), None);
        let note = self.level.cut("irreversible unless the bucket keeps versions", room);
        self.line(inner, 3, Line::from(self.span(Role::text_dim, format!(" {note}"))), None);
    }

    fn edit(&mut self, area: Rect, edit: &Edit) {
        let app = self.app;
        let title = match edit.stage {
            Stage::Changed { .. } | Stage::Uploading { .. } => "Upload",
            _ => "Open in editor",
        };
        let inner = self.dialog(area, title);
        let room = usize::from(inner.width).saturating_sub(1);
        let mut lines: Vec<(String, Role, bool)> = vec![(edit.target.uri(), Role::text, false)];
        let total = edit.target.size;
        let spinner = self.level.spinner(app.ticks);
        match &edit.stage {
            Stage::Ask => {
                lines.push((format!("y downloads {} to open it", size(total)), Role::warning, true));
                let limit = size(app.config.int("edit_ask_bytes"));
                lines.push((format!("larger than edit_ask_bytes ({limit})"), Role::text_dim, false));
            }
            Stage::Fetching { bytes } => {
                let percent = (bytes * 100).checked_div(total).unwrap_or(100);
                let text = format!("{spinner} downloading {} of {} {percent}%", size(*bytes), size(total));
                lines.push((text, Role::info, false));
                let filled = usize::try_from((*bytes).min(total)).unwrap_or(0) * room
                    / usize::try_from(total).unwrap_or(1).max(1);
                let bar = Line::from(vec![
                    Span::raw(" "),
                    self.span(Role::accent, self.level.glyph(Glyph::Filled).repeat(filled)),
                    self.span(
                        Role::border,
                        self.level.glyph(Glyph::Unfilled).repeat(room.saturating_sub(filled + 1)),
                    ),
                ]);
                self.line(inner, 2, bar, None);
            }
            Stage::Open { .. } => lines.push(("open in the editor".into(), Role::text_dim, false)),
            Stage::Changed { bytes, .. } if app.conn.writable => {
                lines.push((
                    format!("y uploads your version ({}) over it", size(*bytes)),
                    Role::warning,
                    true,
                ));
                lines.push((format!("as {}", app.conn.label()), Role::text_dim, false));
                lines.push(("irreversible unless the bucket keeps versions".into(), Role::text_dim, false));
            }
            Stage::Changed { path, .. } => {
                lines.push((
                    "changed; the connection is read-only: nothing uploaded".into(),
                    Role::error,
                    true,
                ));
                lines.push((format!("your version: {}", path.display()), Role::text_dim, false));
                let text = "access = \"read-write\" on the connection allows uploading";
                lines.push((text.into(), Role::text_dim, false));
            }
            Stage::Uploading { bytes, .. } => {
                lines.push((format!("{spinner} uploading {}", size(*bytes)), Role::info, false));
            }
        }
        for (y, (text, role, bold)) in lines.into_iter().enumerate() {
            let text = self.level.cut(&clean(&text), room);
            let mut style = self.fg(role);
            if bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            self.line(inner, y as u16, Line::from(Span::styled(format!(" {text}"), style)), None);
        }
    }

    fn download(
        &mut self,
        area: Rect,
        input: &Input,
        targets: &[Target],
        error: Option<&str>,
        hints: &[String],
    ) {
        let app = self.app;
        let inner = self.dialog(area, "Download");
        let room = usize::from(inner.width).saturating_sub(1);
        let objects = targets.iter().filter(|t| t.kind == Kind::Object).count();
        let bytes = size(targets.iter().map(|t| t.size).sum());
        let what = match targets {
            [one] if one.kind == Kind::Object => format!("{} ({bytes})", one.uri()),
            [one] => format!("{} and everything below it", one.uri()),
            many => format!("{objects} objects ({bytes}), {} prefixes or buckets", many.len() - objects),
        };
        let what = self.level.cut(&clean(&what), room);
        self.line(inner, 0, Line::from(self.span(Role::text_dim, format!(" {what}"))), None);
        self.input(Self::below(inner, 2), "to: ", input);
        if let Some(error) = error {
            self.line(inner, 4, Line::from(self.span(Role::error, format!(" {error}"))), None);
        } else if hints.is_empty() {
            for (i, command) in app.download_commands(targets, &input.text).iter().take(4).enumerate() {
                let text = self.level.cut(&clean(&format!("$ {command}")), room);
                self.line(
                    inner,
                    6 + i as u16,
                    Line::from(self.span(Role::text_faint, format!(" {text}"))),
                    None,
                );
            }
        } else {
            for (i, hint) in hints.iter().take(4).enumerate() {
                let text = self.level.cut(&clean(hint), room);
                self.line(
                    inner,
                    6 + i as u16,
                    Line::from(self.span(Role::text_dim, format!(" {text}"))),
                    None,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(spans: &[Span<'_>]) -> Vec<String> {
        spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn a_hit_past_the_cut_does_not_light_the_ellipsis() {
        let hot = Style::new().add_modifier(Modifier::BOLD);
        let spans = lit("ord…", &[0..2, 3..9], 3, Style::new(), hot);
        assert_eq!(texts(&spans), ["or", "d…"]);
        assert_eq!(spans[0].style, hot);
    }

    #[test]
    fn a_palette_hit_splits_into_name_and_help() {
        let fuzzy = Fuzzy::new("ab cd");
        let (name, help) = palette_hits(fuzzy.as_ref(), "xab", "ycd");
        assert_eq!((name, help), (vec![Range { start: 1, end: 3 }], vec![Range { start: 1, end: 3 }]));
        let (name, help) = palette_hits(Fuzzy::new("ab").as_ref(), "ab", "ab");
        assert_eq!((name, help), (vec![Range { start: 0, end: 2 }], vec![]));
    }
}
