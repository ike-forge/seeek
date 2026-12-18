//! The one key table: dispatch, palette, bar and remapping all read [`SPECS`].

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Open,
    Parent,
    Down,
    Up,
    Bottom,
    Top,
    HalfDown,
    HalfUp,
    Download,
    Edit,
    Delete,
    Info,
    InfoHere,
    Filter,
    Find,
    Mark,
    Bookmark,
    PrevBookmark,
    NextBookmark,
    Visual,
    VisualLine,
    WordNext,
    WordBack,
    WordEnd,
    LineStart,
    LineEnd,
    Yank,
    Sort,
    Reverse,
    Refresh,
    ScrollDown,
    ScrollUp,
    NextTab,
    PrevTab,
    Next,
    Prev,
    Wrap,
    Zoom,
    Goto,
    Connections,
    Themes,
    Log,
    Diagnostics,
    Cancel,
    Palette,
    Escape,
    Quit,
    ForceQuit,
}

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub action: Action,
    pub id: &'static str,
    pub keys: &'static [&'static str],
    /// The bar's label and the palette's name.
    pub name: &'static str,
    pub help: &'static str,
    pub group: &'static str,
    pub remap: bool,
    /// Bound only while the preview has the focus, where it shadows the others.
    pub preview: bool,
}

const fn spec(
    action: Action,
    id: &'static str,
    keys: &'static [&'static str],
    name: &'static str,
    group: &'static str,
    help: &'static str,
) -> Spec {
    Spec { action, id, keys, name, help, group, remap: true, preview: false }
}

const fn fixed(mut s: Spec) -> Spec {
    s.remap = false;
    s
}

