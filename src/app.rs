//! State and its pure update: messages in, effects out. No I/O, no clock.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use ratatui::layout::Rect;

use crate::bookmark::{Bookmark, Bookmarks};
use crate::bucket::{self, Bucket};
use crate::config::{Choice, Config, Connection, Credentials};
use crate::fuzzy::Fuzzy;
use crate::keys::{Action, Key, Keymap, SPECS, Spec, spec_of};
use crate::layout;
use crate::location::Location;
use crate::pager::{self, Pager, Select, Word};
use crate::preview::{Doc, Tab};
use crate::s3::{Entry, Failure, Head, Kind, Page, Plan, Presigned, Removal, Target};
use crate::stats::Stats;
use crate::text::{self, Input, shell};
use crate::theme::{Depth, Ground, Theme, hex};

const TOAST_TICKS: u8 = 20;
const PREVIEWS: usize = 24;
const LOG_LINES: usize = 500;
const READING: &str = "still reading the object; try again";
/// The runtime sends a [`Msg::Frame`] this often while a slide runs.
pub const FRAME_MS: u64 = 16;

/// Columns moving from where they stood before a step left or right.
#[derive(Debug, Clone, Copy)]
pub struct Slide {
    parent: Rect,
    objects: Rect,
    preview: Rect,
    frame: u64,
    frames: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<Failure>,
    request: u64,
}

#[derive(Debug, Clone, Default)]
struct View {
    cursor: String,
    filter: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Objects,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Name,
    Size,
    Modified,
}

impl Sort {
    fn parse(text: &str) -> Self {
        match text {
            "size" => Self::Size,
            "modified" => Self::Modified,
            _ => Self::Name,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Modified => "modified",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Shown {
    Loading,
    Failed(Failure),
    Ready { doc: Arc<Doc>, head: Arc<Head> },
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub id: (String, String),
    pub entry: Entry,
    pub shown: Shown,
    request: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Planning,
    Running {
        done: usize,
        files: usize,
        skipped: usize,
        bytes: u64,
        total: u64,
        errors: usize,
        rejected: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: u64,
    pub phase: Phase,
}

/// An object opened in the editor, from its download to its upload.
#[derive(Debug, Clone)]
pub struct Edit {
    pub job: u64,
    pub target: Target,
    pub stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Larger than `edit_ask_bytes`.
    Ask,
    Fetching {
        bytes: u64,
    },
    /// The editor has the file.
    Open {
        path: PathBuf,
        etag: String,
    },
    Changed {
        path: PathBuf,
        etag: String,
        bytes: u64,
    },
    Uploading {
        path: PathBuf,
        bytes: u64,
    },
}

/// A downloaded object, ready for the editor.
#[derive(Debug, Clone)]
pub struct Opened {
    pub path: PathBuf,
    pub etag: String,
}

/// How the editor left the file.
#[derive(Debug, Clone)]
pub struct Edited {
    pub changed: bool,
    pub bytes: u64,
    /// Why the editor did not exit cleanly.
    pub failed: Option<String>,
}

/// A confirmed deletion; one runs at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleting {
    pub id: u64,
    pub bucket: String,
    pub done: usize,
    pub total: usize,
    pub failed: usize,
}

#[derive(Debug, Clone)]
pub enum Scan {
    Running,
    Done,
    /// The totals cover only what was listed before it.
    Failed(Failure),
}

/// Statistics of some targets, filled while they are listed.
#[derive(Debug, Clone)]
pub struct Info {
    id: u64,
    pub subject: String,
    pub scan: Scan,
    pub stats: Stats,
    pub scroll: usize,
    /// A lone bucket's settings, empty while `reading`.
    pub bucket: Option<Bucket>,
    pub reading: bool,
    /// Shows the bucket policy instead.
    pub policy: bool,
}

impl Info {
    pub fn state(&self) -> String {
        if self.policy {
            return "bucket policy".into();
        }
        match &self.scan {
            Scan::Running => "counting, totals so far".into(),
            Scan::Done => "complete".into(),
            Scan::Failed(e) => format!("incomplete: {}", e.message),
        }
    }

    pub fn rows(&self) -> Vec<(String, String)> {
        let Some(bucket) = &self.bucket else {
            return self.stats.report();
        };
        if self.policy {
            return bucket.policy.iter().map(|l| (String::new(), l.clone())).collect();
        }
        let mut out =
            if self.reading { vec![("settings".into(), "reading".into())] } else { bucket.rows.clone() };
        out.push((String::new(), String::new()));
        out.extend(self.stats.report());
        out
    }

    pub fn has_policy(&self) -> bool {
        self.bucket.as_ref().is_some_and(|b| !b.policy.is_empty())
    }

    fn text(&self) -> String {
        if self.policy {
            return self.bucket.as_ref().map(|b| b.policy.join("\n") + "\n").unwrap_or_default();
        }
        let mut out = format!("{}\n{}\n", self.subject, self.state());
        for (label, value) in self.rows() {
            out += format!("{label:<14} {value}").trim_end();
            out.push('\n');
        }
        out
    }
}

/// Why a search holds less than everything below its location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// `find_limit` rows were kept and more were listed.
    Limit(usize),
    Stopped,
}

/// Every folder and object below `at`, one row each, named relative to it.
#[derive(Debug, Clone)]
pub struct Find {
    id: u64,
    pub at: Location,
    pub listing: Listing,
    folders: BTreeSet<String>,
    pub scan: Scan,
    pub cut: Option<Cut>,
    /// The cursor and query the results were left with.
    view: View,
}

impl Find {
    fn new(id: u64, at: Location, view: View) -> Self {
        let listing = Listing { loaded: true, ..Listing::default() };
        Self { id, at, listing, folders: BTreeSet::new(), scan: Scan::Running, cut: None, view }
    }

    pub fn running(&self) -> bool {
        matches!(self.scan, Scan::Running)
    }

    /// Adds the object and the folders on its path not seen yet; false, once
    /// `limit` rows are kept, when one more is due.
    fn add(&mut self, object: Entry, limit: usize) -> bool {
        let Some(rel) = object.key.strip_prefix(&self.at.prefix) else {
            return true;
        };
        for (i, _) in rel.match_indices('/') {
            let key = format!("{}{}", self.at.prefix, &rel[..=i]);
            if self.folders.contains(&key) {
                continue;
            }
            if self.listing.entries.len() >= limit {
                return false;
            }
            self.listing.entries.push(Entry {
                kind: Kind::Prefix,
                key: key.clone(),
                name: text::clean(&rel[..=i]),
                size: 0,
                modified: None,
                class: String::new(),
                etag: String::new(),
            });
            self.folders.insert(key);
        }
        // A directory marker is its folder's row.
        if object.key.ends_with('/') {
            return true;
        }
        if self.listing.entries.len() >= limit {
            return false;
        }
        self.listing.entries.push(object);
        true
    }

    /// What the rows leave out, while it matters.
    pub fn gap(&self) -> Option<String> {
        match (self.cut, &self.scan) {
            (Some(Cut::Limit(n)), _) => {
                Some(format!("search cut at {} rows (find_limit); more lie below", text::grouped(n as u64)))
            }
            (Some(Cut::Stopped), _) => Some("search stopped; more may lie below".into()),
            (None, Scan::Failed(e)) => Some(format!("search incomplete: {}", e.message)),
            _ => None,
        }
    }
}

/// The column left of the list.
pub struct Column<'a> {
    pub title: &'static str,
    pub rows: Vec<&'a Entry>,
    pub filter: &'a str,
    /// The key of the row that leads to the list.
    pub here: Option<&'a str>,
}

/// Opens for choosing; `/` starts a search, as in the panels.
#[derive(Debug, Clone, Default)]
pub struct Picker {
    pub search: Input,
    pub searching: bool,
    pub cursor: usize,
}

enum Picked {
    Close,
    Accept,
    Nothing,
}

impl Picker {
    /// `len` counts the rows that match now.
    fn key(&mut self, key: Key, len: usize) -> Picked {
        let last = len.saturating_sub(1);
        match key {
            Key::Enter if len > 0 => return Picked::Accept,
            Key::Enter => {}
            Key::Esc if self.searching || !self.search.text.is_empty() => *self = Self::default(),
            Key::Esc => return Picked::Close,
            Key::Down => self.cursor = (self.cursor + 1).min(last),
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::PageDown => self.cursor = (self.cursor + 10).min(last),
            Key::PageUp => self.cursor = self.cursor.saturating_sub(10),
            _ if self.searching => {
                if edit(&mut self.search, key) {
                    self.cursor = 0;
                }
            }
            Key::Char('/') => self.searching = true,
            Key::Char('j') => self.cursor = (self.cursor + 1).min(last),
            Key::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Key::Ctrl('d') => self.cursor = (self.cursor + 10).min(last),
            Key::Ctrl('u') => self.cursor = self.cursor.saturating_sub(10),
            Key::Char('g') | Key::Home => self.cursor = 0,
            Key::Char('G') | Key::End => self.cursor = last,
            Key::Char('q') => return Picked::Close,
            _ => {}
        }
        Picked::Nothing
    }
}

/// How long a presigned URL works: the `presign_ttl` choices, in seconds. A
/// week is SigV4's limit.
pub const TTLS: [(&str, u64); 5] =
    [("15m", 900), ("1h", 3600), ("12h", 43_200), ("1d", 86_400), ("7d", 604_800)];

/// What the copy menu offers, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Uri,
    Url,
    Arn,
    Path,
    Name,
    Etag,
    Version,
    Presigned,
}

impl Field {
    pub const ALL: [Self; 8] =
        [Self::Uri, Self::Url, Self::Arn, Self::Path, Self::Name, Self::Etag, Self::Version, Self::Presigned];

    /// `y` first, so `yy` copies the URI as before.
    pub fn key(self) -> char {
        match self {
            Self::Uri => 'y',
            Self::Url => 'u',
            Self::Arn => 'a',
            Self::Path => 'p',
            Self::Name => 'n',
            Self::Etag => 'e',
            Self::Version => 'v',
            Self::Presigned => 's',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Uri => "S3 URI",
            Self::Url => "URL",
            Self::Arn => "ARN",
            Self::Path => "key",
            Self::Name => "name",
            Self::Etag => "ETag",
            Self::Version => "version ID",
            Self::Presigned => "presigned URL",
        }
    }

    pub fn applies(self, kind: Kind) -> bool {
        match self {
            Self::Uri | Self::Url | Self::Arn | Self::Name => true,
            Self::Path => kind != Kind::Bucket,
            Self::Etag | Self::Version | Self::Presigned => kind == Kind::Object,
        }
    }

    /// Copied once the runtime answers, not from what is listed.
    pub fn asks(self) -> bool {
        matches!(self, Self::Version | Self::Presigned)
    }

