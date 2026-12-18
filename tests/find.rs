//! `F`: the search below a location; no I/O.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers")]

use std::collections::BTreeMap;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use seeek::app::{App, Boot, Cut, Effect, Msg, Scan, start};
use seeek::config::{Config, Sources};
use seeek::keys::Key;
use seeek::location::Location;
use seeek::s3::{Entry, Failure, Kind, Page};
use seeek::theme::Depth;

fn object(key: &str) -> Entry {
    Entry {
        kind: Kind::Object,
        key: key.into(),
        name: key.strip_prefix("p/").unwrap_or(key).into(),
        size: 1,
        modified: Some(1_767_225_600),
        class: String::new(),
        etag: String::new(),
    }
}

fn app(flags: &[(&str, &str)]) -> App {
    let flags: BTreeMap<String, String> =
        flags.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let (mut a, fx) = start(Boot {
        config: Config::load(&Sources { flags, ..Sources::default() }).unwrap(),
        location: Some(Location::parse("b/p/")),
        depth: Depth::True,
        size: (120, 30),
        home: None,
        cwd: "/work".into(),
    });
    for e in fx {
        if let Effect::List { epoch, at, request, .. } = e {
            let folder = Entry { kind: Kind::Prefix, size: 0, ..object("p/x/") };
            let entries = if at == a.at { vec![object("p/top.md"), folder] } else { vec![] };
            a.update(Msg::Listed { epoch, at, request, result: Ok(Page { entries, next: None }) });
        }
    }
    a
}

fn key(a: &mut App, key: Key) -> Vec<Effect> {
    a.update(Msg::Key(key))
}

fn keys(a: &mut App, text: &str) -> Vec<Effect> {
    let mut out = vec![];
    for c in text.chars() {
        let k = match c {
            '\n' => Key::Enter,
            '\u{1b}' => Key::Esc,
            c => Key::Char(c),
        };
        out.extend(key(a, k));
    }
    out
}

/// Starts the search and answers it with one page.
fn find(a: &mut App, entries: Vec<Entry>) -> (u64, Vec<Effect>) {
    let fx = keys(a, "F");
    let id = fx
        .iter()
        .find_map(|e| match e {
            Effect::Find { id, at, .. } if *at == a.at => Some(*id),
            _ => None,
        })
        .expect("a search");
    (id, a.update(Msg::Found { id, entries, scan: Scan::Running }))
}

fn names(a: &App) -> Vec<&str> {
    a.visible.iter().map(|i| a.listing().unwrap().entries[*i].name.as_str()).collect()
}

fn frame(a: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(a.size.0, a.size.1)).unwrap();
    terminal.draw(|f| seeek::ui::draw(a, f)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..a.size.1)
        .map(|y| (0..a.size.0).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>() + "\n")
        .collect()
}

fn tree() -> Vec<Entry> {
    ["p/x/y/scoring-nvidia.json", "p/x/y/z.txt", "p/x/", "p/top.md"].map(object).to_vec()
}

#[test]
fn folders_and_objects_are_one_row_each_and_the_query_matches_the_path() {
    let mut a = app(&[]);
    find(&mut a, tree());
    assert!(a.finding && a.filtering, "the query is typed at once");
    assert_eq!(names(&a), ["x/", "x/y/", "top.md", "x/y/scoring-nvidia.json", "x/y/z.txt"]);
    keys(&mut a, "y/scor nvi");
    assert_eq!(names(&a), ["x/y/scoring-nvidia.json"]);
    let shown = frame(&a);
    assert!(shown.contains("Found 1 of 5") && shown.contains("find: y/scor nvi"), "{shown}");
    assert!(shown.contains("searched"), "the parent column shows where the search began");
    assert!(a.log.last().unwrap().1.contains("aws s3 ls s3://b/p/ --recursive"));
}

#[test]
fn esc_clears_the_query_then_leaves_and_f_comes_back_to_the_same_results() {
    let mut a = app(&[]);
    let (id, _) = find(&mut a, tree());
    a.update(Msg::Found { id, entries: vec![], scan: Scan::Done });
    keys(&mut a, "top\n");
    assert_eq!(names(&a), ["top.md"]);
    keys(&mut a, "\u{1b}");
    assert_eq!(names(&a).len(), 5);
    keys(&mut a, "\u{1b}");
    assert!(!a.finding);
    assert_eq!(names(&a), ["x/", "top.md"]);
    let fx = keys(&mut a, "F");
    assert!(!fx.iter().any(|e| matches!(e, Effect::Find { .. })), "{fx:?}");
    assert_eq!(names(&a).len(), 5);
    assert!(frame(&a).contains("complete"));
}

