//! Bytes to styled lines. Pure, and slow enough to run off the UI thread.

use std::io::Read;
use std::str::FromStr;
use std::sync::OnceLock;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use unicode_segmentation::UnicodeSegmentation;

use crate::s3::{Entry, Head};
use crate::text::{self, clean, width};
use crate::theme::Role;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub role: Role,
    pub text: String,
}

pub type Line = Vec<Span>;

/// Beyond these a grammar costs more than its colours are worth.
const MAX_HIGHLIGHT_LINES: usize = 4000;
const MAX_HIGHLIGHT_WIDTH: usize = 2000;
const HEX_BYTES: usize = 8192;
/// A decompressed preview against the bytes it came from.
const INFLATE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Preview,
    Raw,
    Info,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Preview, Self::Raw, Self::Info];

    pub fn name(self) -> &'static str {
        match self {
            Self::Preview => "Preview",
            Self::Raw => "Raw",
            Self::Info => "Info",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub rendered: Vec<Line>,
    pub raw: Vec<Line>,
    pub info: Vec<Line>,
    pub truncated: bool,
    /// Not text: there is nothing to read in the preview.
    pub binary: bool,
    /// Laid out for one width, so a resize must render again.
    pub fluid: bool,
    pub width: usize,
}

impl Doc {
    pub fn lines(&self, tab: Tab) -> &[Line] {
        match tab {
            Tab::Preview => &self.rendered,
            Tab::Raw => &self.raw,
            Tab::Info => &self.info,
        }
    }
}

fn span(role: Role, text: &str) -> Span {
    Span { role, text: clean(text) }
}

fn plain(text: &str) -> Vec<Line> {
    text.lines().map(|l| vec![span(Role::text, &l.replace('\t', "    "))]).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Markdown,
    Html,
    Json,
    Table(u8),
    Code,
}

fn format_of(name: &str, content_type: &str, body: &str) -> Format {
    let ext = name.rsplit_once('.').map_or("", |e| e.1).to_ascii_lowercase();
    let mime = content_type.split(';').next().unwrap_or("").trim();
    match ext.as_str() {
        "md" | "markdown" | "mdown" => return Format::Markdown,
        "html" | "htm" | "xhtml" => return Format::Html,
        "json" | "geojson" | "ipynb" => return Format::Json,
        "csv" => return Format::Table(b','),
        "tsv" => return Format::Table(b'\t'),
        _ => {}
    }
    match mime {
        "text/markdown" => return Format::Markdown,
        "text/html" | "application/xhtml+xml" => return Format::Html,
        "application/json" => return Format::Json,
        "text/csv" => return Format::Table(b','),
        "text/tab-separated-values" => return Format::Table(b'\t'),
        _ => {}
    }
    let start = body.trim_start().get(..15).unwrap_or("").to_ascii_lowercase();
    if start.starts_with("<!doctype html") || start.starts_with("<html") {
        Format::Html
    } else {
        Format::Code
    }
}

/// `None` for binary data. The last character may be cut by the byte limit.
fn decode(bytes: &[u8], cut: bool) -> Option<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
        Some(String::from_utf16_lossy(&units))
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let odd = |b: &&u8| **b < 32 && !matches!(**b, b'\n' | b'\r' | b'\t' | 0x0c | 0x1b);
    if bytes.contains(&0) || bytes.iter().filter(odd).count() * 50 > bytes.len() {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        Err(e) if cut && e.error_len().is_none() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).ok().map(str::to_owned)
        }
        // Latin-1, unless the C1 range says it is something else.
        Err(_) => {
            let c1 = bytes.iter().filter(|b| (0x80..0xa0).contains(*b)).count();
            (c1 * 20 <= bytes.len()).then(|| bytes.iter().map(|b| char::from(*b)).collect())
        }
    }
}