    /// Why it is greyed out when nothing selected has it.
    pub fn only(self) -> &'static str {
        match self {
            Self::Path => "buckets have none",
            _ => "objects only",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Overlay {
    Palette(Picker),
    Themes {
        cursor: usize,
        before: usize,
    },
    Connections(Picker),
    Goto(Input),
    Download {
        input: Input,
        targets: Vec<Target>,
        error: Option<String>,
        hints: Vec<String>,
    },
    Conflict {
        job: u64,
        plan: Plan,
        cursor: usize,
    },
    // Opens on the key, so a `y` meant for something else cannot answer it;
    // `removal` is `None` while the keys below prefixes are listed.
    Delete {
        job: u64,
        targets: Vec<Target>,
        removal: Option<Removal>,
    },
    /// `targets` in drawn order.
    Copy {
        targets: Vec<Target>,
        cursor: usize,
    },
    ReadOnly,
    Quit,
    Edit(Box<Edit>),
    Info(Box<Info>),
    Log {
        cursor: usize,
    },
    Diagnostics {
        scroll: usize,
    },
}

#[derive(Debug, Clone)]
pub struct Button {
    pub key: Key,
    pub glyph: &'static str,
    pub name: &'static str,
    pub area: Rect,
}

pub const CONFLICT: [&str; 3] = ["cancel", "skip existing", "overwrite"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub tone: Tone,
    ticks: u8,
}

#[derive(Debug, Clone)]
pub enum Mouse {
    Click,
    Double,
    ScrollUp,
    ScrollDown,
}

#[derive(Debug)]
pub enum Msg {
    Key(Key),
    Paste(String),
    Mouse(Mouse, u16, u16),
    Resize(u16, u16),
    Tick,
    Frame,
    HoverDue(u64),
    FlashDone(u64),
    Listed {
        epoch: u64,
        at: Location,
        request: u64,
        result: Result<Page, Failure>,
    },
    Previewed {
        epoch: u64,
        request: u64,
        result: Result<(Arc<Head>, Doc), Failure>,
    },
    Rendered {
        epoch: u64,
        request: u64,
        doc: Doc,
    },
    Planned {
        job: u64,
        result: Result<Plan, Failure>,
    },
    Progress {
        job: u64,
        bytes: u64,
    },
    FileDone {
        job: u64,
        outcome: Result<bool, Failure>,
    },
    JobDone {
        job: u64,
    },
    Surveyed {
        job: u64,
        result: Result<Removal, Failure>,
    },
    Removed {
        job: u64,
        deleted: usize,
        errors: Vec<String>,
    },
    RemoveDone {
        job: u64,
        result: Result<(), Failure>,
    },
    Measured {
        id: u64,
        stats: Box<Stats>,
        scan: Scan,
    },
    Found {
        id: u64,
        entries: Vec<Entry>,
        scan: Scan,
    },
    Described {
        id: u64,
        bucket: Box<Bucket>,
    },
    Profiles {
        epoch: u64,
        names: Vec<String>,
    },
    Completed {
        input: String,
        matches: Vec<String>,
    },
    /// In the order asked for.
    Versions(Result<Vec<String>, Failure>),
    Presigned(Result<Presigned, Failure>),
    Fetched {
        job: u64,
        result: Result<Opened, Failure>,
    },
    Edited {
        job: u64,
        result: Result<Edited, Failure>,
    },
    Uploaded {
        job: u64,
        result: Result<(), Failure>,
    },
    Note(Tone, String),
}

#[derive(Debug, Clone)]
pub enum Effect {
    Connect {
        epoch: u64,
        conn: Connection,
    },
    List {
        epoch: u64,
        at: Location,
        token: Option<String>,
        request: u64,
    },
    /// Replaces the pending one.
    Hover(u64),
    Preview {
        epoch: u64,
        request: u64,
        bucket: String,
        entry: Entry,
        limit: u64,
        width: usize,
    },
    Render {
        epoch: u64,
        request: u64,
        bucket: String,
        entry: Entry,
        head: Arc<Head>,
        width: usize,
    },
    Plan {
        job: u64,
        epoch: u64,
        targets: Vec<Target>,
        input: String,
    },
    Download {
        job: u64,
        plan: Plan,
        overwrite: bool,
        concurrency: usize,
    },
    Forget {
        job: u64,
    },
    /// Lists what a deletion would remove; nothing is deleted.
    Survey {
        job: u64,
        epoch: u64,
        targets: Vec<Target>,
    },
    Delete {
        job: u64,
        removal: Removal,
    },
    Cancel,
    /// Replaces the running one; `stats` holds what is known without listing.
    Measure {
        epoch: u64,
        id: u64,
        targets: Vec<Target>,
        stats: Box<Stats>,
    },
    StopMeasure,
    /// Reads a bucket's settings.
    Describe {
        epoch: u64,
        id: u64,
        bucket: String,
    },
    /// Replaces the running one.
    Find {
        epoch: u64,
        id: u64,
        at: Location,
    },
    StopFind,
    Profiles {
        epoch: u64,
        conn: Connection,
    },
    Complete(String),
    /// Reads the version IDs, then answers [`Msg::Versions`].
    Versions {
        epoch: u64,
        targets: Vec<Target>,
    },
    /// Signs GET URLs valid for `secs`, then answers [`Msg::Presigned`].
    Presign {
        epoch: u64,
        targets: Vec<Target>,
        secs: u64,
    },
    /// Downloads the object into a private directory for the editor.
    Fetch {
        job: u64,
        epoch: u64,
        bucket: String,
        key: String,
        name: String,
        writable: bool,
    },
    /// Hands the terminal to `editor` until it exits; empty: VISUAL, EDITOR, vi.
    Edit {
        job: u64,
        editor: String,
    },
    Upload {
        job: u64,
        bucket: String,
        key: String,
        etag: String,
    },
    /// Stops the job's transfer and removes its directory, unless `keep`.
    Release {
        job: u64,
        keep: bool,
    },
    Yank(String),
    /// Ends the flash of this id. A timer: the shared tick is too coarse.
    Flash(u64),
    SaveTheme(PathBuf, String),
}

/// What the last yank took: the selection is spent, so this remembers it.
pub enum Lit {
    /// Entry keys of the current listing.
    Rows(BTreeSet<String>),
    Log(usize),
    /// Text of the preview.
    Text(pager::Range),
}

pub struct Flash {
    pub lit: Lit,
    id: u64,
}

pub struct App {
    pub config: Config,
    pub conn: Connection,
    pub keymap: Keymap,
    pub themes: Vec<(String, crate::theme::Palette)>,
    pub theme: usize,
    depth: Depth,
    pub epoch: u64,
    next_id: u64,
    pub size: (u16, u16),
    pub at: Location,
    pub listings: BTreeMap<Location, Listing>,
    views: BTreeMap<Location, View>,
    pub visible: Vec<usize>,
    pub cursor: usize,
    pub offset: usize,
    pub filter: Input,
    pub filtering: bool,
    /// Kept after the results are left, for `F` at the same place.
    pub find: Option<Find>,
    /// The list shows `find` in place of the listing of `at`.
    pub finding: bool,
    pub marks: BTreeSet<String>,
    pub bookmarks: Bookmarks,
    pub anchor: Option<usize>,
    pub sort: Sort,
    pub reverse: bool,
    pub focus: Focus,
    pub preview: Option<Preview>,
    cache: Vec<Preview>,
    pub tab: Tab,
    pub wrap: bool,
    /// Index into [`TTLS`]; `h` `l` in the copy menu change it for the session.
    pub ttl: usize,
    pub zoom: bool,
    pub pager: Pager,
    pub search: Input,
    pub searching: bool,
    pub overlay: Option<Overlay>,
    /// The connection is still to be picked; nothing is contacted until then.
    pub choosing: bool,
    wanted: Option<Location>,
    pub jobs: Vec<Job>,
    pub deleting: Option<Deleting>,
    pub profiles: Vec<String>,
    pub toast: Option<Toast>,
    pub flash: Option<Flash>,
    pub log: Vec<(Tone, String)>,
    pub diagnostics: Vec<String>,
    recent: Vec<Action>,
    hover: u64,
    pub ticks: u64,
    slide: Option<Slide>,
    pub quit: bool,
    home: Option<String>,
    cwd: String,
}

pub struct Boot {
    pub config: Config,
    pub location: Option<Location>,
    pub depth: Depth,
    pub size: (u16, u16),
    pub home: Option<String>,
    pub cwd: String,
}

pub fn start(boot: Boot) -> (App, Vec<Effect>) {
    let Boot { config, location, depth, size, home, cwd } = boot;
    let mut notes = config.diagnostics.clone();
    let keymap = Keymap::new(&config.keys, &mut notes);
    let themes = crate::theme::catalogue(&config.themes, &mut notes);
    let wanted = config.get("theme");
    let theme = themes.iter().position(|t| t.0 == wanted).unwrap_or_else(|| {
        notes.push(format!("theme {wanted:?} does not exist; using {}", themes[0].0));
        0
    });
    let conn = config.connection();
    let choosing = config.undecided();
    let wanted = location.clone().filter(|_| choosing);
    let at = location.unwrap_or_else(|| Location::new(&conn.bucket, &conn.prefix));
    let mut app = App {
        sort: Sort::parse(config.get("sort")),
        reverse: config.on("reverse"),
        wrap: config.on("wrap"),
        ttl: TTLS.iter().position(|(name, _)| *name == config.get("presign_ttl")).unwrap_or(1),
        conn: conn.clone(),
        config,
        keymap,
        themes,
        theme,
        depth,
        epoch: 1,
        next_id: 1,
        size,
        at: at.clone(),
        listings: BTreeMap::new(),
        views: BTreeMap::new(),
        visible: vec![],
        cursor: 0,
        offset: 0,
        filter: Input::default(),
        filtering: false,
        find: None,
        finding: false,
        marks: BTreeSet::new(),
        bookmarks: Bookmarks::default(),
        anchor: None,
        focus: Focus::Objects,
        preview: None,
        cache: vec![],
        tab: Tab::Preview,
        zoom: false,
        pager: Pager::default(),
        search: Input::default(),
        searching: false,
        overlay: (!notes.is_empty()).then_some(Overlay::Diagnostics { scroll: 0 }),
        choosing,
        wanted,
        jobs: vec![],
        deleting: None,
        profiles: vec![],
        toast: None,
        flash: None,
        log: vec![],
        diagnostics: notes,
        recent: vec![],
        hover: 0,
        ticks: 0,
        slide: None,
        quit: false,
        home,
        cwd,
    };
    app.bookmarks.select(app.conn.label());
    let mut fx = vec![];
    if app.choosing {
        fx.push(Effect::Profiles { epoch: 1, conn });
        app.prompt();
    } else {
        fx.push(Effect::Connect { epoch: 1, conn });
        app.enter(at, &mut fx);
    }
    (app, fx)
}

impl App {
    pub fn style(&self) -> Theme {
        let ground = match self.config.get("background") {
            "theme" => Ground::Theme,
            "terminal" => Ground::Terminal,
            value => hex(value).map_or(Ground::Theme, Ground::Fixed),
        };
        Theme { palette: self.themes[self.theme].1, depth: self.depth, ground }
    }

    pub fn areas(&self) -> layout::Areas {
        let mode = match (self.zoom, self.focus) {
            (true, _) => layout::Mode::Zoom,
            (false, Focus::Preview) => layout::Mode::Read,
            (false, Focus::Objects) => layout::Mode::Browse,
        };
        layout::compute(self.size.0, self.size.1, mode)
    }

    /// The areas as drawn: [`Self::areas`] part way through a slide.
    pub fn drawn(&self) -> layout::Areas {
        let mut areas = self.areas();
        if let Some(s) = &self.slide {
            let t = ease(s.frame, s.frames);
            areas.parent = between(s.parent, areas.parent, t);
            areas.objects = between(s.objects, areas.objects, t);
            areas.preview = between(s.preview, areas.preview, t);
        }
        areas
    }

    /// Frames are due.
    pub fn sliding(&self) -> bool {
        self.slide.is_some()
    }

    /// Starts the columns where the step left them: right, each moves one
    /// column left; left, each moves one column right.
    fn slide(&mut self, right: bool) {
        let frames = self.config.int("transition").div_ceil(FRAME_MS);
        let areas = self.areas();
        if frames == 0 || self.zoom {
            self.slide = None;
            return;
        }
        let edge = |x| Rect::new(x, areas.objects.y, 0, areas.objects.height);
        self.slide = Some(if right {
            Slide {
                parent: areas.objects,
                objects: areas.preview,
                preview: edge(self.size.0),
                frame: 0,
                frames,
            }
        } else {
            Slide { parent: edge(0), objects: areas.parent, preview: areas.objects, frame: 0, frames }
        });
    }

    /// Moves the columns from `from` to where they stand now; a zoom is
    /// instant both ways.
    fn glide(&mut self, from: layout::Areas) {
        let frames = self.config.int("transition").div_ceil(FRAME_MS);
        let zoomed = self.zoom || from.objects.width == 0;
        self.slide = (frames > 0 && !zoomed).then_some(Slide {
            parent: from.parent,
            objects: from.objects,
            preview: from.preview,
            frame: 0,
            frames,
        });
    }

    pub fn listing(&self) -> Option<&Listing> {
        match self.found() {
            Some(find) => Some(&find.listing),
            None => self.listings.get(&self.at),
        }
    }

    /// The search the list shows.
    pub fn found(&self) -> Option<&Find> {
        self.find.as_ref().filter(|_| self.finding)
    }

    fn scanning(&self) -> bool {
        self.find.as_ref().is_some_and(Find::running)
    }

    pub fn entry(&self) -> Option<&Entry> {
        self.listing()?.entries.get(*self.visible.get(self.cursor)?)
    }

    /// Opens the copy menu on the selection in drawn order.
    fn yank(&mut self) {
        let Some(listing) = self.listing() else {
            return;
        };
        let rows: BTreeMap<&str, usize> =
            self.visible.iter().enumerate().map(|(row, i)| (listing.entries[*i].key.as_str(), row)).collect();
        let mut targets = self.selection();
        targets.sort_by_key(|t| rows.get(listed_key(t)).copied().unwrap_or(usize::MAX));
        if !targets.is_empty() {
            self.overlay = Some(Overlay::Copy { targets, cursor: 0 });
        }
    }

    /// What `field` copies of `target`; `None` where it has none or S3 must be asked.
    pub fn copy_value(&self, field: Field, target: &Target) -> Option<String> {
        if !field.applies(target.kind) {
            return None;
        }
        match field {
            Field::Uri => Some(target.uri()),
            Field::Url => Some(target.url(&self.conn)),
            Field::Arn => Some(target.arn(&self.conn.region)),
            Field::Path => Some(target.key.clone()),
            Field::Name => Some(target.base().to_owned()),
            Field::Etag => {
                let entry = self.listing()?.entries.iter().find(|e| e.key == target.key)?;
                Some(entry.etag.trim_matches('"').to_owned()).filter(|e| !e.is_empty())
            }
            Field::Version | Field::Presigned => None,
        }
    }

    /// As nvim's `y`: copies a line per target that has `field`, spends the
    /// selection, returns to the anchor and flashes what it took. False when
    /// no target has it.
    fn copy(&mut self, field: Field, targets: &[Target], fx: &mut Vec<Effect>) -> bool {
        let kept: Vec<Target> = targets.iter().filter(|t| field.applies(t.kind)).cloned().collect();
        let lines: Vec<String> = kept.iter().filter_map(|t| self.copy_value(field, t)).collect();
        let (label, n) = (field.label(), kept.len());
        if kept.is_empty() || (!field.asks() && lines.is_empty()) {
            self.say(Tone::Info, format!("nothing selected has a {label}"));
            return false;
        }
        if field == Field::Presigned && self.conn.credentials == Credentials::Anonymous {
            self.say(Tone::Info, "an anonymous connection cannot sign");
            return false;
        }
        if field == Field::Presigned {
            let secs = self.ttl().1;
            for t in &kept {
                self.aws(format!("s3 presign {} --expires-in {secs}", shell(&t.uri())));
            }
            fx.push(Effect::Presign { epoch: self.epoch, targets: kept.clone(), secs });
            self.say(Tone::Info, format!("signing {n} {label}{}", plural(n)));
        } else if field == Field::Version {
            for t in &kept {
                self.aws(format!("s3api head-object --bucket {} --key {}", shell(&t.bucket), shell(&t.key)));
            }
            fx.push(Effect::Versions { epoch: self.epoch, targets: kept.clone() });
            self.say(Tone::Info, format!("reading {n} {label}{}", plural(n)));
        } else {
            let (m, skipped) = (lines.len(), targets.len() - lines.len());
            fx.push(Effect::Yank(lines.join("\n")));
            if skipped > 0 {
                self.say(Tone::Info, format!("copied {m} {label}{}; {skipped} without one", plural(m)));
            } else if self.areas().objects.width == 0 {
                // A zoomed preview hides the rows that would flash.
                self.say(Tone::Success, format!("copied {m} {label}{}", plural(m)));
            }
        }
        self.marks.clear();
        if let Some(anchor) = self.anchor.take() {
            self.step(anchor, fx);
        }
        let keys = kept.iter().map(|t| listed_key(t).to_owned()).collect();
        self.light(Lit::Rows(keys), fx);
        true
    }

    fn versions(&mut self, result: Result<Vec<String>, Failure>, fx: &mut Vec<Effect>) {
        match result {
            Ok(ids) => {
                let n = ids.len();
                fx.push(Effect::Yank(ids.join("\n")));
                self.say(Tone::Success, format!("copied {n} version ID{}", plural(n)));
            }
            Err(e) => self.say(Tone::Error, format!("cannot read version IDs: {}", e.message)),
        }
    }

    fn presigned(&mut self, result: Result<Presigned, Failure>, fx: &mut Vec<Effect>) {
        match result {
            Ok(Presigned { urls, cut }) => {
                let n = urls.len();
                fx.push(Effect::Yank(urls.join("\n")));
                let copied = format!("copied {n} presigned URL{}", plural(n));
                match cut {
                    Some(left) => self.say(
                        Tone::Warning,
                        format!("{copied}, valid {} only: the credentials expire then", text::span(left)),
                    ),
                    None => self.say(Tone::Success, format!("{copied}, valid {}", self.ttl().0)),
                }
            }
            Err(e) => self.say(Tone::Error, format!("cannot presign: {}", e.message)),
        }
    }

    /// The presigned URLs' lifetime as named and in seconds.
    pub fn ttl(&self) -> (&'static str, u64) {
        TTLS[self.ttl.min(TTLS.len() - 1)]
    }

    fn yank_text(&mut self, fx: &mut Vec<Effect>) {
        if let Some((text, range)) = self.pager.yank() {
            fx.push(Effect::Yank(text));
            self.light(Lit::Text(range), fx);
        }
    }

    /// A flash of text means nothing once other text is shown.
    fn unlight(&mut self) {
        if matches!(self.flash, Some(Flash { lit: Lit::Text(_), .. })) {
            self.flash = None;
        }
    }

    fn light(&mut self, lit: Lit, fx: &mut Vec<Effect>) {
        let id = self.id();
        self.flash = Some(Flash { lit, id });
        fx.push(Effect::Flash(id));
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Work the status line shows, so the runtime knows to keep ticking.
    pub fn busy(&self) -> bool {
        self.toast.is_some()
            || !self.jobs.is_empty()
            || self.deleting.is_some()
            || matches!(&self.overlay, Some(Overlay::Delete { removal: None, .. }))
            || matches!(&self.overlay, Some(Overlay::Edit(e)) if matches!(e.stage, Stage::Fetching { .. } | Stage::Uploading { .. }))
            || matches!(&self.overlay, Some(Overlay::Info(i)) if matches!(i.scan, Scan::Running))
            || self.scanning()
            || self.listings.values().any(|l| l.loading)
            || self.preview.as_ref().is_some_and(|p| matches!(p.shown, Shown::Loading))
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        let text = text::clean(&text.into());
        if matches!(tone, Tone::Error | Tone::Warning) {
            self.record(tone, text.clone());
        }
        self.toast = Some(Toast { text, tone, ticks: TOAST_TICKS });
    }

    fn record(&mut self, tone: Tone, text: String) {
        self.log.push((tone, text));
        if self.log.len() > LOG_LINES {
            self.log.remove(0);
        }
    }

    fn aws(&mut self, command: String) {
        let full = self.cli(&command);
        self.record(Tone::Info, full);
    }

    /// The same request as an `aws` command line, without secrets.
    pub fn cli(&self, command: &str) -> String {
        let mut out = format!("aws {command}");
        if let Credentials::Profile(p) = &self.conn.credentials {
            out += &format!(" --profile {}", shell(p));
        }
        if self.conn.credentials == Credentials::Anonymous {
            out += " --no-sign-request";
        }
        if !self.conn.endpoint.is_empty() {
            out += &format!(" --endpoint-url {}", shell(&self.conn.endpoint));
        }
        if !self.conn.region.is_empty() {
            out += &format!(" --region {}", shell(&self.conn.region));
        }
        if self.conn.request_payer {
            out += " --request-payer requester";
        }
        out
    }

    fn fetch(&mut self, at: &Location, fx: &mut Vec<Effect>) {
        let request = self.id();
        let listing = self.listings.entry(at.clone()).or_default();
        let token = listing.next.clone();
        listing.loading = true;
        listing.error = None;
        listing.request = request;
        if token.is_none() {
            self.aws(if at.is_root() {
                "s3api list-buckets".into()
            } else {
                format!(
                    "s3api list-objects-v2 --bucket {} --prefix {} --delimiter /",
                    shell(&at.bucket),
                    shell(&at.prefix)
                )
            });
        }
        fx.push(Effect::List { epoch: self.epoch, at: at.clone(), token, request });
    }

    fn ensure(&mut self, at: &Location, fx: &mut Vec<Effect>) {
        let known = self.listings.get(at).is_some_and(|l| l.loading || l.loaded);
        if !known {
            self.fetch(at, fx);
        }
    }

    fn more(&mut self, fx: &mut Vec<Effect>) {
        let Some(listing) = self.listing() else {
            return;
        };
        let limit = self.config.int("list_limit") as usize;
        let near = self.cursor + 50 >= self.visible.len();
        let wanted = listing.entries.len() < limit || (near && self.filter.text.is_empty());
        if listing.next.is_some() && !listing.loading && listing.error.is_none() && wanted {
            let at = self.at.clone();
            self.fetch(&at, fx);
        }
    }

    fn save_view(&mut self) {
        let cursor = self.entry().map(|e| e.key.clone()).unwrap_or_default();
        let filter = self.filter.text.clone();
        let view = View { cursor, filter };
        match &mut self.find {
            Some(find) if self.finding => find.view = view,
            _ => drop(self.views.insert(self.at.clone(), view)),
        }
    }

    fn enter(&mut self, at: Location, fx: &mut Vec<Effect>) {
        let view = self.views.get(&at).cloned().unwrap_or_default();
        self.at = at.clone();
        self.finding = false;
        self.flash = None;
        self.filter = Input::new(&view.filter);
        self.filtering = false;
        self.marks.clear();
        self.anchor = None;
        self.cursor = 0;
        self.offset = 0;
        if self.focus == Focus::Preview {
            self.focus = Focus::Objects;
            self.relayout(fx);
        }
        self.ensure(&at, fx);
        // The parent column; a denied parent must not disturb the listing.
        if let Some(up) = at.parent().filter(|up| !up.is_root() || self.conn.bucket.is_empty()) {
            self.ensure(&up, fx);
        }
        self.arrange(Some(&view.cursor));
        self.hovered(fx);
    }

    /// What `m` would keep of an entry of the open listing.
    pub fn bookmark_of(&self, entry: &Entry) -> Bookmark {
        match entry.kind {
            Kind::Bucket => Bookmark { bucket: entry.key.clone(), key: String::new() },
            _ => Bookmark { bucket: self.at.bucket.clone(), key: entry.key.clone() },
        }
    }

    /// Of an entry listed in `bucket`.
    pub fn bookmarked(&self, bucket: &str, entry: &Entry) -> bool {
        match entry.kind {
            Kind::Bucket => self.bookmarks.index(&entry.key, ""),
            _ => self.bookmarks.index(bucket, &entry.key),
        }
        .is_some()
    }

    fn bookmark(&mut self) {
        let Some(mark) = self.entry().map(|e| self.bookmark_of(e)) else {
            return;
        };
        let uri = mark.uri();
        if self.bookmarks.toggle(mark) {
            let n = self.bookmarks.len();
            self.say(Tone::Info, format!("bookmark {n}/{n}: {uri}"));
        } else {
            self.say(Tone::Info, format!("bookmark removed: {uri}"));
        }
    }

    /// Opens the listing that shows `mark`, the cursor on it. A filter that
    /// would hide it is dropped.
    fn jump(&mut self, mark: &Bookmark, fx: &mut Vec<Effect>) {
        let (at, key) = mark.place();
        let name = text::clean(mark.name());
        let hides = |filter: &str| Fuzzy::new(filter).is_some_and(|f| f.find(&name).is_none());
        if at == self.at && !self.finding {
            self.focus_objects(fx);
            self.anchor = None;
            if hides(&self.filter.text) {
                self.filter = Input::default();
                self.filtering = false;
            }
            self.arrange(Some(key));
            self.hovered(fx);
            return;
        }
        let view = self.views.entry(at.clone()).or_default();
        view.cursor = key.to_owned();
        if hides(&view.filter) {
            view.filter.clear();
        }
        self.go(at, fx);
    }

    fn go(&mut self, at: Location, fx: &mut Vec<Effect>) {
        if at == self.at && !self.finding {
            return;
        }
        self.save_view();
        self.enter(at, fx);
    }

    /// Recomputes what is shown, keeping the cursor on `key`.
    fn arrange(&mut self, key: Option<&str>) {
        let empty = Listing::default();
        let listing = self.listing().unwrap_or(&empty);
        let visible = self.shown(listing, &self.filter.text);
        let found = key.and_then(|k| visible.iter().position(|i| listing.entries[*i].key == k));
        self.cursor = found.unwrap_or(self.cursor).min(visible.len().saturating_sub(1));
        self.visible = visible;
        self.follow();
    }

    /// Indices of `listing` that pass `filter`, in the current order.
    fn shown(&self, listing: &Listing, filter: &str) -> Vec<usize> {
        let (sort, reverse) = (self.sort, self.reverse);
        let fuzzy = Fuzzy::new(filter);
        let mut visible: Vec<usize> = (0..listing.entries.len())
            .filter(|i| fuzzy.as_ref().is_none_or(|f| f.find(&listing.entries[*i].name).is_some()))
            .collect();
        visible.sort_by(|a, b| {
            let (a, b) = (&listing.entries[*a], &listing.entries[*b]);
            let order = match sort {
                Sort::Name => std::cmp::Ordering::Equal,
                Sort::Size => a.size.cmp(&b.size),
                Sort::Modified => a.modified.cmp(&b.modified),
            }
            .then_with(|| a.key.cmp(&b.key));
            a.kind.cmp(&b.kind).then(if reverse { order.reverse() } else { order })
        });
        visible
    }

    /// The parent, or the location searched, as it was left; `None` at the top.
    pub fn parent_rows(&self) -> Option<Column<'_>> {
        let (at, title, here) = if self.finding {
            (self.at.clone(), "searched", None)
        } else {
            let up = self.at.parent()?;
            let title = if up.is_root() { "buckets" } else { "parent" };
            (up, title, Some(self.at.key_in_parent()))
        };
        let filter = self.views.get(&at).map_or("", |v| v.filter.as_str());
        let rows = self
            .listings
            .get(&at)
            .map(|l| self.shown(l, filter).into_iter().map(|i| &l.entries[i]).collect())
            .unwrap_or_default();
        Some(Column { title, rows, filter, here })
    }

    fn follow(&mut self) {
        let rows = self.areas().rows();
        self.offset = self
            .offset
            .min(self.cursor)
            .max((self.cursor + 1).saturating_sub(rows))
            .min(self.visible.len().saturating_sub(rows));
    }

    fn rearrange(&mut self, fx: &mut Vec<Effect>) {
        let key = self.entry().map(|e| e.key.clone());
        self.arrange(key.as_deref());
        self.hovered(fx);
    }

    fn refresh(&mut self, fx: &mut Vec<Effect>) {
        if self.finding {
            self.rescan(fx);
            return;
        }
        let at = self.at.clone();
        self.save_view();
        self.listings
            .retain(|l, _| !at.is_root() && !(l.bucket == at.bucket && l.prefix.starts_with(&at.prefix)));
        self.cache.clear();
        self.preview = None;
        let view = self.views.get(&at).cloned().unwrap_or_default();
        self.ensure(&at, fx);
        self.visible.clear();
        self.arrange(Some(&view.cursor));
        self.relayout(fx);
    }

    /// Lists everything below `at` again, keeping the query and the cursor.
    fn rescan(&mut self, fx: &mut Vec<Effect>) {
        self.save_view();
        let view = self.find.as_ref().map(|f| f.view.clone()).unwrap_or_default();
        self.cache.clear();
        self.preview = None;
        self.scan(view.clone(), fx);
        let at = self.at.clone();
        self.ensure(&at, fx);
        self.visible.clear();
        self.arrange(Some(&view.cursor));
        self.relayout(fx);
    }

    fn scan(&mut self, view: View, fx: &mut Vec<Effect>) {
        let id = self.id();
        let at = self.at.clone();
        self.aws(format!("s3 ls {} --recursive", shell(&at.uri())));
        fx.push(Effect::Find { epoch: self.epoch, id, at: at.clone() });
        self.find = Some(Find::new(id, at, view));
    }

    /// Shows the search below `at`: the one left here, else a new one.
    fn open_find(&mut self, fx: &mut Vec<Effect>) {
        if self.finding {
            self.anchor = None;
            self.filtering = true;
            return;
        }
        self.save_view();
        if !self.find.as_ref().is_some_and(|f| f.at == self.at) {
            self.scan(View::default(), fx);
        }
        let view = self.find.as_ref().map(|f| f.view.clone()).unwrap_or_default();
        self.finding = true;
        self.flash = None;
        self.filter = Input::new(&view.filter);
        self.filtering = true;
        self.marks.clear();
        self.anchor = None;
        self.cursor = 0;
        self.offset = 0;
        self.arrange(Some(&view.cursor));
        self.hovered(fx);
        self.slide(true);
    }

    fn close_find(&mut self, fx: &mut Vec<Effect>) {
        let at = self.at.clone();
        self.go(at, fx);
        self.slide(false);
    }

    fn found_page(&mut self, id: u64, entries: Vec<Entry>, scan: Scan, fx: &mut Vec<Effect>) {
        let limit = self.config.int("find_limit") as usize;
        let before = self.entry().map(|e| e.key.clone());
        let Some(find) = self.find.as_mut().filter(|f| f.id == id && f.running()) else {
            return;
        };
        let full = !entries.into_iter().all(|e| find.add(e, limit));
        if full {
            find.scan = Scan::Done;
            find.cut = Some(Cut::Limit(limit));
            fx.push(Effect::StopFind);
        } else if !matches!(scan, Scan::Running) {
            find.scan = scan;
        }
        let gap = find.gap().filter(|_| !find.running());
        if let Some(gap) = gap {
            self.say(Tone::Warning, gap);
        }
        if self.finding {
            self.arrange(before.as_deref());
            // Each page would restart the wait before a folder's contents load.
            if self.entry().map(|e| e.key.as_str()) != before.as_deref() {
                self.hovered(fx);
            }
        }
    }

    /// Where an entry of `at` leads.
    pub fn child(at: &Location, entry: &Entry) -> Option<Location> {
        match entry.kind {
            Kind::Bucket => Some(Location { bucket: entry.key.clone(), prefix: String::new() }),
            Kind::Prefix => Some(Location { bucket: at.bucket.clone(), prefix: entry.key.clone() }),
            Kind::Object => None,
        }
    }

    fn step(&mut self, to: usize, fx: &mut Vec<Effect>) {
        self.cursor = to.min(self.visible.len().saturating_sub(1));
        self.follow();
        self.more(fx);
        self.hovered(fx);
    }

    /// Rows in the visual range.
    pub fn ranged(&self, row: usize) -> bool {
        self.anchor.is_some_and(|a| (a.min(self.cursor)..=a.max(self.cursor)).contains(&row))
    }

    /// The visual range and the marks, else the cursor row.
    pub fn selection(&self) -> Vec<Target> {
        let Some(listing) = self.listing() else {
            return vec![];
        };
        let mut keys = self.marks.clone();
        for (row, i) in self.visible.iter().enumerate() {
            if self.ranged(row) {
                keys.insert(listing.entries[*i].key.clone());
            }
        }
        if keys.is_empty() {
            keys.extend(self.entry().map(|e| e.key.clone()));
        }
        listing
            .entries
            .iter()
            .filter(|e| keys.contains(&e.key))
            .map(|e| Target {
                kind: e.kind,
                bucket: if e.kind == Kind::Bucket { e.key.clone() } else { self.at.bucket.clone() },
                key: if e.kind == Kind::Bucket { String::new() } else { e.key.clone() },
                size: e.size,
            })
            .collect()
    }

    fn hovered(&mut self, fx: &mut Vec<Effect>) {
        let id = self.entry().map(|e| (self.at.bucket.clone(), e.key.clone()));
        let current = self.preview.as_ref().map(|p| p.id.clone());
        let Some(entry) = self.entry().cloned() else {
            self.preview = None;
            self.relayout(fx);
            return;
        };
        if id == current && entry.kind == Kind::Object {
            return;
        }
        self.pager = Pager::default();
        self.unlight();
        self.search = Input::default();
        self.searching = false;
        self.hover += 1;
        self.preview = None;
        if entry.kind == Kind::Object {
            let id = id.unwrap_or_default();
            let cached = self.cache.iter().find(|p| p.id == id && p.entry == entry).cloned();
            let fresh = cached.is_none();
            self.preview = Some(cached.unwrap_or(Preview { id, entry, shown: Shown::Loading, request: 0 }));
            if fresh {
                fx.push(Effect::Hover(self.hover));
            }
        } else if let Some(child) = Self::child(&self.at, &entry)
            && !self.listings.get(&child).is_some_and(|l| l.loaded || l.loading)
        {
            fx.push(Effect::Hover(self.hover));
        }
        self.relayout(fx);
    }

    fn hover_due(&mut self, fx: &mut Vec<Effect>) {
        let Some(entry) = self.entry().cloned() else {
            return;
        };
        if let Some(child) = Self::child(&self.at, &entry) {
            self.ensure(&child, fx);
            return;
        }
        let request = self.id();
        let width = self.areas().preview_width();
        let limit = self.config.int("preview_bytes");
        let Some(preview) = &mut self.preview else {
            return;
        };
        if !matches!(preview.shown, Shown::Loading) {
            return;
        }
        preview.request = request;
        let bucket = self.at.bucket.clone();
        self.aws(format!(
            "s3api get-object --bucket {} --key {} --range bytes=0-{} /dev/stdout",
            shell(&bucket),
            shell(&entry.key),
            limit - 1
        ));
        fx.push(Effect::Preview { epoch: self.epoch, request, bucket, entry, limit, width });
    }

    fn show(&mut self, shown: Shown, fx: &mut Vec<Effect>) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        preview.shown = shown;
        if matches!(preview.shown, Shown::Ready { .. }) {
            let done = preview.clone();
            self.cache.retain(|p| p.id != done.id);
            self.cache.push(done);
            if self.cache.len() > PREVIEWS {
                self.cache.remove(0);
            }
        }
        if self.focus == Focus::Preview && !self.readable() {
            self.focus_objects(fx);
            self.say(Tone::Info, "no text to read here");
        }
        self.relayout(fx);
    }

    /// Lines as the panel draws them; asks for a new rendering when the width changed.
    fn relayout(&mut self, fx: &mut Vec<Effect>) {
        let areas = self.areas();
        let width = areas.preview_width();
        let lines = match self.preview.as_ref().map(|p| &p.shown) {
            Some(Shown::Ready { doc, .. }) => doc.lines(self.tab),
            _ => &[],
        };
        let cells = usize::from(areas.preview.width.saturating_sub(2));
        self.pager.set(lines, self.wrap.then_some(width), areas.preview_rows(), cells);
        if self.focus == Focus::Preview {
            self.pager.follow();
        }
        self.pager.find(&self.search.text);
        let request = self.id();
        let (epoch, bucket) = (self.epoch, self.at.bucket.clone());
        if let Some(preview) = &mut self.preview
            && let Shown::Ready { doc, head } = &preview.shown
            && doc.fluid
            && doc.width != width
        {
            preview.request = request;
            fx.push(Effect::Render {
                epoch,
                request,
                bucket,
                entry: preview.entry.clone(),
                head: head.clone(),
                width,
            });
        }
    }

    fn next_match(&mut self, forward: bool) {
        if !self.pager.next_match(forward) {
            self.say(Tone::Info, "no match; / searches the preview");
        }
    }

    fn half_preview(&self) -> usize {
        (self.areas().preview_rows() / 2).max(1)
    }

    /// Until a connection is picked, its picker is all there is; diagnostics go first.
    fn prompt(&mut self) {
        if self.choosing && self.overlay.is_none() {
            self.overlay = Some(Overlay::Connections(Picker::default()));
        }
    }

    fn connect(&mut self, conn: Connection, fx: &mut Vec<Effect>) {
        self.choosing = false;
        self.epoch += 1;
        self.conn = conn.clone();
        self.bookmarks.select(conn.label());
        self.listings.clear();
        self.views.clear();
        self.cache.clear();
        self.preview = None;
        self.say(Tone::Info, format!("connection: {}", conn.label()));
        fx.push(Effect::Connect { epoch: self.epoch, conn: conn.clone() });
        if self.find.take().is_some() {
            fx.push(Effect::StopFind);
        }
        let at = self.wanted.take().unwrap_or_else(|| Location::new(&conn.bucket, &conn.prefix));
        self.enter(at, fx);
    }

    fn close(&mut self, job: u64) {
        self.jobs.retain(|j| j.id != job);
    }

    pub fn act(&mut self, action: Action) -> Vec<Effect> {
        let mut fx = vec![];
        self.perform(action, &mut fx);
        fx
    }

    fn perform(&mut self, action: Action, fx: &mut Vec<Effect>) {
        // Before any other reason, so a read-only connection always says so.
        if action == Action::Delete && !self.conn.writable {
            self.overlay = Some(Overlay::ReadOnly);
            return;
        }
        if let Some(why) = self.unavailable(action) {
            self.say(Tone::Info, why);
            return;
        }
        if self.focus == Focus::Preview && self.preview_action(action, fx) {
            return;
        }
        let page = (self.areas().rows() / 2).max(1);
        match action {
            Action::Down => self.step(self.cursor + 1, fx),
            Action::Up => self.step(self.cursor.saturating_sub(1), fx),
            Action::Bottom => self.step(usize::MAX, fx),
            Action::Top => self.step(0, fx),
            Action::HalfDown => self.step(self.cursor + page, fx),
            Action::HalfUp => self.step(self.cursor.saturating_sub(page), fx),
            Action::Open => {
                if let Some(entry) = self.entry().cloned() {
                    match Self::child(&self.at, &entry) {
                        Some(child) => {
                            self.go(child, fx);
                            self.slide(true);
                        }
                        None => self.focus_preview(fx),
                    }
                }
            }
            Action::Parent if self.finding => self.close_find(fx),
            Action::Parent => {
                if let Some(up) = self.at.parent() {
                    let key = self.at.key_in_parent().to_owned();
                    self.views.entry(up.clone()).or_default().cursor = key;
                    self.go(up, fx);
                    self.slide(false);
                }
            }
            Action::Mark => {
                if let Some(key) = self.entry().map(|e| e.key.clone()) {
                    if !self.marks.remove(&key) {
                        self.marks.insert(key);
                    }
                    self.step(self.cursor + 1, fx);
                }
            }
            Action::Visual | Action::VisualLine => {
                self.anchor = match self.anchor {
                    Some(_) => {
                        self.marks = self
                            .selection()
                            .into_iter()
                            .map(|t| if t.kind == Kind::Bucket { t.bucket } else { t.key })
                            .collect();
                        None
                    }
                    None => Some(self.cursor),
                };
            }
            Action::Bookmark => self.bookmark(),
            Action::PrevBookmark | Action::NextBookmark => {
                let here = self.entry().map(|e| self.bookmark_of(e));
                let from = here.and_then(|b| self.bookmarks.index(&b.bucket, &b.key));
                if let Some((i, to)) = self.bookmarks.step(from, action == Action::NextBookmark) {
                    self.jump(&to, fx);
                    self.say(
                        Tone::Info,
                        format!("bookmark {}/{}: {}", i + 1, self.bookmarks.len(), to.uri()),
                    );
                }
            }
            // Handled by the focused preview, and unavailable elsewhere.
            Action::WordNext | Action::WordBack | Action::WordEnd | Action::LineStart | Action::LineEnd => {}
            Action::Yank => self.yank(),
            Action::Download => {
                let targets = self.selection();
                let input = Input::new(&self.default_path(&targets));
                self.overlay = Some(Overlay::Download { input, targets, error: None, hints: vec![] });
            }
            Action::Edit => {
                let Some(target) = self.selection().into_iter().next() else { return };
                let mut edit = Edit { job: self.id(), target, stage: Stage::Ask };
                if edit.target.size <= self.config.int("edit_ask_bytes") {
                    self.download_for_editor(&mut edit, fx);
                }
                self.overlay = Some(Overlay::Edit(Box::new(edit)));
            }
            Action::Delete => {
                let targets = self.selection();
                let job = self.id();
                fx.push(Effect::Survey { job, epoch: self.epoch, targets: targets.clone() });
                self.overlay = Some(Overlay::Delete { job, targets, removal: None });
            }
            Action::Info => self.info(self.selection(), fx),
            Action::InfoHere => {
                let here = Target {
                    kind: if self.at.prefix.is_empty() { Kind::Bucket } else { Kind::Prefix },
                    bucket: self.at.bucket.clone(),
                    key: self.at.prefix.clone(),
                    size: 0,
                };
                self.info(vec![here], fx);
            }
            Action::Filter if self.focus == Focus::Preview => {
                self.search = Input::default();
                self.searching = true;
                self.pager.deselect();
                self.pager.begin_search();
            }
            Action::Filter => {
                self.anchor = None;
                self.filtering = true;
            }
            Action::Find => self.open_find(fx),
            Action::Sort => {
                self.anchor = None;
                self.sort = match self.sort {
                    Sort::Name => Sort::Size,
                    Sort::Size => Sort::Modified,
                    Sort::Modified => Sort::Name,
                };
                self.rearrange(fx);
            }
            Action::Reverse => {
                self.anchor = None;
                self.reverse = !self.reverse;
                self.rearrange(fx);
            }
            Action::Refresh => {
                self.anchor = None;
                self.refresh(fx);
                self.say(Tone::Info, "refreshing");
            }
            Action::ScrollDown => self.pager.scroll_to(self.pager.scroll + self.half_preview()),
            Action::ScrollUp => self.pager.scroll_to(self.pager.scroll.saturating_sub(self.half_preview())),
            Action::NextTab | Action::PrevTab if self.preview.is_some() => {
                let at = Tab::ALL.iter().position(|t| *t == self.tab).unwrap_or(0);
                let by = if action == Action::NextTab { 1 } else { 2 };
                self.set_tab(Tab::ALL[(at + by) % 3], fx);
            }
            Action::NextTab | Action::PrevTab => {}
            Action::Next => self.next_match(true),
            Action::Prev => self.next_match(false),
            Action::Wrap => {
                self.wrap = !self.wrap;
                self.relayout(fx);
                self.say(Tone::Info, if self.wrap { "wrapping lines" } else { "cutting long lines" });
            }
            Action::Zoom => {
                if self.zoom {
                    self.zoom = false;
                } else {
                    self.focus_preview(fx);
                    self.zoom = self.focus == Focus::Preview;
                }
                self.slide = None;
                self.relayout(fx);
                self.follow();
            }
            Action::Goto => {
                let uri = self.at.uri();
                self.overlay = Some(Overlay::Goto(Input::new(&uri)));
            }
            Action::Connections => {
                self.overlay = Some(Overlay::Connections(Picker::default()));
                let conn = self.config.connection();
                fx.push(Effect::Profiles { epoch: self.epoch, conn });
            }
            Action::Themes => {
                self.overlay = Some(Overlay::Themes { cursor: self.theme, before: self.theme });
            }
            Action::Log => {
                self.overlay = Some(Overlay::Log { cursor: self.log.len().saturating_sub(1) });
            }
            Action::Diagnostics => self.overlay = Some(Overlay::Diagnostics { scroll: 0 }),
            Action::Cancel => {
                fx.push(Effect::Cancel);
                let downloads = !self.jobs.is_empty();
                self.jobs.clear();
                if matches!(self.overlay, Some(Overlay::Conflict { .. })) {
                    self.overlay = None;
                }
                let mut said = vec![];
                if downloads {
                    said.push("downloads cancelled; finished files are kept".to_owned());
                }
                if let Some(d) = self.deleting.take() {
                    said.push(format!("deletion stopped after {} of {}", d.done, d.total));
                    self.forget_bucket(&d.bucket, fx);
                }
                let mut tone = Tone::Info;
                if let Some(find) = self.find.as_mut().filter(|f| f.running()) {
                    find.scan = Scan::Done;
                    find.cut = Some(Cut::Stopped);
                    fx.push(Effect::StopFind);
                    said.extend(find.gap());
                    tone = Tone::Warning;
                }
                self.say(tone, said.join("; "));
            }
            Action::Palette => {
                self.overlay = Some(Overlay::Palette(Picker::default()));
            }
            Action::Escape => self.escape(fx),
            Action::Quit if self.jobs.is_empty() && self.deleting.is_none() => self.quit = true,
            Action::Quit => self.overlay = Some(Overlay::Quit),
            Action::ForceQuit => self.quit = true,
        }
    }

    fn info(&mut self, targets: Vec<Target>, fx: &mut Vec<Effect>) {
        let lone = match targets.as_slice() {
            [one] if one.kind == Kind::Bucket => Some(one.bucket.clone()),
            _ => None,
        };
        let subject = match targets.as_slice() {
            [one] => one.uri(),
            many => format!("{} entries of {}", many.len(), self.at.uri()),
        };
        // Selected objects are in the listing already.
        let mut stats = Stats::default();
        for t in targets.iter().filter(|t| t.kind == Kind::Object) {
            let listed = self.listing().and_then(|l| l.entries.iter().find(|e| e.key == t.key));
            if let Some(e) = listed {
                stats.add(&e.key, e.size, e.modified, &e.class);
            }
        }
        let id = self.id();
        let scan = if targets.iter().all(|t| t.kind == Kind::Object) {
            Scan::Done
        } else {
            for t in targets.iter().filter(|t| t.kind != Kind::Object) {
                let command = format!("s3 ls {} --recursive --summarize", shell(&t.uri()));
                self.aws(command);
            }
            fx.push(Effect::Measure { epoch: self.epoch, id, targets, stats: Box::new(stats.clone()) });
            Scan::Running
        };
        let mut info = Info {
            id,
            subject: text::clean(&subject),
            scan,
            stats,
            scroll: 0,
            bucket: None,
            reading: false,
            policy: false,
        };
        if let Some(bucket) = lone {
            for command in bucket::COMMANDS {
                self.aws(format!("s3api {command} --bucket {}", shell(&bucket)));
            }
            fx.push(Effect::Describe { epoch: self.epoch, id, bucket });
            info.bucket = Some(Bucket::default());
            info.reading = true;
        }
        self.overlay = Some(Overlay::Info(Box::new(info)));
    }

    fn described(&mut self, id: u64, bucket: Bucket) {
        if let Some(Overlay::Info(info)) = &mut self.overlay
            && info.id == id
        {
            info.bucket = Some(bucket);
            info.reading = false;
        }
    }

    fn measured(&mut self, id: u64, stats: Stats, scan: Scan) {
        let Some(Overlay::Info(info)) = &mut self.overlay else {
            return;
        };
        if info.id != id {
            return;
        }
        info.stats = stats;
        info.scan = scan;
        if let Scan::Failed(e) = &info.scan {
            let message = e.message.clone();
            self.record(Tone::Error, message);
        }
    }

    fn set_tab(&mut self, tab: Tab, fx: &mut Vec<Effect>) {
        self.tab = tab;
        self.pager = Pager::default();
        self.unlight();
        self.relayout(fx);
    }

    /// Only text has something to go into; while it loads, it may turn out to be.
    fn readable(&self) -> bool {
        match self.preview.as_ref().map(|p| &p.shown) {
            Some(Shown::Ready { doc, .. }) => !doc.binary,
            Some(Shown::Loading) => true,
            Some(Shown::Failed(_)) | None => false,
        }
    }

    fn focus_preview(&mut self, fx: &mut Vec<Effect>) {
        if !self.readable() {
            self.say(Tone::Info, "no text to read here");
            return;
        }
        let from = self.drawn();
        let was = (self.focus, self.zoom);
        self.focus = Focus::Preview;
        self.marks.clear();
        self.anchor = None;
        // Too narrow for the panel beside the list.
        if self.areas().preview.width == 0 {
            self.zoom = true;
        }
        if was != (self.focus, self.zoom) {
            self.glide(from);
            self.relayout(fx);
        }
        // `J` and `K` may have scrolled past the cursor.
        self.pager.scroll_to(self.pager.scroll);
    }

    fn focus_objects(&mut self, fx: &mut Vec<Effect>) {
        let from = self.drawn();
        let was = (self.focus, self.zoom);
        self.focus = Focus::Objects;
        self.pager.deselect();
        self.zoom = false;
        if was != (self.focus, self.zoom) {
            self.glide(from);
            self.relayout(fx);
        }
    }

    fn preview_action(&mut self, action: Action, fx: &mut Vec<Effect>) -> bool {
        let page = isize::try_from(self.half_preview()).unwrap_or(1);
        match action {
            Action::Down => self.pager.vertical(1),
            Action::Up => self.pager.vertical(-1),
            Action::HalfDown => self.pager.page(page),
            Action::HalfUp => self.pager.page(-page),
            Action::Top => self.pager.goto_row(0),
            Action::Bottom => self.pager.goto_row(usize::MAX),
            Action::Parent => {
                if !self.pager.back() {
                    self.focus_objects(fx);
                }
            }
            // Enter on a prefix still descends.
            Action::Open if self.entry().is_none_or(|e| e.kind == Kind::Object) => self.pager.forward(),
            Action::WordNext => self.pager.word(Word::Next),
            Action::WordBack => self.pager.word(Word::Back),
            Action::WordEnd => self.pager.word(Word::End),
            Action::LineStart => self.pager.line_start(),
            Action::LineEnd => self.pager.line_end(),
            Action::Visual => self.pager.select(Select::Chars),
            Action::VisualLine => self.pager.select(Select::Lines),
            Action::Yank => self.yank_text(fx),
            _ => return false,
        }
        true
    }

    fn escape(&mut self, fx: &mut Vec<Effect>) {
        if self.focus == Focus::Preview && self.pager.deselect() {
            return;
        }
        if !self.search.text.is_empty() {
            self.search = Input::default();
            self.pager.find("");
        } else if self.focus == Focus::Preview {
            self.focus_objects(fx);
        } else if self.anchor.is_some() {
            self.anchor = None;
        } else if !self.marks.is_empty() {
            self.marks.clear();
        } else if !self.filter.text.is_empty() {
            self.filter = Input::default();
            self.rearrange(fx);
        } else if self.finding {
            self.close_find(fx);
        }
    }

    /// Why an action would do nothing now.
    pub fn unavailable(&self, action: Action) -> Option<&'static str> {
        let objects = self.focus == Focus::Objects;
        match action {
            Action::Yank if !objects && self.pager.rows.is_empty() => Some("nothing to copy"),
            Action::Info | Action::Delete | Action::Download if !objects => {
                Some("leave the preview first: press esc")
            }
            Action::Edit if !self.marks.is_empty() || self.anchor.is_some() => {
                Some("the editor opens one object: esc clears the selection")
            }
            Action::Edit => self.uneditable(),
            Action::Delete if self.deleting.is_some() => Some("a deletion is running"),
            Action::InfoHere | Action::Find if self.at.is_root() => Some("open a bucket first"),
            Action::Find if !objects => Some("leave the preview first: press esc"),
            Action::Download | Action::Yank | Action::Info | Action::Delete
                if objects && self.selection().is_empty() =>
            {
                Some("nothing selected")
            }
            Action::Delete if self.selection().iter().any(|t| t.kind == Kind::Bucket) => {
                Some("buckets are not deleted")
            }
            Action::Mark if !objects => Some("leave the preview first: press esc"),
            Action::Bookmark if self.entry().is_none() => Some("nothing to bookmark"),
            Action::PrevBookmark | Action::NextBookmark if self.bookmarks.is_empty() => {
                Some("no bookmarks: m keeps the entry under the cursor")
            }
            Action::WordNext | Action::WordBack | Action::WordEnd | Action::LineStart | Action::LineEnd
                if objects =>
            {
                Some("enter a text object first: press l")
            }
            Action::Parent if objects && self.at.is_root() => Some("already at the list of buckets"),
            Action::Next | Action::Prev if self.pager.matches.is_empty() => {
                Some("no search matches: open a text object and press /")
            }
            Action::Cancel if self.jobs.is_empty() && self.deleting.is_none() && !self.scanning() => {
                Some("no download, deletion or search is running")
            }
            _ => None,
        }
    }