const fn cursor(action: Action, id: &'static str, keys: &'static [&'static str], name: &'static str) -> Spec {
    let mut s = fixed(spec(action, id, keys, name, "Preview", "in the focused preview"));
    s.preview = true;
    s
}

pub const SPECS: &[Spec] = &[
    spec(
        Action::Download,
        "download",
        &["w"],
        "download",
        "Objects",
        "save, write, export the object, prefix or marked entries to disk",
    ),
    spec(
        Action::Edit,
        "edit",
        &["e", "ctrl-e"],
        "edit",
        "Objects",
        "open the text object in your editor; asks before uploading a change",
    ),
    spec(
        Action::Delete,
        "delete",
        &["d"],
        "delete",
        "Objects",
        "remove the object, prefix or marked entries from S3; asks first",
    ),
    spec(
        Action::Info,
        "info",
        &["i"],
        "info",
        "Objects",
        "count objects, total size and other statistics of the entry or marks",
    ),
    spec(
        Action::InfoHere,
        "info_here",
        &["I"],
        "info here",
        "Objects",
        "statistics of everything below the open bucket or prefix",
    ),
    fixed(spec(
        Action::Open,
        "open",
        &["l", "enter", "right"],
        "open",
        "Objects",
        "enter the bucket or prefix, or read a text object; right in the preview",
    )),
    fixed(spec(
        Action::Parent,
        "parent",
        &["h", "left", "backspace"],
        "parent",
        "Objects",
        "up one level; left in the preview, out of it at column 0",
    )),
    spec(Action::Mark, "mark", &["space"], "mark", "Objects", "select or unselect this entry"),
    spec(
        Action::Bookmark,
        "bookmark",
        &["m"],
        "bookmark",
        "Objects",
        "keep or drop the entry for ctrl-o and tab, until seeek quits",
    ),
    spec(
        Action::PrevBookmark,
        "prev_bookmark",
        &["ctrl-o"],
        "previous bookmark",
        "Global",
        "to the bookmark before this one, or back to the last one reached",
    ),
    spec(
        Action::NextBookmark,
        "next_bookmark",
        &["tab"],
        "next bookmark",
        "Global",
        "to the bookmark after this one; tab is how terminals send ctrl-i",
    ),
    spec(
        Action::Visual,
        "visual",
        &["v"],
        "visual select",
        "Objects",
        "select rows, or characters in the preview",
    ),
    spec(Action::VisualLine, "visual_line", &["V"], "visual lines", "Preview", "select whole lines"),
    spec(
        Action::Yank,
        "yank",
        &["y"],
        "copy",
        "Objects",
        "copy the URI, URL, ARN, key, name, ETag or version ID; in the preview, the selection or line",
    ),
    cursor(Action::WordNext, "word_next", &["w"], "next word"),
    cursor(Action::WordBack, "word_back", &["b"], "previous word"),
    cursor(Action::WordEnd, "word_end", &["e"], "end of word"),
    cursor(Action::LineStart, "line_start", &["0"], "start of line"),
    cursor(Action::LineEnd, "line_end", &["$"], "end of line"),
    fixed(spec(
        Action::Filter,
        "filter",
        &["/"],
        "filter",
        "Objects",
        "filter entries, or search in the preview",
    )),
    spec(
        Action::Find,
        "find",
        &["F"],
        "find below",
        "Objects",
        "search every folder and object below the open bucket or prefix",
    ),
    spec(Action::Sort, "sort", &["s"], "sort", "Objects", "order by name, size or modified"),
    spec(Action::Reverse, "reverse", &["S"], "reverse sort", "Objects", "ascending or descending"),
    spec(Action::Refresh, "refresh", &["r"], "refresh", "Objects", "reload the listing and the preview"),
    spec(Action::NextTab, "next_tab", &["]"], "next tab", "Preview", "rendered, raw, info"),
    spec(Action::PrevTab, "prev_tab", &["["], "previous tab", "Preview", "rendered, raw, info"),
    spec(
        Action::ScrollDown,
        "scroll_down",
        &["J"],
        "scroll preview down",
        "Preview",
        "without leaving the list",
    ),
    spec(Action::ScrollUp, "scroll_up", &["K"], "scroll preview up", "Preview", "without leaving the list"),
    spec(Action::Next, "next_match", &["n"], "next match", "Preview", "of the preview search"),
    spec(Action::Prev, "prev_match", &["N"], "previous match", "Preview", "of the preview search"),
    spec(Action::Wrap, "wrap", &["W"], "wrap lines", "Preview", "wrap or cut long lines"),
    spec(Action::Zoom, "zoom", &["z"], "zoom preview", "Preview", "full width"),
    spec(Action::Goto, "goto", &["ctrl-g"], "go to URI", "Global", "jump to a bucket or prefix by name"),
    spec(
        Action::Connections,
        "connections",
        &["C"],
        "connections",
        "Global",
        "connect with another AWS profile or configured connection",
    ),
    spec(
        Action::Cancel,
        "cancel",
        &["ctrl-k"],
        "stop jobs",
        "Global",
        "cancel running downloads, deletions and searches",
    ),
    spec(Action::Themes, "themes", &["ctrl-t"], "change theme", "Global", "colours, light and dark"),
    spec(Action::Log, "log", &["L"], "command log", "Global", "aws CLI equivalents of what ran, and errors"),
    spec(Action::Diagnostics, "diagnostics", &["D"], "diagnostics", "Global", "configuration problems"),
    fixed(spec(Action::Down, "down", &["j", "down"], "down", "Motion", "next row or line")),
    fixed(spec(Action::Up, "up", &["k", "up"], "up", "Motion", "previous row or line")),
    fixed(spec(Action::Bottom, "bottom", &["G", "end"], "last", "Motion", "bottom")),
    fixed(spec(Action::Top, "top", &["g", "home"], "first", "Motion", "top")),
    fixed(spec(Action::HalfDown, "half_down", &["ctrl-d", "pagedown"], "half page down", "Motion", "")),
    fixed(spec(Action::HalfUp, "half_up", &["ctrl-u", "pageup"], "half page up", "Motion", "")),
    fixed(spec(
        Action::Escape,
        "escape",
        &["esc"],
        "cancel",
        "Global",
        "leave the filter, selection or preview",
    )),
    fixed(spec(Action::Palette, "palette", &["?", "ctrl-p"], "commands", "Global", "command palette, help")),
    fixed(spec(Action::Quit, "quit", &["q"], "quit", "Global", "asks while downloads run")),
    fixed(spec(Action::ForceQuit, "force_quit", &["ctrl-c"], "quit now", "Global", "without asking")),
];

pub fn spec_of(action: Action) -> &'static Spec {
    SPECS.iter().find(|s| s.action == action).unwrap_or(&SPECS[0])
}

pub fn parse(text: &str) -> Option<Key> {
    Some(match text {
        "space" => Key::Char(' '),
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "enter" => Key::Enter,
        "esc" => Key::Esc,
        "tab" => Key::Tab,
        "backtab" => Key::BackTab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        _ => {
            let (ctrl, rest) = text.strip_prefix("ctrl-").map_or((false, text), |r| (true, r));
            let mut chars = rest.chars();
            let (c, None) = (chars.next()?, chars.next()) else {
                return None;
            };
            if ctrl { Key::Ctrl(c) } else { Key::Char(c) }
        }
    })
}

/// Keys the terminal or multiplexer owns, and those that arrive as another key.
const RESERVED: &[char] = &['a', 'b', 's', 'q', 'z', 'i', 'm', 'h', 'j', '['];

#[derive(Debug, Clone)]
pub struct Keymap {
    map: BTreeMap<Key, Action>,
    preview: BTreeMap<Key, Action>,
    labels: BTreeMap<Action, String>,
}