pub fn build(entry: &Entry, uri: &str, head: &Head, width: usize) -> Doc {
    let mut truncated = (head.bytes.len() as u64) < head.total;
    let mut name = entry.name.as_str();
    let mut bytes = head.bytes.as_slice();
    let mut inflated = Vec::new();
    if bytes.starts_with(&[0x1f, 0x8b]) {
        // A cut stream errors at its end, after yielding what it had.
        let limit = bytes.len().saturating_mul(INFLATE).max(1 << 16);
        let _ = flate2::read::MultiGzDecoder::new(bytes).take(limit as u64).read_to_end(&mut inflated);
        if !inflated.is_empty() {
            truncated |= inflated.len() >= limit;
            bytes = &inflated;
            name = name.strip_suffix(".gz").unwrap_or(name);
        }
    }
    let info = info(entry, uri, head);
    if head.archived {
        let class = if head.class.is_empty() { &entry.class } else { &head.class };
        let mut rendered = vec![
            vec![span(Role::warning, &format!("archived in {class}, no preview"))],
            vec![span(Role::text_dim, "S3 serves it once restored; Info shows any restore.")],
            vec![],
        ];
        let raw = rendered.clone();
        rendered.extend(info.clone());
        return Doc { rendered, raw, info, truncated: false, binary: true, fluid: false, width };
    }
    let Some(body) = decode(bytes, truncated) else {
        let mut rendered = vec![
            vec![span(Role::warning, "binary data, no preview")],
            vec![span(Role::text_dim, "The Raw tab shows a hex dump. w downloads the object.")],
            vec![],
        ];
        rendered.extend(info.clone());
        return Doc { rendered, raw: hex(bytes), info, truncated, binary: true, fluid: false, width };
    };
    let format = format_of(name, &head.content_type, &body);
    let raw = highlight(&body, syntax_for(name, &body));
    let rendered = match format {
        Format::Markdown => markdown(&body, width),
        Format::Html => html(&body, width).unwrap_or_else(|| raw.clone()),
        Format::Json => json(&body).unwrap_or_else(|| raw.clone()),
        Format::Table(delimiter) => table(&body, delimiter, truncated).unwrap_or_else(|| raw.clone()),
        Format::Code => raw.clone(),
    };
    let rendered = if body.is_empty() { vec![vec![span(Role::text_dim, "empty object")]] } else { rendered };
    let fluid = matches!(format, Format::Markdown | Format::Html);
    Doc { rendered, raw, info, truncated, binary: false, fluid, width }
}

fn info(entry: &Entry, uri: &str, head: &Head) -> Vec<Line> {
    let mut encryption = head.encryption.clone();
    if head.bucket_key {
        encryption += ", bucket key";
    }
    let mut lock = head.lock.clone();
    if let Some(until) = head.retain_until {
        lock += &format!(" until {} UTC", text::date(until));
    }
    let mut rows = vec![
        ("uri", uri.to_owned()),
        ("size", format!("{} ({} bytes)", text::size(head.total), head.total)),
        ("modified", entry.modified.map(|t| text::date(t) + " UTC").unwrap_or_default()),
        ("type", head.content_type.clone()),
        ("encoding", head.encoding.clone()),
        ("storage class", if head.class.is_empty() { entry.class.clone() } else { head.class.clone() }),
        (
            "restore",
            if head.archived && head.restore.is_empty() {
                "not requested".into()
            } else {
                restore(&head.restore)
            },
        ),
        ("etag", entry.etag.trim_matches('"').to_owned()),
        ("encryption", encryption),
        ("kms key", head.kms_key.clone()),
        ("lock", lock),
        ("legal hold", head.legal_hold.clone()),
    ];
    let tags = head.tags.iter().map(|(k, v)| format!("{k} = {v}"));
    let failed =
        head.tags_failed.iter().map(|e| if e.denied() { "not allowed".into() } else { e.message.clone() });
    for (i, tag) in tags.chain(failed).enumerate() {
        rows.push((if i == 0 { "tags" } else { "" }, tag));
    }
    rows.extend(head.metadata.iter().map(|(k, v)| (k.as_str(), v.clone())));
    rows.into_iter()
        .filter(|r| !r.1.is_empty())
        .map(|(k, v)| vec![span(Role::text_dim, &format!("{k:<14} ")), span(Role::text, &v)])
        .collect()
}

/// `x-amz-restore`: `ongoing-request="true"`, or `"false"` with the expiry date.
fn restore(header: &str) -> String {
    if header.contains("ongoing-request=\"true\"") {
        return "in progress".into();
    }
    match header.split_once("expiry-date=\"") {
        Some((_, rest)) => format!("restored until {}", rest.trim_end_matches('"')),
        None => header.to_owned(),
    }
}