    /// The editor's key is shown unless it cannot be used once the preview is in.
    fn editable(&self) -> bool {
        self.uneditable().is_none_or(|why| why == READING)
    }

    /// Why the editor cannot open the row under the cursor.
    fn uneditable(&self) -> Option<&'static str> {
        match self.entry() {
            None => return Some("nothing selected"),
            Some(e) if e.kind != Kind::Object => return Some("only objects open in the editor"),
            Some(_) => {}
        }
        match self.preview.as_ref().map(|p| &p.shown) {
            Some(Shown::Ready { head, .. }) if head.archived => Some("archived: S3 serves it once restored"),
            Some(Shown::Ready { doc, .. }) if doc.binary => Some("binary data: the editor opens text only"),
            // The preview inflates it; the editor would get the compressed bytes.
            Some(Shown::Ready { head, .. }) if head.bytes.starts_with(&[0x1f, 0x8b]) => {
                Some("compressed: the editor opens text only")
            }
            Some(Shown::Ready { .. }) => None,
            Some(Shown::Loading) | None => Some(READING),
            Some(Shown::Failed(_)) => Some("the object cannot be read"),
        }
    }

    fn download_for_editor(&mut self, edit: &mut Edit, fx: &mut Vec<Effect>) {
        edit.stage = Stage::Fetching { bytes: 0 };
        fx.push(Effect::Fetch {
            job: edit.job,
            epoch: self.epoch,
            bucket: edit.target.bucket.clone(),
            key: edit.target.key.clone(),
            name: edit.target.file_name(),
            writable: self.conn.writable,
        });
    }

    /// The overlay's edit, if it is `job` at a stage `stage` accepts; else
    /// the job's leftovers are released.
    fn editing(&mut self, job: u64, stage: fn(&Stage) -> bool, fx: &mut Vec<Effect>) -> Option<Edit> {
        match &self.overlay {
            Some(Overlay::Edit(e)) if e.job == job && stage(&e.stage) => Some((**e).clone()),
            _ => {
                fx.push(Effect::Release { job, keep: false });
                None
            }
        }
    }

    fn fetched(&mut self, job: u64, result: Result<Opened, Failure>, fx: &mut Vec<Effect>) {
        let Some(mut edit) = self.editing(job, |s| matches!(s, Stage::Fetching { .. }), fx) else { return };
        match result {
            Ok(Opened { path, etag }) => {
                let local = shell(&path.to_string_lossy());
                self.aws(format!("s3 cp {} {local}", shell(&edit.target.uri())));
                edit.stage = Stage::Open { path, etag };
                fx.push(Effect::Edit { job, editor: self.config.get("editor").to_owned() });
                self.overlay = Some(Overlay::Edit(Box::new(edit)));
            }
            Err(e) => {
                self.overlay = None;
                fx.push(Effect::Release { job, keep: false });
                self.say(Tone::Error, format!("cannot open {}: {}", edit.target.base(), e.message));
            }
        }
    }

    fn edited(&mut self, job: u64, result: Result<Edited, Failure>, fx: &mut Vec<Effect>) {
        let Some(mut edit) = self.editing(job, |s| matches!(s, Stage::Open { .. }), fx) else { return };
        let Stage::Open { path, etag } = edit.stage.clone() else { return };
        let name = edit.target.base().to_owned();
        self.overlay = None;
        match result {
            Err(e) => {
                fx.push(Effect::Release { job, keep: false });
                self.say(Tone::Error, e.message);
            }
            Ok(Edited { changed: false, failed, .. }) => {
                fx.push(Effect::Release { job, keep: false });
                match failed {
                    Some(why) => self.say(Tone::Warning, why),
                    None => self.say(Tone::Info, format!("{name} closed unchanged")),
                }
            }
            Ok(Edited { changed: true, failed: Some(why), .. }) => {
                fx.push(Effect::Release { job, keep: true });
                self.say(
                    Tone::Warning,
                    format!("{why}; not uploaded, your version is in {}", path.display()),
                );
            }
            Ok(Edited { changed: true, bytes, failed: None }) => {
                edit.stage = Stage::Changed { path, etag, bytes };
                self.overlay = Some(Overlay::Edit(Box::new(edit)));
            }
        }
    }

    fn uploaded(&mut self, job: u64, result: Result<(), Failure>, fx: &mut Vec<Effect>) {
        let Some(edit) = self.editing(job, |s| matches!(s, Stage::Uploading { .. }), fx) else { return };
        let Stage::Uploading { path, bytes } = &edit.stage else { return };
        self.overlay = None;
        let name = edit.target.base();
        match result {
            Ok(()) => {
                fx.push(Effect::Release { job, keep: false });
                self.say(Tone::Success, format!("uploaded {name} ({})", text::size(*bytes)));
                self.forget_bucket(&edit.target.bucket, fx);
            }
            Err(e) => {
                fx.push(Effect::Release { job, keep: true });
                let text =
                    format!("{name} not uploaded: {}; your version is in {}", e.message, path.display());
                self.say(Tone::Error, text);
            }
        }
    }

    /// Keys of the edit dialog; false closes it.
    fn edit_key(&mut self, edit: &mut Edit, key: Key, fx: &mut Vec<Effect>) -> bool {
        let job = edit.job;
        let no = matches!(key, Key::Esc | Key::Enter | Key::Char('n' | 'q'));
        match &edit.stage {
            Stage::Ask if key == Key::Char('y') => self.download_for_editor(edit, fx),
            Stage::Ask if no => {
                self.say(Tone::Info, "nothing opened");
                return false;
            }
            Stage::Fetching { .. } if matches!(key, Key::Esc | Key::Char('q')) => {
                fx.push(Effect::Release { job, keep: false });
                self.say(Tone::Info, "opening cancelled");
                return false;
            }
            Stage::Changed { path, etag, bytes } if key == Key::Char('y') && self.conn.writable => {
                let t = &edit.target;
                let command = format!(
                    "s3api put-object --bucket {} --key {} --body {} --if-match {}",
                    shell(&t.bucket),
                    shell(&t.key),
                    shell(&path.to_string_lossy()),
                    shell(etag)
                );
                self.aws(command);
                let (bucket, key, etag) = (t.bucket.clone(), t.key.clone(), etag.clone());
                fx.push(Effect::Upload { job, bucket, key, etag });
                edit.stage = Stage::Uploading { path: path.clone(), bytes: *bytes };
            }
            Stage::Changed { path, .. } if no => {
                fx.push(Effect::Release { job, keep: true });
                self.say(Tone::Warning, format!("not uploaded; your version is in {}", path.display()));
                return false;
            }
            Stage::Uploading { path, .. } if key == Key::Esc => {
                fx.push(Effect::Release { job, keep: true });
                let text = format!(
                    "upload stopped, it may have landed: r shows; your version is in {}",
                    path.display()
                );
                self.say(Tone::Warning, text);
                return false;
            }
            _ => {}
        }
        true
    }

    pub fn default_path(&self, targets: &[Target]) -> String {
        let dir = self.config.get("download_dir");
        let dir = match (dir, dir.ends_with('/')) {
            ("", _) => match self.home.as_deref().and_then(|h| self.cwd.strip_prefix(h)) {
                Some("") => "~/".into(),
                Some(rest) if rest.starts_with('/') => format!("~{rest}/"),
                _ => format!("{}/", self.cwd.trim_end_matches('/')),
            },
            (dir, true) => dir.to_owned(),
            (dir, false) => format!("{dir}/"),
        };
        match targets {
            [one] if one.kind == Kind::Object => dir + &one.file_name(),
            [one] => dir + &one.file_name() + "/",
            _ => dir,
        }
    }

    /// Commands equivalent to the download, for the prompt and the log.
    pub fn download_commands(&self, targets: &[Target], input: &str) -> Vec<String> {
        let home = self.home.as_deref();
        let path = match (input.trim().strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => format!("{home}/{rest}"),
            _ => input.trim().to_owned(),
        };
        let lone = targets.len() == 1;
        targets
            .iter()
            .map(|t| {
                let dest = match (lone, t.kind) {
                    (true, _) => path.clone(),
                    (false, Kind::Object) => {
                        format!("{}/{}", path.trim_end_matches('/'), t.file_name())
                    }
                    (false, _) => format!("{}/{}/", path.trim_end_matches('/'), t.file_name()),
                };
                let recursive = if t.kind == Kind::Object { "" } else { " --recursive" };
                self.cli(&format!("s3 cp {} {}{recursive}", shell(&t.uri()), shell(&dest)))
            })
            .collect()
    }

    /// Best match first; without a query, recently used first, then table order.
    pub fn palette_rows(&self, query: &str) -> Vec<&'static Spec> {
        let recency = |s: &Spec| self.recent.iter().rev().position(|a| *a == s.action).unwrap_or(usize::MAX);
        let mut rows: Vec<(i64, usize, &Spec)> = match Fuzzy::new(query) {
            None => return SPECS.iter().collect(),
            Some(fuzzy) => SPECS
                .iter()
                .filter_map(|s| {
                    let named = fuzzy.find(s.name).map(|h| h.score + 40);
                    let score =
                        named.or_else(|| fuzzy.find(&format!("{} {}", s.name, s.help)).map(|h| h.score))?;
                    Some((score, recency(s), s))
                })
                .collect(),
        };
        rows.sort_by_key(|(score, recent, _)| (std::cmp::Reverse(*score), *recent));
        rows.into_iter().map(|r| r.2).collect()
    }

    /// A profile that a connection uses is not offered bare: it would go to AWS
    /// instead of the connection's endpoint, under the same name.
    fn configured(&self, profile: &str) -> bool {
        self.config.connections.values().any(|c| c.get("profile").is_some_and(|p| p == profile))
    }

    pub fn connection_rows(&self, query: &str) -> Vec<Choice> {
        let all =
            self.config.connections.keys().map(|n| Choice::Connection(n.clone())).chain(
                self.profiles.iter().filter(|p| !self.configured(p)).map(|n| Choice::Profile(n.clone())),
            );
        match Fuzzy::new(query) {
            None => all.collect(),
            Some(fuzzy) => all
                .filter(|c| match c {
                    Choice::Connection(n) | Choice::Profile(n) => fuzzy.find(n).is_some(),
                })
                .collect(),
        }
    }

    fn overlay_key(&mut self, mut overlay: Overlay, key: Key, fx: &mut Vec<Effect>) {
        let step = |cursor: usize, len: usize| match key {
            Key::Down | Key::Tab => (cursor + 1).min(len.saturating_sub(1)),
            Key::Up | Key::BackTab => cursor.saturating_sub(1),
            Key::PageDown => (cursor + 10).min(len.saturating_sub(1)),
            Key::PageUp => cursor.saturating_sub(10),
            _ => cursor,
        };
        match &mut overlay {
            Overlay::Palette(picker) => {
                let rows = self.palette_rows(&picker.search.text);
                match picker.key(key, rows.len()) {
                    Picked::Close => return,
                    // A disabled command keeps the palette open and does nothing.
                    Picked::Accept
                        if rows.get(picker.cursor).is_some_and(|s| self.unavailable(s.action).is_some()) => {}
                    Picked::Accept => {
                        let Some(spec) = rows.get(picker.cursor) else { return };
                        self.recent.retain(|a| *a != spec.action);
                        self.recent.push(spec.action);
                        // Esc from the palette already left it.
                        if spec.action != Action::Escape {
                            self.perform(spec.action, fx);
                        }
                        return;
                    }
                    Picked::Nothing => {}
                }
            }
            Overlay::Themes { cursor, before } => {
                match key {
                    Key::Esc | Key::Char('q') => {
                        self.theme = *before;
                        return;
                    }
                    Key::Enter => {
                        let name = self.themes[*cursor].0.clone();
                        if let Some(path) = self.config.theme_file.clone() {
                            fx.push(Effect::SaveTheme(path, name));
                        }
                        return;
                    }
                    Key::Char('j') => *cursor = (*cursor + 1).min(self.themes.len() - 1),
                    Key::Char('k') => *cursor = cursor.saturating_sub(1),
                    Key::Char('g') | Key::Home => *cursor = 0,
                    Key::Char('G') | Key::End => *cursor = self.themes.len() - 1,
                    _ => *cursor = step(*cursor, self.themes.len()),
                }
                self.theme = *cursor;
            }
            Overlay::Connections(picker) => {
                let rows = self.connection_rows(&picker.search.text);
                match picker.key(key, rows.len()) {
                    Picked::Close => {
                        self.quit |= self.choosing;
                        return;
                    }
                    Picked::Accept => {
                        let Some(choice) = rows.get(picker.cursor) else { return };
                        let conn = self.config.pick(choice);
                        self.connect(conn, fx);
                        return;
                    }
                    Picked::Nothing => {}
                }
            }
            Overlay::Goto(input) => match key {
                Key::Esc => return,
                Key::Enter => {
                    let at = Location::parse(&input.text);
                    self.go(at, fx);
                    return;
                }
                _ => drop(edit(input, key)),
            },
            Overlay::Download { input, targets, error, hints } => match key {
                Key::Esc => return,
                Key::Tab => fx.push(Effect::Complete(input.text.clone())),
                Key::Enter if input.text.trim().is_empty() => {
                    *error = Some("type a path, or Esc to cancel".into());
                }
                Key::Enter => {
                    let job = self.id();
                    self.jobs.push(Job { id: job, phase: Phase::Planning });
                    for command in self.download_commands(targets, &input.text) {
                        self.record(Tone::Info, command);
                    }
                    fx.push(Effect::Plan {
                        job,
                        epoch: self.epoch,
                        targets: targets.clone(),
                        input: input.text.clone(),
                    });
                    self.marks.clear();
                    self.anchor = None;
                    return;
                }
                _ => {
                    edit(input, key);
                    *error = None;
                    hints.clear();
                }
            },
            Overlay::Conflict { job, plan, cursor } => {
                let choice = match key {
                    Key::Esc => Some(0),
                    Key::Enter => Some(*cursor),
                    Key::Char('j' | 'l') | Key::Right => {
                        *cursor = (*cursor + 1).min(2);
                        None
                    }
                    Key::Char('k' | 'h') | Key::Left => {
                        *cursor = cursor.saturating_sub(1);
                        None
                    }
                    _ => {
                        *cursor = step(*cursor, 3);
                        None
                    }
                };
                match choice {
                    Some(0) => {
                        self.close(*job);
                        fx.push(Effect::Forget { job: *job });
                        self.say(Tone::Info, "download cancelled");
                        return;
                    }
                    Some(n) => {
                        self.launch(*job, plan.clone(), n == 2, fx);
                        return;
                    }
                    None => {}
                }
            }
            Overlay::Delete { job, targets, removal } => match key {
                Key::Char('y') => {
                    // Still counting: there is nothing to confirm yet.
                    if let Some(removal) = removal.take() {
                        self.remove(*job, targets, removal, fx);
                        return;
                    }
                }
                Key::Esc | Key::Enter | Key::Char('n' | 'q') => {
                    fx.push(Effect::Forget { job: *job });
                    self.say(Tone::Info, "nothing deleted");
                    return;
                }
                _ => {}
            },
            Overlay::Edit(edit) => {
                if !self.edit_key(edit, key, fx) {
                    return;
                }
            }
            Overlay::Copy { targets, cursor } => {
                let field = match key {
                    Key::Esc | Key::Char('q') => return,
                    Key::Enter => Field::ALL.get(*cursor).copied(),
                    Key::Char('j') => {
                        *cursor = (*cursor + 1).min(Field::ALL.len() - 1);
                        None
                    }
                    Key::Char('k') => {
                        *cursor = cursor.saturating_sub(1);
                        None
                    }
                    // On the presigned row, wherever the cursor was, to show what changed.
                    Key::Char('h' | 'l') | Key::Left | Key::Right => {
                        let longer = matches!(key, Key::Char('l') | Key::Right);
                        self.ttl = if longer {
                            (self.ttl + 1).min(TTLS.len() - 1)
                        } else {
                            self.ttl.saturating_sub(1)
                        };
                        *cursor = Field::ALL.len() - 1;
                        None
                    }
                    Key::Char(c) => Field::ALL.iter().copied().find(|f| f.key() == c),
                    _ => {
                        *cursor = step(*cursor, Field::ALL.len());
                        None
                    }
                };
                if let Some(field) = field
                    && self.copy(field, targets, fx)
                {
                    return;
                }
            }
            Overlay::ReadOnly => {
                if matches!(key, Key::Esc | Key::Enter | Key::Char('q')) {
                    return;
                }
            }
            Overlay::Quit => match key {
                Key::Char('y') => {
                    self.quit = true;
                    return;
                }
                Key::Esc | Key::Enter | Key::Char('n' | 'q') => return,
                _ => {}
            },
            Overlay::Info(info) if key == Key::Char('y') => {
                fx.push(Effect::Yank(info.text()));
                self.say(Tone::Success, if info.policy { "copied the policy" } else { "copied the summary" });
            }
            Overlay::Info(info) if info.policy => match key {
                Key::Enter => {
                    fx.push(Effect::StopMeasure);
                    return;
                }
                Key::Esc | Key::Char('q' | 'p') => {
                    info.policy = false;
                    info.scroll = 0;
                }
                _ => info.scroll = scrolled(info.scroll, key),
            },
            Overlay::Info(info) if key == Key::Char('p') && info.bucket.is_some() => {
                if info.has_policy() {
                    info.policy = true;
                    info.scroll = 0;
                } else if info.reading {
                    self.say(Tone::Info, "still reading the bucket's settings");
                } else {
                    self.say(Tone::Info, "no policy to show");
                }
            }
            Overlay::Info(info) => match key {
                Key::Esc | Key::Enter | Key::Char('q') => {
                    fx.push(Effect::StopMeasure);
                    return;
                }
                _ => info.scroll = scrolled(info.scroll, key),
            },
            Overlay::Log { cursor } if key == Key::Char('y') => {
                if let Some((_, text)) = self.log.get(*cursor) {
                    fx.push(Effect::Yank(text.clone()));
                    self.light(Lit::Log(*cursor), fx);
                }
            }
            Overlay::Log { cursor: scroll } | Overlay::Diagnostics { scroll } => {
                if matches!(key, Key::Esc | Key::Enter | Key::Char('q')) {
                    return;
                }
                *scroll = scrolled(*scroll, key);
            }
        }
        self.overlay = Some(overlay);
        self.clamp_overlay();
    }

    /// Scrolling up from a stored end must move at once.
    fn clamp_overlay(&mut self) {
        let (log, notes) = (self.log.len(), self.diagnostics.len());
        match &mut self.overlay {
            Some(Overlay::Log { cursor }) => *cursor = (*cursor).min(log.saturating_sub(1)),
            Some(Overlay::Diagnostics { scroll }) => *scroll = (*scroll).min(notes.saturating_sub(1)),
            Some(Overlay::Info(info)) => info.scroll = info.scroll.min(info.rows().len().saturating_sub(1)),
            _ => {}
        }
    }

    fn launch(&mut self, id: u64, plan: Plan, overwrite: bool, fx: &mut Vec<Effect>) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        job.phase = Phase::Running {
            done: 0,
            files: plan.items.len(),
            skipped: 0,
            bytes: 0,
            total: plan.bytes,
            errors: 0,
            rejected: plan.rejected.len(),
        };
        let concurrency = self.config.int("download_concurrency") as usize;
        fx.push(Effect::Download { job: id, plan, overwrite, concurrency });
    }

    fn planned(&mut self, id: u64, result: Result<Plan, Failure>, fx: &mut Vec<Effect>) {
        if !self.jobs.iter().any(|j| j.id == id) {
            return;
        }
        let plan = match result {
            Ok(plan) => plan,
            Err(e) => {
                self.close(id);
                fx.push(Effect::Forget { job: id });
                self.say(Tone::Error, format!("download failed: {}", e.message));
                return;
            }
        };
        for key in &plan.rejected {
            self.record(Tone::Error, format!("not downloaded, no safe local path: {}", text::clean(key)));
        }
        if plan.items.is_empty() {
            self.close(id);
            fx.push(Effect::Forget { job: id });
            let why = if plan.rejected.is_empty() {
                "nothing to download"
            } else {
                "no key has a safe local path; L: command log"
            };
            self.say(Tone::Error, why);
        } else if plan.conflicts > 0 {
            // A prompt the user is in is not taken from them; its keys would answer this one.
            if self.overlay.is_some() || self.filtering || self.searching {
                self.close(id);
                fx.push(Effect::Forget { job: id });
                let n = plan.conflicts;
                self.say(Tone::Error, format!("download stopped: {n} files exist; start it again to choose"));
            } else {
                self.overlay = Some(Overlay::Conflict { job: id, plan, cursor: 0 });
            }
        } else {
            self.launch(id, plan, false, fx);
        }
    }

    fn text_input(&mut self, key: Key, fx: &mut Vec<Effect>) {
        if self.searching {
            match key {
                Key::Esc => {
                    self.searching = false;
                    self.search = Input::default();
                    self.pager.cancel_search();
                }
                Key::Enter => {
                    self.searching = false;
                    self.pager.end_search();
                }
                _ => {
                    if edit(&mut self.search, key) {
                        self.pager.search(&self.search.text);
                    }
                }
            }
            return;
        }
        match key {
            Key::Esc => {
                self.filtering = false;
                self.filter = Input::default();
                self.rearrange(fx);
            }
            Key::Enter => self.filtering = false,
            Key::Down => self.step(self.cursor + 1, fx),
            Key::Up => self.step(self.cursor.saturating_sub(1), fx),
            _ => {
                if edit(&mut self.filter, key) {
                    self.rearrange(fx);
                }
            }
        }
    }

    fn key(&mut self, key: Key, fx: &mut Vec<Effect>) {
        if key == Key::Ctrl('c') {
            self.quit = true;
            return;
        }
        if let Some(overlay) = self.overlay.take() {
            self.overlay_key(overlay, key, fx);
            return;
        }
        let typing = self.filtering || self.searching;
        let chord = matches!(key, Key::Ctrl(c) if !EDITING.contains(&c));
        if typing && !chord {
            self.text_input(key, fx);
            return;
        }
        if let Some(action) = self.keymap.action(key, self.focus == Focus::Preview) {
            if typing {
                self.filtering = false;
                self.searching = false;
            }
            self.perform(action, fx);
        }
    }

    fn paste(&mut self, text: &str, fx: &mut Vec<Effect>) {
        match &mut self.overlay {
            Some(Overlay::Goto(input)) => input.insert(text.trim()),
            Some(Overlay::Download { input, .. }) => input.insert(text.trim()),
            Some(Overlay::Palette(picker) | Overlay::Connections(picker)) if picker.searching => {
                picker.search.insert(text);
                picker.cursor = 0;
            }
            Some(_) => {}
            None if self.searching => {
                self.search.insert(text);
                self.pager.search(&self.search.text);
            }
            None if self.filtering => {
                self.filter.insert(text);
                self.rearrange(fx);
            }
            None => {}
        }
    }

    fn mouse(&mut self, kind: &Mouse, x: u16, y: u16, fx: &mut Vec<Effect>) {
        let areas = self.areas();
        if let Some(overlay) = self.overlay.take() {
            let area = self.dialog_area(&overlay);
            match kind {
                Mouse::ScrollDown => self.overlay_key(overlay, Key::Down, fx),
                Mouse::ScrollUp => self.overlay_key(overlay, Key::Up, fx),
                _ if !layout::within(area, x, y) => self.overlay_key(overlay, Key::Esc, fx),
                _ => self.overlay_click(overlay, area, x, y, fx),
            }
            return;
        }
        let objects = layout::within(areas.objects, x, y);
        let preview = layout::within(areas.preview, x, y);
        match kind {
            Mouse::ScrollDown if preview => self.pager.scroll_to(self.pager.scroll + 3),
            Mouse::ScrollUp if preview => self.pager.scroll_to(self.pager.scroll.saturating_sub(3)),
            Mouse::ScrollDown if objects => self.step(self.cursor + 3, fx),
            Mouse::ScrollUp if objects => self.step(self.cursor.saturating_sub(3), fx),
            Mouse::ScrollDown | Mouse::ScrollUp => {}
            Mouse::Click | Mouse::Double if objects => {
                self.focus_objects(fx);
                let row = self.offset + usize::from(y.saturating_sub(areas.objects.y + 1));
                if y > areas.objects.y && row < self.visible.len() && y + 1 < areas.objects.bottom() {
                    self.step(row, fx);
                    if matches!(kind, Mouse::Double) {
                        self.perform(Action::Open, fx);
                    }
                }
            }
            Mouse::Click | Mouse::Double if preview => {
                let tab = (y == areas.preview.y && self.preview.is_some())
                    .then(|| layout::tab_at(usize::from(x - areas.preview.x)))
                    .flatten();
                match tab {
                    Some(tab) => self.set_tab(tab, fx),
                    None => {
                        self.focus_preview(fx);
                        let inside = x > areas.preview.x && y > areas.preview.y;
                        if self.focus == Focus::Preview && inside {
                            let at = |v: u16, edge: u16| usize::from(v - edge - 1);
                            self.pager.click(at(y, areas.preview.y), at(x, areas.preview.x));
                        }
                    }
                }
            }
            Mouse::Click | Mouse::Double if layout::within(areas.parent, x, y) => {
                self.focus_objects(fx);
                self.perform(Action::Parent, fx);
            }
            Mouse::Click | Mouse::Double if y == areas.bar.y => {
                if let Some(action) = self.bar_at(usize::from(x)) {
                    self.perform(action, fx);
                }
            }
            _ => {}
        }
    }

    pub fn dialog_area(&self, overlay: &Overlay) -> Rect {
        let rows = match overlay {
            Overlay::Palette(_) | Overlay::Info(_) | Overlay::Log { .. } | Overlay::Diagnostics { .. } => {
                usize::MAX
            }
            Overlay::Themes { .. } => self.themes.len(),
            // Unfiltered, so that typing does not resize it.
            Overlay::Connections(_) => self.connection_rows("").len().max(2),
            Overlay::Goto(_) => 1,
            Overlay::Download { .. } => 8,
            Overlay::Conflict { .. } => 7,
            Overlay::Delete { .. } | Overlay::Edit(_) => 4,
            Overlay::Copy { .. } => 2 + Field::ALL.len(),
            Overlay::ReadOnly => 4,
            Overlay::Quit => 2,
        };
        // Connections show a name, a host and the access on one row.
        let widest = if matches!(overlay, Overlay::Connections(_)) { 116 } else { 84 };
        self.areas().dialog(self.size.0, self.size.1, rows, widest)
    }

    /// Right-aligned on the dialog's last row; those that do not fit are left out.
    pub fn buttons(&self, overlay: &Overlay, area: Rect) -> Vec<Button> {
        let wanted: &[(Key, &str)] = match overlay {
            Overlay::Palette(p) if p.searching => &[(Key::Enter, "Run")],
            Overlay::Palette(_) => &[(Key::Enter, "Run"), (Key::Char('/'), "Search")],
            Overlay::Themes { .. } => &[(Key::Enter, "Apply")],
            Overlay::Connections(p) if p.searching => &[(Key::Enter, "Connect")],
            Overlay::Connections(_) => &[(Key::Enter, "Connect"), (Key::Char('/'), "Search")],
            Overlay::Goto(_) => &[(Key::Enter, "Go")],
            Overlay::Download { .. } => &[(Key::Enter, "Download"), (Key::Tab, "Complete path")],
            Overlay::Conflict { .. } => &[(Key::Enter, "Confirm")],
            Overlay::Delete { .. } => &[(Key::Enter, "Keep"), (Key::Char('y'), "Delete")],
            Overlay::Edit(e) => match e.stage {
                Stage::Ask => &[(Key::Enter, "Cancel"), (Key::Char('y'), "Open")],
                Stage::Fetching { .. } => &[(Key::Esc, "Cancel")],
                Stage::Open { .. } => &[],
                Stage::Changed { .. } if self.conn.writable => {
                    &[(Key::Enter, "Keep local"), (Key::Char('y'), "Upload")]
                }
                Stage::Changed { .. } => &[(Key::Enter, "Close")],
                Stage::Uploading { .. } => &[(Key::Esc, "Stop")],
            },
            Overlay::Copy { .. } => &[(Key::Enter, "Copy")],
            Overlay::ReadOnly => &[(Key::Enter, "Close")],
            Overlay::Quit => &[(Key::Enter, "Stay"), (Key::Char('y'), "Quit")],
            Overlay::Info(i) if i.policy => &[(Key::Esc, "Back"), (Key::Char('y'), "Copy")],
            Overlay::Info(i) if i.has_policy() => {
                &[(Key::Enter, "Close"), (Key::Char('y'), "Copy"), (Key::Char('p'), "Policy")]
            }
            Overlay::Info(_) => &[(Key::Enter, "Close"), (Key::Char('y'), "Copy")],
            Overlay::Log { .. } => &[(Key::Char('y'), "Copy")],
            Overlay::Diagnostics { .. } => &[(Key::Enter, "Continue")],
        };
        if area.height < 3 + layout::FOOTER {
            return vec![];
        }
        let mut right = area.right().saturating_sub(2);
        let mut out = vec![];
        for (key, name) in wanted {
            let glyph = match key {
                Key::Enter if self.config.get("glyphs") == "ascii" => "enter",
                Key::Enter => "⏎",
                Key::Tab => "tab",
                Key::Esc => "esc",
                Key::Char('/') => "/",
                Key::Char('p') => "p",
                _ => "y",
            };
            let width = u16::try_from(text::width(glyph) + name.len() + 3).unwrap_or(0);
            let Some(x) = right.checked_sub(width).filter(|x| *x > area.x) else { break };
            out.push(Button { key: *key, glyph, name, area: Rect::new(x, area.bottom() - 2, width, 1) });
            right = x.saturating_sub(2);
        }
        out
    }

    /// List overlays draw one input row, then rows from `overlay_offset`.
    fn overlay_click(&mut self, mut overlay: Overlay, area: Rect, x: u16, y: u16, fx: &mut Vec<Effect>) {
        let Some(row) = y.checked_sub(area.y + 1).map(usize::from) else {
            self.overlay = Some(overlay);
            return;
        };
        let button = self.buttons(&overlay, area).into_iter().find(|b| layout::within(b.area, x, y));
        if let Some(button) = button {
            self.overlay_key(overlay, button.key, fx);
            return;
        }
        let rows = usize::from(area.height.saturating_sub(2 + layout::FOOTER));
        let picked = match &mut overlay {
            Overlay::Palette(picker) => {
                let len = self.palette_rows(&picker.search.text).len();
                pick(&mut picker.cursor, Some(row), rows, len)
            }
            Overlay::Connections(picker) => {
                let len = self.connection_rows(&picker.search.text).len();
                pick(&mut picker.cursor, Some(row), rows, len)
            }
            Overlay::Themes { cursor, .. } => pick(cursor, Some(row), rows, self.themes.len()),
            Overlay::Conflict { cursor, .. } => pick(cursor, row.checked_sub(4), 3, 3),
            Overlay::Copy { cursor, .. } => {
                let n = Field::ALL.len();
                pick(cursor, row.checked_sub(2), n, n)
            }
            _ => false,
        };
        if picked {
            if let Overlay::Themes { cursor, .. } = &overlay {
                self.theme = *cursor;
            }
            self.overlay_key(overlay, Key::Enter, fx);
        } else {
            self.overlay = Some(overlay);
        }
    }

    pub fn bar(&self) -> Vec<(String, &'static str, Action)> {
        let mut actions = vec![];
        if self.focus == Focus::Preview {
            actions.extend([Action::Visual, Action::VisualLine, Action::Yank, Action::Filter]);
            if !self.pager.matches.is_empty() {
                actions.extend([Action::Next, Action::Prev]);
            }
            actions.extend([Action::NextTab, Action::Wrap, Action::Zoom]);
            if self.editable() {
                actions.push(Action::Edit);
            }
        } else if self.entry().is_some() {
            actions.extend([Action::Download, Action::Yank]);
            if self.editable() {
                actions.push(Action::Edit);
            }
            if self.conn.writable && !self.at.is_root() {
                actions.push(Action::Delete);
            }
            if self.entry().is_some_and(|e| e.kind != Kind::Object) || !self.marks.is_empty() {
                actions.push(Action::Info);
            }
            actions.extend([Action::Mark, Action::Visual, Action::Bookmark]);
            actions.push(Action::Sort);
            if self.preview.is_some() {
                actions.push(Action::NextTab);
            }
        }
        if self.focus == Focus::Objects && !self.at.is_root() && !self.finding {
            actions.push(Action::Find);
        }
        if self.bookmarks.len() > 1 {
            actions.push(Action::PrevBookmark);
        }
        if !self.jobs.is_empty() || self.deleting.is_some() || self.scanning() {
            actions.insert(0, Action::Cancel);
        }
        if self.focus == Focus::Objects {
            actions.extend([Action::Refresh, Action::Goto, Action::Connections]);
        }
        let preview = self.focus == Focus::Preview;
        let mut bar: Vec<_> = actions
            .into_iter()
            .map(|a| (self.keymap.label_in(a, preview).to_owned(), spec_of(a).name, a))
            .collect();
        let stuck =
            !self.marks.is_empty() || self.anchor.is_some() || !self.filter.text.is_empty() || self.finding;
        if stuck || self.focus == Focus::Preview {
            bar.insert(0, ("esc".into(), spec_of(Action::Escape).name, Action::Escape));
        }
        bar
    }

    /// Entries that fit, then the palette's at the end.
    pub fn bar_shown(&self) -> Vec<(String, &'static str, Action)> {
        let palette = ("?".to_owned(), spec_of(Action::Palette).name, Action::Palette);
        let len = |e: &(String, &'static str, Action)| e.0.len() + e.1.len() + 4;
        let mut room = usize::from(self.size.0).saturating_sub(len(&palette));
        let mut out: Vec<_> = self
            .bar()
            .into_iter()
            .take_while(|e| {
                let fits = len(e) <= room;
                room = room.saturating_sub(len(e));
                fits
            })
            .collect();
        out.push(palette);
        out
    }

    fn bar_at(&self, x: usize) -> Option<Action> {
        let mut at = 0;
        for (key, name, action) in self.bar_shown() {
            let end = at + key.len() + name.len() + 4;
            if (at..end).contains(&x) {
                return Some(action);
            }
            at = end;
        }
        None
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        let mut fx = vec![];
        match msg {
            Msg::Key(key) => self.key(key, &mut fx),
            Msg::Paste(text) => self.paste(&text, &mut fx),
            Msg::Mouse(kind, x, y) => self.mouse(&kind, x, y, &mut fx),
            Msg::Resize(w, h) => {
                self.size = (w, h);
                self.slide = None;
                self.follow();
                self.relayout(&mut fx);
                self.clamp_overlay();
            }
            Msg::Tick => {
                self.ticks += 1;
                if let Some(toast) = &mut self.toast {
                    toast.ticks = toast.ticks.saturating_sub(1);
                    if toast.ticks == 0 {
                        self.toast = None;
                    }
                }
            }
            Msg::Frame => {
                if let Some(s) = &mut self.slide {
                    s.frame += 1;
                    if s.frame >= s.frames {
                        self.slide = None;
                    }
                }
            }
            Msg::HoverDue(n) if n == self.hover => self.hover_due(&mut fx),
            Msg::FlashDone(n) => {
                if self.flash.as_ref().is_some_and(|f| f.id == n) {
                    self.flash = None;
                }
            }
            Msg::Listed { epoch, at, request, result } if epoch == self.epoch => {
                self.listed(at, request, result, &mut fx);
            }
            Msg::Previewed { epoch, request, result } if epoch == self.epoch => {
                if self.preview.as_ref().is_some_and(|p| p.request == request) {
                    let shown = match result {
                        Ok((head, doc)) => Shown::Ready { doc: Arc::new(doc), head },
                        Err(e) => {
                            self.record(Tone::Error, e.message.clone());
                            Shown::Failed(e)
                        }
                    };
                    self.show(shown, &mut fx);
                }
            }
            Msg::Rendered { epoch, request, doc } if epoch == self.epoch => {
                if let Some(Preview { request: r, shown: Shown::Ready { head, .. }, .. }) = &self.preview
                    && *r == request
                {
                    let head = head.clone();
                    self.show(Shown::Ready { doc: Arc::new(doc), head }, &mut fx);
                }
            }
            Msg::Planned { job, result } => self.planned(job, result, &mut fx),
            Msg::Progress { job, bytes: more } => {
                if let Some(Phase::Running { bytes, .. }) = self.phase(job) {
                    *bytes += more;
                }
                if let Some(Overlay::Edit(e)) = &mut self.overlay
                    && let Stage::Fetching { bytes } = &mut e.stage
                    && e.job == job
                {
                    *bytes += more;
                }
            }
            Msg::FileDone { job, outcome } => {
                if let Some(Phase::Running { done, skipped, errors, .. }) = self.phase(job) {
                    *done += 1;
                    match &outcome {
                        Ok(true) => {}
                        Ok(false) => *skipped += 1,
                        Err(_) => *errors += 1,
                    }
                    if let Err(e) = outcome {
                        self.record(Tone::Error, e.message);
                    }
                }
            }
            Msg::JobDone { job } => self.job_done(job),
            Msg::Surveyed { job, result } => self.surveyed(job, result, &mut fx),
            Msg::Removed { job, deleted, errors } => {
                if let Some(d) = self.deleting.as_mut().filter(|d| d.id == job) {
                    d.done += deleted + errors.len();
                    d.failed += errors.len();
                    for error in errors {
                        self.record(Tone::Error, format!("not deleted: {error}"));
                    }
                }
            }
            Msg::RemoveDone { job, result } => self.removed(job, result, &mut fx),
            Msg::Measured { id, stats, scan } => self.measured(id, *stats, scan),
            Msg::Described { id, bucket } => self.described(id, *bucket),
            Msg::Found { id, entries, scan } => self.found_page(id, entries, scan, &mut fx),
            Msg::Profiles { epoch, names } if epoch == self.epoch => self.profiles = names,
            Msg::Completed { input: asked, matches } => self.completed(&asked, matches),
            Msg::Versions(result) => self.versions(result, &mut fx),
            Msg::Presigned(result) => self.presigned(result, &mut fx),
            Msg::Fetched { job, result } => self.fetched(job, result, &mut fx),
            Msg::Edited { job, result } => self.edited(job, result, &mut fx),
            Msg::Uploaded { job, result } => self.uploaded(job, result, &mut fx),
            Msg::Note(tone, text) => self.say(tone, text),
            _ => {}
        }
        self.prompt();
        fx
    }

    fn phase(&mut self, job: u64) -> Option<&mut Phase> {
        self.jobs.iter_mut().find(|j| j.id == job).map(|j| &mut j.phase)
    }

    fn job_done(&mut self, id: u64) {
        let Some(Phase::Running { done, skipped, errors, bytes, rejected, .. }) = self.phase(id).cloned()
        else {
            return;
        };
        self.close(id);
        let saved = done - skipped - errors;
        let mut text =
            format!("downloaded {saved} file{} ({})", if saved == 1 { "" } else { "s" }, text::size(bytes));
        if skipped > 0 {
            text += &format!(", skipped {skipped}");
        }
        if rejected > 0 {
            text += &format!(", {rejected} without a safe local path");
        }
        if errors > 0 {
            text += &format!(", {errors} failed");
        }
        if errors + rejected > 0 {
            text += "; L: command log";
            self.say(Tone::Error, text);
        } else {
            self.say(Tone::Success, text);
        }
    }

    fn surveyed(&mut self, job: u64, result: Result<Removal, Failure>, fx: &mut Vec<Effect>) {
        let Some(Overlay::Delete { job: open, removal, .. }) = &mut self.overlay else {
            fx.push(Effect::Forget { job });
            return;
        };
        if *open != job {
            fx.push(Effect::Forget { job });
            return;
        }
        match result {
            Ok(found) if !found.keys.is_empty() => *removal = Some(found),
            Ok(_) => {
                self.overlay = None;
                fx.push(Effect::Forget { job });
                self.say(Tone::Info, "nothing to delete");
            }
            Err(e) => {
                self.overlay = None;
                fx.push(Effect::Forget { job });
                self.say(Tone::Error, format!("cannot list what to delete: {}", e.message));
            }
        }
    }

    fn remove(&mut self, job: u64, targets: &[Target], removal: Removal, fx: &mut Vec<Effect>) {
        for t in targets {
            let recursive = if t.kind == Kind::Object { "" } else { " --recursive" };
            let command = format!("s3 rm {}{recursive}", shell(&t.uri()));
            self.aws(command);
        }
        self.deleting = Some(Deleting {
            id: job,
            bucket: removal.bucket.clone(),
            done: 0,
            total: removal.keys.len(),
            failed: 0,
        });
        self.marks.clear();
        self.anchor = None;
        fx.push(Effect::Delete { job, removal });
    }

    fn removed(&mut self, job: u64, result: Result<(), Failure>, fx: &mut Vec<Effect>) {
        let Some(d) = self.deleting.take_if(|d| d.id == job) else { return };
        let deleted = d.done - d.failed;
        let mut text = format!("deleted {deleted} object{}", if deleted == 1 { "" } else { "s" });
        if d.failed > 0 {
            text += &format!(", {} refused", d.failed);
        }
        match result {
            Err(e) => self.say(Tone::Error, format!("{text}; then: {}", e.message)),
            Ok(()) if d.failed > 0 => self.say(Tone::Error, text + "; L: command log"),
            Ok(()) => self.say(Tone::Success, text),
        }
        self.forget_bucket(&d.bucket, fx);
    }

    /// Listings, searches and previews of a bucket something was deleted from are stale.
    fn forget_bucket(&mut self, bucket: &str, fx: &mut Vec<Effect>) {
        self.save_view();
        self.listings.retain(|l, _| l.bucket != bucket);
        self.cache.retain(|p| p.id.0 != bucket);
        if self.find.as_ref().is_some_and(|f| f.at.bucket == bucket) {
            if self.finding {
                let filtering = self.filtering;
                self.rescan(fx);
                self.filtering = filtering;
                return;
            }
            self.find = None;
            fx.push(Effect::StopFind);
        }
        if self.at.bucket == bucket {
            // Finishing in the background must not end the filter being typed.
            let filtering = self.filtering;
            self.preview = None;
            self.enter(self.at.clone(), fx);
            self.filtering = filtering;
        }
    }

    fn listed(&mut self, at: Location, request: u64, result: Result<Page, Failure>, fx: &mut Vec<Effect>) {
        let here = at == self.at && !self.finding;
        let key = if here { self.entry().map(|e| e.key.clone()) } else { None };
        let Some(listing) = self.listings.get_mut(&at).filter(|l| l.request == request) else {
            return;
        };
        listing.loading = false;
        let first = !listing.loaded;
        listing.loaded = true;
        match result {
            Ok(page) => {
                listing.entries.extend(page.entries);
                listing.next = page.next;
            }
            Err(e) => {
                listing.error = Some(e.clone());
                self.record(Tone::Error, e.message);
            }
        }
        if here {
            let saved = self.views.get(&at).map(|v| v.cursor.clone());
            let key = if first { saved.or(key) } else { key };
            self.arrange(key.as_deref());
            self.more(fx);
            self.hovered(fx);
        }
    }

    fn completed(&mut self, asked: &str, matches: Vec<String>) {
        let Some(Overlay::Download { input, hints, .. }) = &mut self.overlay else {
            return;
        };
        if input.text != asked {
            return;
        }
        if let Some(first) = matches.first() {
            let common = matches.iter().fold(first.clone(), |held, m| {
                let mut n = held.bytes().zip(m.bytes()).take_while(|(a, b)| a == b).count();
                while !held.is_char_boundary(n) {
                    n -= 1;
                }
                held[..n].to_owned()
            });
            if common.len() > input.text.len() {
                *input = Input::new(&common);
            }
        }
        *hints = if matches.len() > 1 { matches } else { vec![] };
    }
}