#[test]
fn a_folder_row_opens_and_h_from_the_results_goes_back() {
    let mut a = app(&[]);
    find(&mut a, tree());
    keys(&mut a, "\n");
    keys(&mut a, "jl");
    assert_eq!(a.at.uri(), "s3://b/p/x/y/");
    assert!(!a.finding);
    keys(&mut a, "hhF");
    assert!(a.finding);
    assert_eq!(a.entry().unwrap().name, "x/y/", "the cursor is where it was left");
    keys(&mut a, "\nh");
    assert!(!a.finding && a.at.uri() == "s3://b/p/");
}

#[test]
fn the_limit_cuts_the_search_and_stays_on_screen() {
    let mut a = app(&[("find_limit", "1000")]);
    let many = (0..1200).map(|i| object(&format!("p/k{i:04}.txt"))).collect();
    let (id, fx) = find(&mut a, many);
    assert!(fx.iter().any(|e| matches!(e, Effect::StopFind)), "{fx:?}");
    let find = a.find.as_ref().unwrap();
    assert_eq!((find.listing.entries.len(), find.cut), (1000, Some(Cut::Limit(1000))));
    a.update(Msg::Found { id, entries: vec![object("p/later.txt")], scan: Scan::Running });
    assert_eq!(a.find.as_ref().unwrap().listing.entries.len(), 1000, "later pages are dropped");
    assert!(a.log.last().unwrap().1.contains("cut at 1,000 rows (find_limit)"));

    keys(&mut a, "\n");
    let shown = frame(&a);
    assert!(shown.contains("Found 1000") && shown.contains("cut at 1,000"), "{shown}");
    for _ in 0..30 {
        a.update(Msg::Tick);
    }
    assert!(a.toast.is_none());
    let shown = frame(&a);
    assert!(shown.contains("search cut at 1,000 rows (find_limit); more lie below"), "{shown}");

    keys(&mut a, "/nothing-like-it");
    let shown = frame(&a);
    assert!(shown.contains("The search cut"), "an empty result says it may be missing: {shown}");
}

#[test]
fn ctrl_k_stops_the_search_and_marks_it() {
    let mut a = app(&[]);
    find(&mut a, tree());
    assert!(a.bar().iter().any(|(_, _, act)| *act == seeek::keys::Action::Cancel));
    let fx = key(&mut a, Key::Ctrl('k'));
    assert!(fx.iter().any(|e| matches!(e, Effect::StopFind)), "{fx:?}");
    assert_eq!(a.find.as_ref().unwrap().cut, Some(Cut::Stopped));
    assert!(frame(&a).contains("stopped"));
}

#[test]
fn a_failed_search_says_so() {
    let mut a = app(&[]);
    let (id, _) = find(&mut a, vec![object("p/a.txt")]);
    let e = Failure { code: "AccessDenied".into(), message: "Access Denied".into() };
    a.update(Msg::Found { id, entries: vec![], scan: Scan::Failed(e) });
    let shown = frame(&a);
    assert!(shown.contains("incomplete") && shown.contains("Access Denied"), "{shown}");
}

#[test]
fn refresh_searches_again_with_the_same_query() {
    let mut a = app(&[]);
    let (id, _) = find(&mut a, tree());
    keys(&mut a, "z\n");
    let fx = keys(&mut a, "r");
    let Some(Effect::Find { id: again, .. }) = fx.iter().find(|e| matches!(e, Effect::Find { .. })) else {
        panic!("{fx:?}")
    };
    assert_ne!(*again, id);
    a.update(Msg::Found { id, entries: tree(), scan: Scan::Running });
    assert!(a.find.as_ref().unwrap().listing.entries.is_empty(), "the old search is dropped");
    a.update(Msg::Found { id: *again, entries: tree(), scan: Scan::Done });
    assert_eq!(names(&a), ["x/y/z.txt"]);
}

#[test]
fn there_is_nothing_to_search_at_the_top() {
    let mut a = app(&[]);
    keys(&mut a, "hh");
    assert!(a.at.is_root());
    assert!(keys(&mut a, "F").is_empty());
    assert_eq!(a.toast.as_ref().unwrap().text, "open a bucket first");
}