fn hex(bytes: &[u8]) -> Vec<Line> {
    bytes[..bytes.len().min(HEX_BYTES)]
        .chunks(16)
        .enumerate()
        .map(|(i, row)| {
            let mut digits = String::new();
            for (j, b) in row.iter().enumerate() {
                digits += &format!("{b:02x}{}", if j == 7 { "  " } else { " " });
            }
            let ascii: String =
                row.iter().map(|b| if (32..127).contains(b) { char::from(*b) } else { '.' }).collect();
            vec![
                span(Role::text_faint, &format!("{:08x}  ", i * 16)),
                span(Role::text, &format!("{digits:<50}")),
                span(Role::string, &ascii),
            ]
        })
        .collect()
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn syntax_by_token(token: &str) -> Option<&'static SyntaxReference> {
    let token = token.to_ascii_lowercase();
    // Grammars the bundled set lacks, by their closest relative.
    let token = match token.as_str() {
        "ts" | "tsx" | "jsx" | "mjs" | "cjs" | "typescript" | "jsonc" | "json5" => "js",
        "jsonl" | "ndjson" | "geojson" | "ipynb" | "avsc" => "json",
        "kt" | "kts" => "java",
        "toml" | "ini" | "cfg" | "conf" | "env" => "properties",
        "svg" | "xsd" | "plist" => "xml",
        "zsh" | "shell" | "console" => "sh",
        other => other,
    };
    syntaxes().find_syntax_by_token(token)
}

fn syntax_for(name: &str, body: &str) -> &'static SyntaxReference {
    let set = syntaxes();
    let file = name.rsplit('/').next().unwrap_or(name);
    let ext = file.rsplit_once('.').map_or(file, |e| e.1);
    syntax_by_token(ext)
        .or_else(|| set.find_syntax_by_first_line(body.lines().next().unwrap_or("")))
        .unwrap_or_else(|| set.find_syntax_plain_text())
}

/// Most specific first; the innermost scope that matches any of them wins.
fn scopes() -> &'static [(Scope, Role)] {
    static SCOPES: OnceLock<Vec<(Scope, Role)>> = OnceLock::new();
    SCOPES.get_or_init(|| {
        [
            ("comment", Role::comment),
            ("string", Role::string),
            ("constant", Role::number),
            ("entity.name.tag", Role::keyword),
            ("entity.other.attribute-name", Role::function),
            ("entity.name.section", Role::heading),
            ("markup.heading", Role::heading),
            ("markup.underline.link", Role::link),
            ("markup.raw", Role::string),
            ("entity.name", Role::function),
            ("support", Role::function),
            ("variable.function", Role::function),
            ("keyword.operator", Role::text_dim),
            ("keyword", Role::keyword),
            ("storage", Role::keyword),
            ("meta.mapping.key", Role::function),
        ]
        .into_iter()
        .filter_map(|(s, r)| Some((Scope::from_str(s).ok()?, r)))
        .collect()
    })
}

fn role_of(stack: &ScopeStack) -> Role {
    stack
        .as_slice()
        .iter()
        .rev()
        .find_map(|s| scopes().iter().find(|(p, _)| p.is_prefix_of(*s)).map(|m| m.1))
        .unwrap_or(Role::text)
}

fn highlight(body: &str, syntax: &SyntaxReference) -> Vec<Line> {
    if syntax.name == "Plain Text" {
        return plain(body);
    }
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut out = Vec::new();
    for (n, line) in body.lines().enumerate() {
        let line = line.replace('\t', "    ");
        if n >= MAX_HIGHLIGHT_LINES || line.len() > MAX_HIGHLIGHT_WIDTH {
            out.push(vec![span(Role::text, &line)]);
            continue;
        }
        let full = format!("{line}\n");
        let Ok(ops) = state.parse_line(&full, syntaxes()) else {
            out.push(vec![span(Role::text, &line)]);
            continue;
        };
        let mut spans: Line = Vec::new();
        let mut at = 0;
        let mut push = |from: usize, to: usize, role: Role| {
            let to = to.min(line.len());
            if let Some(piece) = line.get(from..to).filter(|p| !p.is_empty()) {
                match spans.last_mut() {
                    Some(last) if last.role == role => last.text += &clean(piece),
                    _ => spans.push(span(role, piece)),
                }
            }
        };
        for (pos, op) in ops {
            push(at, pos, role_of(&stack));
            at = at.max(pos);
            if stack.apply(&op).is_err() {
                break;
            }
        }
        push(at, line.len(), role_of(&stack));
        out.push(spans);
    }
    out
}