/// A bucket is listed by its name.
fn listed_key(t: &Target) -> &str {
    if t.kind == Kind::Bucket { &t.bucket } else { &t.key }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn scrolled(from: usize, key: Key) -> usize {
    match key {
        Key::Char('g') | Key::Home => 0,
        Key::Char('G') | Key::End => usize::MAX,
        Key::Char('j') | Key::Down => from.saturating_add(1),
        Key::Char('k') | Key::Up => from.saturating_sub(1),
        Key::PageDown | Key::Ctrl('d') => from.saturating_add(10),
        Key::PageUp | Key::Ctrl('u') => from.saturating_sub(10),
        _ => from,
    }
}

/// Chords a text field uses itself.
const EDITING: &[char] = &['u', 'w'];

/// True when the text changed.
fn edit(input: &mut Input, key: Key) -> bool {
    let before = input.text.len();
    match key {
        Key::Char(c) => input.insert(c.encode_utf8(&mut [0; 4])),
        Key::Backspace => input.backspace(),
        Key::Delete => input.delete(),
        Key::Left => input.left(),
        Key::Right => input.right(),
        Key::Home => input.home(),
        Key::End => input.end(),
        Key::Ctrl('u') => input.clear_left(),
        Key::Ctrl('w') => input.delete_word(),
        _ => {}
    }
    input.text.len() != before
}

pub fn overlay_offset(cursor: usize, rows: usize) -> usize {
    (cursor + 1).saturating_sub(rows.max(1))
}

fn pick(cursor: &mut usize, row: Option<usize>, rows: usize, len: usize) -> bool {
    let hit = row.filter(|r| *r < rows).map(|r| r + overlay_offset(*cursor, rows)).filter(|r| *r < len);
    if let Some(hit) = hit {
        *cursor = hit;
    }
    hit.is_some()
}

/// Ease-out cubic progress of `frame` in `frames`, in thousandths.
fn ease(frame: u64, frames: u64) -> u64 {
    let left = 1000 - (frame * 1000 / frames.max(1)).min(1000);
    1000 - left * left * left / 1_000_000
}

/// Edges, not widths, are moved, so the rectangle stays within both ends.
fn between(from: Rect, to: Rect, t: u64) -> Rect {
    let at = |a: u16, b: u16| {
        let t = i64::try_from(t).unwrap_or(1000);
        let x = i64::from(a) + (i64::from(b) - i64::from(a)) * t / 1000;
        u16::try_from(x).unwrap_or(b)
    };
    let left = at(from.x, to.x);
    let right = at(from.right(), to.right()).max(left);
    Rect::new(left, to.y, right - left, to.height)
}