impl Keymap {
    /// A remap replaces every default key of its action.
    pub fn new(user: &BTreeMap<String, String>, notes: &mut Vec<String>) -> Self {
        let mut bound: BTreeMap<Action, Vec<&str>> =
            SPECS.iter().map(|s| (s.action, s.keys.to_vec())).collect();
        let mut accepted: Vec<(&Spec, &str)> = Vec::new();
        for (id, text) in user {
            let Some(spec) = SPECS.iter().find(|s| s.id == id) else {
                notes.push(format!("keys.{id}: unknown action; ignored"));
                continue;
            };
            match parse(text) {
                _ if !spec.remap => notes.push(format!("keys.{id} cannot be remapped; ignored")),
                None => notes.push(format!("keys.{id}: {text:?} is not a key; ignored")),
                Some(Key::Ctrl(c)) if RESERVED.contains(&c) => {
                    notes.push(format!("keys.{id}: ctrl-{c} belongs to the terminal; ignored"));
                }
                Some(_) => accepted.push((spec, text)),
            }
        }
        // Resolved together, so two actions can swap keys; a conflict reverts one
        // remap, which can conflict in turn.
        loop {
            let mut trial = bound.clone();
            for (spec, text) in &accepted {
                trial.insert(spec.action, vec![text]);
            }
            let clash = accepted.iter().position(|(spec, text)| {
                trial.iter().any(|(action, keys)| *action != spec.action && keys.contains(text))
            });
            match clash {
                Some(i) => {
                    let (spec, text) = accepted.remove(i);
                    notes.push(format!("keys.{}: {text:?} is already bound; ignored", spec.id));
                }
                None => {
                    bound = trial;
                    break;
                }
            }
        }
        let layer = |preview| {
            bound
                .iter()
                .filter(|(a, _)| spec_of(**a).preview == preview)
                .flat_map(|(a, keys)| keys.iter().filter_map(|k| Some((parse(k)?, *a))))
                .collect()
        };
        Self {
            map: layer(false),
            preview: layer(true),
            labels: bound
                .iter()
                .map(|(a, keys)| (*a, keys.first().copied().unwrap_or("").to_owned()))
                .collect(),
        }
    }

    pub fn action(&self, key: Key, preview: bool) -> Option<Action> {
        self.preview.get(&key).filter(|_| preview).or_else(|| self.map.get(&key)).copied()
    }

    pub fn label(&self, action: Action) -> &str {
        self.labels.get(&action).map_or("", String::as_str)
    }

    /// As [`Self::label`], or the next key of the action where the preview
    /// shadows that one.
    pub fn label_in(&self, action: Action, preview: bool) -> &str {
        let label = self.label(action);
        if !preview || parse(label).is_none_or(|k| self.action(k, true) == Some(action)) {
            return label;
        }
        spec_of(action)
            .keys
            .iter()
            .find(|k| parse(k).is_some_and(|k| self.action(k, true) == Some(action)))
            .map_or("", |k| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(user: &[(&str, &str)]) -> (Keymap, Vec<String>) {
        let mut notes = vec![];
        let user = user.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        (Keymap::new(&user, &mut notes), notes)
    }

    #[test]
    fn every_key_parses_and_means_one_action() {
        let mut seen = BTreeMap::new();
        for s in SPECS {
            for k in s.keys {
                let key = parse(k).unwrap_or_else(|| panic!("{k}"));
                assert_eq!(seen.insert((s.preview, key), s.id), None, "{k}");
                assert!(!matches!(key, Key::Ctrl(c) if RESERVED.contains(&c)), "{k}");
            }
        }
        assert_eq!(map(&[]).1, Vec::<String>::new());
    }

    #[test]
    fn remaps_swap_and_bad_ones_are_reported() {
        let (m, notes) = map(&[("sort", "S"), ("reverse", "s")]);
        assert!(notes.is_empty());
        assert_eq!(m.action(Key::Char('S'), false), Some(Action::Sort));

        let (m, notes) =
            map(&[("sort", "y"), ("escape", "x"), ("nope", "x"), ("wrap", "ctrl-b"), ("zoom", "??")]);
        assert_eq!(notes.len(), 5, "{notes:?}");
        assert_eq!(m.action(Key::Char('s'), false), Some(Action::Sort));
        assert_eq!(m.action(Key::Char('y'), false), Some(Action::Yank));
        assert_eq!(m.action(Key::Char('w'), true), Some(Action::WordNext));
        assert_eq!(m.label_in(Action::Download, true), "");
        assert_eq!(m.label_in(Action::Edit, false), "e");
        assert_eq!(m.label_in(Action::Edit, true), "ctrl-e");
    }
}