fn json(body: &str) -> Option<Vec<Line>> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let pretty = if body.lines().nth(2).is_some() {
        body.to_owned()
    } else {
        serde_json::to_string_pretty(&value).ok()?
    };
    Some(highlight(&pretty, syntax_by_token("json")?))
}

fn table(body: &str, delimiter: u8, truncated: bool) -> Option<Vec<Line>> {
    const MAX_CELL: usize = 40;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(body.as_bytes());
    let mut rows: Vec<Vec<String>> = Vec::new();
    for record in reader.records() {
        let cells = record.ok()?;
        rows.push(
            cells.iter().map(|c| text::truncate(&clean(&c.replace('\n', " ")), MAX_CELL, "…")).collect(),
        );
    }
    if truncated && rows.len() > 1 {
        rows.pop();
    }
    Some(grid(&rows, &[], true))
}

fn grid(rows: &[Vec<String>], align: &[Alignment], header: bool) -> Vec<Line> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|c| rows.iter().filter_map(|r| r.get(c)).map(|t| width(t)).max().unwrap_or(0))
        .collect();
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let role = if i == 0 && header { Role::heading } else { Role::text };
        let mut line = Vec::new();
        for (c, w) in widths.iter().enumerate() {
            let cell = row.get(c).map_or("", String::as_str);
            let gap = w - width(cell);
            let (left, right) = match align.get(c) {
                Some(Alignment::Right) => (gap, 0),
                Some(Alignment::Center) => (gap / 2, gap - gap / 2),
                _ => (0, gap),
            };
            if c > 0 {
                line.push(span(Role::border, " | "));
            }
            line.push(span(role, &format!("{}{cell}{}", " ".repeat(left), " ".repeat(right))));
        }
        out.push(line);
        if i == 0 && header {
            let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
            out.push(vec![span(Role::border, &rule.join("-+-"))]);
        }
    }
    out
}

fn html(body: &str, width: usize) -> Option<Vec<Line>> {
    use html2text::render::RichAnnotation as A;
    let lines = html2text::config::rich()
        .allow_width_overflow()
        .lines_from_read(body.as_bytes(), width.clamp(20, 120))
        .ok()?;
    let out: Vec<Line> = lines
        .iter()
        .map(|line| {
            let mut spans: Line = line
                .tagged_strings()
                .map(|piece| {
                    let role = piece.tag.iter().fold(Role::text, |held, tag| match tag {
                        A::Link(_) => Role::link,
                        A::Code | A::Preformat(_) => Role::string,
                        A::Strong => Role::accent,
                        A::Emphasis => Role::info,
                        A::Image(_) | A::Strikeout => Role::text_faint,
                        _ => held,
                    });
                    span(role, &piece.s)
                })
                .collect();
            if spans.first().is_some_and(|s| s.text.starts_with('#')) {
                spans.iter_mut().for_each(|s| s.role = Role::heading);
            }
            spans
        })
        .collect();
    out.iter().any(|l| !l.is_empty()).then_some(out)
}

/// Wrapped here rather than by the panel, so that continuation lines keep their indent.
struct Markdown {
    out: Vec<Line>,
    line: Line,
    roles: Vec<Role>,
    quote: usize,
    lists: Vec<Option<u64>>,
    marker: Option<String>,
    code: Option<(String, String)>,
    table: Option<(Vec<Vec<String>>, Vec<Alignment>)>,
    links: Vec<String>,
    width: usize,
}

impl Markdown {
    fn role(&self) -> Role {
        self.roles.last().copied().unwrap_or(Role::text)
    }

    fn push(&mut self, text: &str, role: Role) {
        if let Some((rows, _)) = &mut self.table {
            if let Some(cell) = rows.last_mut().and_then(|r| r.last_mut()) {
                *cell += &clean(text);
            }
        } else {
            self.line.push(span(role, text));
        }
    }

    fn lead(&self) -> Line {
        let mut lead = Vec::new();
        if self.quote > 0 {
            lead.push(span(Role::border, &"| ".repeat(self.quote)));
        }
        lead.push(span(Role::text, &"  ".repeat(self.lists.len().saturating_sub(1))));
        lead
    }

    fn flush(&mut self) {
        if self.line.is_empty() && self.marker.is_none() {
            return;
        }
        let mut lead = self.lead();
        let mut rest = lead.clone();
        if let Some(marker) = self.marker.take() {
            rest.push(span(Role::text, &" ".repeat(width(&marker))));
            lead.push(span(Role::accent, &marker));
        } else if !self.lists.is_empty() {
            let pad = span(Role::text, "  ");
            lead.push(pad.clone());
            rest.push(pad);
        }
        let used: usize = rest.iter().map(|s| width(&s.text)).sum();
        let line = std::mem::take(&mut self.line);
        for (i, part) in wrap_line(&line, self.width.saturating_sub(used).max(10)).into_iter().enumerate() {
            let mut full = if i == 0 { lead.clone() } else { rest.clone() };
            full.extend(part);
            self.out.push(full);
        }
    }

    fn gap(&mut self) {
        if self.lists.is_empty() && self.out.last().is_some_and(|l| !l.is_empty()) {
            self.out.push(vec![]);
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph if self.lists.is_empty() => self.gap(),
            Tag::Heading { level, .. } => {
                self.flush();
                self.gap();
                self.roles.push(Role::heading);
                self.line.push(span(Role::heading, &format!("{} ", "#".repeat(level as usize))));
            }
            Tag::BlockQuote(_) => {
                self.gap();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.gap();
                let lang = match kind {
                    CodeBlockKind::Fenced(lang) => lang.split([' ', ',']).next().unwrap_or("").to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                self.gap();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => "- ".into(),
                });
            }
            Tag::Table(align) => {
                self.flush();
                self.gap();
                self.table = Some((vec![], align));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some((rows, _)) = &mut self.table {
                    rows.push(vec![]);
                }
            }
            Tag::TableCell => {
                if let Some(row) = self.table.as_mut().and_then(|t| t.0.last_mut()) {
                    row.push(String::new());
                }
            }
            Tag::Emphasis => self.roles.push(Role::info),
            Tag::Strong => self.roles.push(Role::accent),
            Tag::Strikethrough => self.roles.push(Role::text_faint),
            Tag::Link { dest_url, .. } => {
                self.roles.push(Role::link);
                self.links.push(dest_url.to_string());
            }
            Tag::Image { dest_url, .. } => {
                self.push("[image] ", Role::text_faint);
                self.roles.push(Role::text_faint);
                self.links.push(dest_url.to_string());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Item | TagEnd::HtmlBlock => self.flush(),
            TagEnd::Heading(_) => {
                self.roles.pop();
                self.flush();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                if let Some((lang, body)) = self.code.take() {
                    let syntax =
                        syntax_by_token(&lang).unwrap_or_else(|| syntaxes().find_syntax_plain_text());
                    for line in highlight(&body, syntax) {
                        let mut full = self.lead();
                        full.push(span(Role::border, "  "));
                        full.extend(line);
                        self.out.push(full);
                    }
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Table => {
                if let Some((rows, align)) = self.table.take() {
                    self.out.extend(grid(&rows, &align, true));
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.roles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                self.roles.pop();
                let url = self.links.pop().unwrap_or_default();
                let shown = self.line.last().is_some_and(|s| s.text == url);
                if !shown && !url.starts_with('#') {
                    self.push(&format!(" ({url})"), Role::text_faint);
                }
            }
            _ => {}
        }
    }
}

fn markdown(body: &str, width: usize) -> Vec<Line> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut md = Markdown {
        out: vec![],
        line: vec![],
        roles: vec![],
        quote: 0,
        lists: vec![],
        marker: None,
        code: None,
        table: None,
        links: vec![],
        width: width.clamp(20, 120),
    };
    for event in Parser::new_ext(body, options) {
        match event {
            Event::Start(tag) => md.start(tag),
            Event::End(tag) => md.end(tag),
            Event::Text(t) => match &mut md.code {
                Some((_, code)) => *code += &t,
                None => md.push(&t, md.role()),
            },
            Event::Code(t) => md.push(&t, Role::string),
            Event::SoftBreak => md.push(" ", Role::text),
            Event::HardBreak => md.flush(),
            Event::Rule => {
                md.gap();
                md.out.push(vec![span(Role::border, &"-".repeat(md.width.min(40)))]);
            }
            Event::TaskListMarker(done) => {
                md.push(if done { "[x] " } else { "[ ] " }, Role::accent);
            }
            Event::FootnoteReference(t) => md.push(&format!("[{t}]"), Role::link),
            Event::Html(t) | Event::InlineHtml(t) => md.push(t.trim_end(), Role::text_faint),
            _ => {}
        }
    }
    md.flush();
    md.out
}

/// At word boundaries where there is one; a longer word is split.
pub fn wrap_line(line: &Line, max: usize) -> Vec<Line> {
    break_line(line, max, true)
}

/// As [`wrap_line`], but keeping the blanks at the breaks: the parts add up.
pub fn split_line(line: &Line, max: usize) -> Vec<Line> {
    break_line(line, max, false)
}

fn break_line(line: &Line, max: usize, trim: bool) -> Vec<Line> {
    let max = max.max(1);
    let mut out: Vec<Line> = Vec::new();
    let mut current: Line = Vec::new();
    let mut used = 0;
    let push = |current: &mut Line, role: Role, text: &str| match current.last_mut() {
        Some(last) if last.role == role => last.text += text,
        _ => current.push(Span { role, text: text.to_owned() }),
    };
    for s in line {
        for word in s.text.split_word_bounds() {
            let w = width(word);
            if used + w <= max {
                push(&mut current, s.role, word);
                used += w;
                continue;
            }
            if trim && used > 0 && word.trim().is_empty() {
                out.push(std::mem::take(&mut current));
                used = 0;
                continue;
            }
            if used > 0 && w <= max {
                out.push(std::mem::take(&mut current));
                push(&mut current, s.role, word);
                used = w;
                continue;
            }
            for g in word.graphemes(true) {
                let w = width(g);
                if used > 0 && used + w > max {
                    out.push(std::mem::take(&mut current));
                    used = 0;
                }
                push(&mut current, s.role, g);
                used += w;
            }
        }
    }
    out.push(current);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s3::Kind;

    fn doc(name: &str, bytes: &[u8], total: u64) -> Doc {
        let entry = Entry {
            kind: Kind::Object,
            key: name.into(),
            name: name.into(),
            size: total,
            modified: Some(0),
            class: String::new(),
            etag: String::new(),
        };
        let head = Head {
            bytes: bytes.to_vec(),
            total,
            content_type: String::new(),
            encoding: String::new(),
            metadata: vec![("owner".into(), "me".into())],
            ..Head::default()
        };
        build(&entry, "s3://b/k", &head, 40)
    }

    fn show(lines: &[Line]) -> String {
        lines.iter().map(|l| l.iter().map(|s| s.text.as_str()).collect::<String>() + "\n").collect()
    }

    fn text(name: &str, body: &str) -> Doc {
        doc(name, body.as_bytes(), body.len() as u64)
    }

    #[test]
    fn markdown_is_rendered_and_raw_is_kept() {
        let body = "# Title\n\nSome *text* and [link](http://x).\n\n- one\n  - two\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|--:|\n| 1 | 22 |\n";
        let d = text("a.md", body);
        assert_eq!(
            show(&d.rendered),
            "# Title\n\nSome text and link (http://x).\n\n- one\n  - two\n\n  fn main() {}\n\na |  b\n--+---\n1 | 22\n"
        );
        assert_eq!(show(&d.raw), body);
        let code = d.rendered.iter().flatten().find(|s| s.text.contains("fn")).unwrap();
        assert_eq!(code.role, Role::keyword);
        assert!(d.fluid);
    }

    #[test]
    fn html_shows_its_text_without_scripts() {
        let d = text(
            "a.html",
            "<html><head><script>evil()</script></head><body><h1>Hi</h1><p>A <a href='x'>link</a></p></body></html>",
        );
        let shown = show(&d.rendered);
        assert!(shown.contains("# Hi") && shown.contains("link") && !shown.contains("evil"), "{shown}");
        assert!(show(&d.raw).contains("evil()"));
    }

    #[test]
    fn minified_json_is_indented_and_invalid_json_is_shown_as_is() {
        assert_eq!(
            show(&text("a.json", r#"{"b":1,"a":[2]}"#).rendered),
            "{\n  \"b\": 1,\n  \"a\": [\n    2\n  ]\n}\n"
        );
        assert_eq!(show(&text("a.json", "{\"b\":").rendered), "{\"b\":\n");
    }

    #[test]
    fn csv_is_aligned() {
        assert_eq!(
            show(&text("a.csv", "id,name\n1,\"a, b\"\n").rendered),
            "id | name\n---+-----\n1  | a, b\n"
        );
    }

    #[test]
    fn a_cut_utf8_character_is_still_text() {
        let d = doc("a.txt", &"aé".as_bytes()[..2], 100);
        assert_eq!(show(&d.raw), "a\n");
        assert!(d.truncated);
    }

    #[test]
    fn other_encodings() {
        assert_eq!(decode(b"caf\xe9", false).as_deref(), Some("café"));
        assert_eq!(decode(b"\xff\xfeh\0i\0", false).as_deref(), Some("hi"));
        assert_eq!(decode(b"\xef\xbb\xbfhi", false).as_deref(), Some("hi"));
    }

    #[test]
    fn object_settings_are_listed() {
        let entry = Entry {
            kind: Kind::Object,
            key: "k".into(),
            name: "k".into(),
            size: 0,
            modified: None,
            class: "GLACIER".into(),
            etag: String::new(),
        };
        let head = Head {
            archived: true,
            encryption: "aws:kms".into(),
            bucket_key: true,
            lock: "GOVERNANCE".into(),
            retain_until: Some(0),
            tags: vec![("env".into(), "prod".into()), ("team".into(), "data".into())],
            ..Head::default()
        };
        let d = build(&entry, "s3://b/k", &head, 40);
        assert!(show(&d.rendered).starts_with("archived in GLACIER"), "{}", show(&d.rendered));
        let info = show(&d.info);
        for row in [
            "storage class  GLACIER\n",
            "restore        not requested\n",
            "encryption     aws:kms, bucket key\n",
            "lock           GOVERNANCE until 1970-01-01 00:00 UTC\n",
            "tags           env = prod\n               team = data\n",
        ] {
            assert!(info.contains(row), "{row:?} in {info}");
        }
    }

    #[test]
    fn restores_read_as_state_and_expiry() {
        assert_eq!(restore(r#"ongoing-request="true""#), "in progress");
        assert_eq!(
            restore(r#"ongoing-request="false", expiry-date="Fri, 25 Dec 2026 10:31:09 GMT""#),
            "restored until Fri, 25 Dec 2026 10:31:09 GMT"
        );
        assert_eq!(restore(""), "");
    }

    #[test]
    fn binary_gets_a_hex_dump() {
        let d = doc("a.bin", b"\x00\x01AB", 4);
        assert!(show(&d.raw).starts_with("00000000  00 01 41 42"), "{}", show(&d.raw));
        assert!(show(&d.rendered).contains("binary data"));
        assert!(show(&d.info).contains("owner          me"));
    }

    #[test]
    fn gzip_is_looked_into_even_when_cut() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
        gz.write_all("{\"a\":1}\n".repeat(500).as_bytes()).unwrap();
        let bytes = gz.finish().unwrap();
        assert!(show(&doc("a.jsonl.gz", &bytes, bytes.len() as u64).raw).starts_with("{\"a\":1}\n"));
        assert!(
            show(&doc("a.jsonl.gz", &bytes[..bytes.len() - 8], bytes.len() as u64).raw)
                .starts_with("{\"a\":1}\n")
        );
    }

    #[test]
    fn escape_sequences_do_not_survive_any_renderer() {
        for name in ["a.txt", "a.md", "a.html", "a.csv", "a.rs"] {
            let d = text(name, "x \u{1b}]0;own\u{7} y\n");
            for line in d.rendered.iter().chain(&d.raw).flatten() {
                assert!(!line.text.contains(['\u{1b}', '\u{7}']), "{name}");
            }
        }
    }

    #[test]
    fn wrapping_keeps_roles_and_splits_long_words() {
        let line = vec![span(Role::text, "ab cd "), span(Role::link, "efghijk")];
        assert_eq!(show(&wrap_line(&line, 5)), "ab cd\nefghi\njk\n");
    }
}
