//! Keys in, state and frames out; no I/O.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers")]

use std::collections::BTreeMap;
use std::sync::Arc;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use seeek::app::{App, Boot, Edited, Effect, Focus, Mouse, Msg, Opened, Overlay, Scan, Stage, Tone, start};
use seeek::config::{Config, Sources};
use seeek::keys::{Action, Key, SPECS};
use seeek::location::Location;
use seeek::pager::Pos;
use seeek::preview;
use seeek::s3::{Entry, Failure, Head, Kind, Page, Plan, Presigned, Removal};
use seeek::theme::Depth;

fn entry(kind: Kind, key: &str, size: u64) -> Entry {
    Entry {
        kind,
        key: key.into(),
        name: key.into(),
        size,
        modified: Some(1_767_225_600),
        class: String::new(),
        etag: String::new(),
    }
}

fn boot(flags: &[(&str, &str)], size: (u16, u16), depth: Depth) -> (App, Vec<Effect>) {
    let flags: BTreeMap<String, String> =
        flags.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    start(Boot {
        config: Config::load(&Sources { flags, ..Sources::default() }).unwrap(),
        location: Some(Location::parse("b/p/")),
        depth,
        size,
        home: Some("/home/me".into()),
        cwd: "/home/me/work".into(),
    })
}

fn answer(app: &mut App, fx: Vec<Effect>, entries: &[Entry]) -> Vec<Effect> {
    let mut out = vec![];
    for e in fx {
        match e {
            Effect::List { epoch, at, request, .. } => {
                let entries = if at == app.at { entries.to_vec() } else { vec![] };
                out.extend(app.update(Msg::Listed {
                    epoch,
                    at,
                    request,
                    result: Ok(Page { entries, next: None }),
                }));
            }
            other => out.push(other),
        }
    }
    out
}

fn entries() -> Vec<Entry> {
    vec![
        entry(Kind::Object, "a.md", 30),
        entry(Kind::Object, "b.txt", 10),
        entry(Kind::Object, "c.txt", 20),
        entry(Kind::Prefix, "dir/", 0),
    ]
}

fn sized(flags: &[(&str, &str)], size: (u16, u16), depth: Depth) -> App {
    let (mut app, fx) = boot(flags, size, depth);
    let fx = answer(&mut app, fx, &entries());
    run(&mut app, fx);
    app
}

/// Answers the hover and the preview the way the runtime would.
fn run(app: &mut App, fx: Vec<Effect>) {
    for e in fx {
        let next = match e {
            Effect::Hover(n) => app.update(Msg::HoverDue(n)),
            Effect::Preview { epoch, request, entry, width, .. } => {
                let body = "# Title\n\nfind me\n\n".repeat(30);
                let head = Arc::new(Head {
                    total: body.len() as u64,
                    bytes: body.into_bytes(),
                    content_type: String::new(),
                    encoding: String::new(),
                    metadata: vec![],
                    ..Head::default()
                });
                let doc = preview::build(&entry, "s3://b/k", &head, width);
                app.update(Msg::Previewed { epoch, request, result: Ok((head, doc)) })
            }
            _ => continue,
        };
        run(app, next);
    }
}

fn app() -> App {
    sized(&[], (120, 30), Depth::True)
}

fn keys(app: &mut App, keys: &str) -> Vec<Effect> {
    let mut out = vec![];
    for c in keys.chars() {
        let key = match c {
            '\n' => Key::Enter,
            '\u{1b}' => Key::Esc,
            '\t' => Key::Tab,
            c => Key::Char(c),
        };
        out = app.update(Msg::Key(key));
        run(app, out.clone());
    }
    out
}

fn names(app: &App) -> Vec<&str> {
    app.visible.iter().map(|i| app.listing().unwrap().entries[*i].name.as_str()).collect()
}

fn frame(app: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(app.size.0, app.size.1)).unwrap();
    terminal.draw(|f| seeek::ui::draw(app, f)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..app.size.1)
        .map(|y| (0..app.size.0).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>() + "\n")
        .collect()
}

/// The lit characters of each row that contains `needle`, joined.
fn lit(app: &App, needle: &str) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(app.size.0, app.size.1)).unwrap();
    terminal.draw(|f| seeek::ui::draw(app, f)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let matched = app.style().matched();
    (0..app.size.1)
        .filter(|y| (0..app.size.0).map(|x| buffer[(x, *y)].symbol()).collect::<String>().contains(needle))
        .map(|y| {
            (0..app.size.0)
                .map(|x| &buffer[(x, y)])
                .filter(|c| c.fg == matched.fg.unwrap() && c.modifier.contains(matched.add_modifier))
                .map(|c| c.symbol().to_owned())
                .collect()
        })
        .collect()
}

#[test]
fn prefixes_come_first_and_sorting_keeps_the_cursor() {
    let mut a = app();
    assert_eq!(names(&a), ["dir/", "a.md", "b.txt", "c.txt"]);
    keys(&mut a, "j");
    keys(&mut a, "s");
    assert_eq!(names(&a), ["dir/", "b.txt", "c.txt", "a.md"]);
    assert_eq!(a.entry().unwrap().name, "a.md");
    keys(&mut a, "S");
    assert_eq!(names(&a), ["dir/", "a.md", "c.txt", "b.txt"]);
}

#[test]
fn info_counts_prefixes_until_closed() {
    let mut a = app();
    let fx = keys(&mut a, "i");
    let Some(Effect::Measure { id, targets, mut stats, .. }) = fx.into_iter().next() else { panic!() };
    assert_eq!(targets[0].uri(), "s3://b/dir/");
    stats.add("dir/x.csv", 2048, Some(0), "");
    a.update(Msg::Measured { id: id + 1, stats: Box::default(), scan: Scan::Done });
    a.update(Msg::Measured { id, stats, scan: Scan::Running });
    let shown = frame(&a);
    assert!(a.busy(), "the spinner needs ticks");
    a.update(Msg::Tick);
    assert_ne!(frame(&a), shown, "the spinner turns");
    assert!(
        shown.contains("s3://b/dir/") && shown.contains("counting") && shown.contains("2.0K (2,048 B)"),
        "{shown}"
    );
    assert!(matches!(&keys(&mut a, "y")[..], [Effect::Yank(text)] if text.contains(".csv")));
    assert!(matches!(&keys(&mut a, "\u{1b}")[..], [Effect::StopMeasure]));
    assert!(a.overlay.is_none());
}

#[test]
fn info_on_listed_objects_needs_no_listing() {
    let mut a = app();
    keys(&mut a, "j  ");
    assert!(keys(&mut a, "i").is_empty());
    let Some(Overlay::Info(info)) = &a.overlay else { panic!() };
    assert!(matches!(info.scan, Scan::Done));
    assert_eq!((info.stats.total.objects, info.stats.total.bytes), (2, 40));
    keys(&mut a, "q");
    let fx = keys(&mut a, "I");
    assert!(matches!(&fx[..], [Effect::Measure { targets, .. }] if targets[0].uri() == "s3://b/p/"));
}

#[test]
fn the_filter_is_live_and_letters_are_text_in_it() {
    let mut a = app();
    keys(&mut a, "/q");
    assert!(!a.quit && names(&a).is_empty());
    keys(&mut a, "\u{1b}/TXT\n");
    assert_eq!(names(&a), ["b.txt", "c.txt"]);
    keys(&mut a, "\u{1b}");
    assert_eq!(names(&a).len(), 4);
}

#[test]
fn the_filter_is_fuzzy() {
    let mut a = app();
    keys(&mut a, "/btx\n");
    assert_eq!(names(&a), ["b.txt"]);
    keys(&mut a, "\u{1b}/txt c\n");
    assert_eq!(names(&a), ["c.txt"]);
    keys(&mut a, "\u{1b}/txb\n");
    assert!(names(&a).is_empty(), "letters must come in order");
}

#[test]
fn the_filter_lights_the_letters_it_matched() {
    let mut a = app();
    keys(&mut a, "/btx");
    assert_eq!(lit(&a, "b.txt"), ["btx"]);
    keys(&mut a, "\u{1b}");
    assert_eq!(lit(&a, "b.txt"), [""], "no filter, nothing lit");
}

#[test]
fn chords_work_over_text_input_and_ctrl_c_everywhere() {
    let mut a = app();
    keys(&mut a, "/");
    a.update(Msg::Key(Key::Ctrl('t')));
    assert!(matches!(a.overlay, Some(Overlay::Themes { .. })));
    a.update(Msg::Key(Key::Ctrl('c')));
    assert!(a.quit);
}

#[test]
fn the_download_prompt_prefills_the_path_and_takes_every_letter() {
    let mut a = app();
    keys(&mut a, "jw");
    let Some(Overlay::Download { input, targets, .. }) = &a.overlay else { panic!() };
    assert_eq!((input.text.as_str(), targets.len()), ("~/work/a.md", 1));
    keys(&mut a, ".jq?");
    let fx = keys(&mut a, "\n");
    assert!(matches!(&fx[0], Effect::Plan { input, .. } if input == "~/work/a.md.jq?"));
    assert!(a.log.iter().any(|l| l.1 == "aws s3 cp s3://b/a.md '/home/me/work/a.md.jq?'"), "{:?}", a.log);
}

#[test]
fn marks_and_ranges_are_downloaded_together() {
    let mut a = app();
    keys(&mut a, " jvj");
    let picked: Vec<_> = a.selection().into_iter().map(|t| t.key).collect();
    assert_eq!(picked, ["b.txt", "c.txt", "dir/"]);
    keys(&mut a, "w");
    let Some(Overlay::Download { input, .. }) = &a.overlay else { panic!() };
    assert_eq!(input.text, "~/work/");
}

#[test]
fn a_prefix_downloads_into_a_directory_of_its_name() {
    let mut a = sized(&[("download_dir", "/data")], (120, 30), Depth::True);
    keys(&mut a, "w");
    let Some(Overlay::Download { input, .. }) = &a.overlay else { panic!() };
    assert_eq!(input.text, "/data/dir/");
}

fn planned(a: &mut App, conflicts: usize) -> Vec<Effect> {
    let fx = keys(a, "jw\n");
    let Effect::Plan { job, .. } = fx[0] else { panic!() };
    let items = vec![seeek::s3::Item { bucket: "b".into(), key: "a.md".into(), size: 30, path: "/x".into() }];
    let plan = Plan { items, conflicts, bytes: 30, ..Plan::default() };
    a.update(Msg::Planned { job, result: Ok(plan) })
}

#[test]
fn existing_files_ask_and_the_default_is_no() {
    let mut a = app();
    assert!(planned(&mut a, 1).is_empty());
    let fx = keys(&mut a, "\n");
    assert!(matches!(fx[..], [Effect::Forget { .. }]) && a.jobs.is_empty());

    let mut a = app();
    planned(&mut a, 1);
    let fx = keys(&mut a, "jj\n");
    assert!(matches!(fx[..], [Effect::Download { overwrite: true, .. }]));
}

#[test]
fn quitting_during_a_download_asks() {
    let mut a = app();
    assert!(matches!(planned(&mut a, 0)[..], [Effect::Download { .. }]));
    keys(&mut a, "q\n");
    assert!(!a.quit);
    keys(&mut a, "qy");
    assert!(a.quit);
}

#[test]
fn a_conflict_does_not_steal_a_prompt() {
    let mut a = app();
    let fx = keys(&mut a, "jw\n");
    let Effect::Plan { job, .. } = fx[0] else { panic!() };
    keys(&mut a, "/b");
    let item = seeek::s3::Item { bucket: "b".into(), key: "a".into(), size: 1, path: "/x".into() };
    a.update(Msg::Planned { job, result: Ok(Plan { items: vec![item], conflicts: 1, ..Plan::default() }) });
    assert!(a.overlay.is_none() && a.filtering && a.jobs.is_empty());
}

#[test]
fn h_goes_up_one_level() {
    let mut a = app();
    keys(&mut a, "h");
    assert_eq!(a.at.uri(), "s3://b/");
}

#[test]
fn the_parent_column_keeps_the_filter_it_was_left_with() {
    let mut a = app();
    keys(&mut a, "h");
    let fx = keys(&mut a, "r");
    answer(&mut a, fx, &[entry(Kind::Prefix, "a/", 0), entry(Kind::Prefix, "p/", 0)]);
    keys(&mut a, "/p\nl");
    assert_eq!(a.at.uri(), "s3://b/p/");
    let seeek::app::Column { rows, filter, .. } = a.parent_rows().unwrap();
    assert_eq!(filter, "p");
    assert_eq!(rows.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["p/"]);
    assert!(frame(&a).contains("parent /p"));
}

#[test]
fn the_preview_renders_searches_and_lets_go() {
    let mut a = app();
    keys(&mut a, "j\n");
    assert_eq!(a.focus, Focus::Preview);
    assert!(frame(&a).contains("# Title"));
    keys(&mut a, "/find\n");
    assert!(a.pager.matches.len() > 10);
    let at = a.pager.cursor;
    assert_eq!(at, Pos { line: 2, col: 0 });
    keys(&mut a, "n");
    assert!(a.pager.cursor > at);
    keys(&mut a, "\u{1b}");
    assert!(a.pager.matches.is_empty() && a.focus == Focus::Preview);
    keys(&mut a, "\u{1b}");
    assert_eq!(a.focus, Focus::Objects);
}

#[test]
fn the_preview_has_a_cursor_that_selects_and_yanks() {
    let mut a = app();
    keys(&mut a, "j\n");
    keys(&mut a, "jjwve");
    let (text, id) = yanked(&keys(&mut a, "y"));
    assert_eq!(text, "me");
    assert_eq!((a.pager.cursor, a.pager.selection()), (Pos { line: 2, col: 5 }, None));
    assert!(a.flash.is_some() && a.toast.is_none());
    a.update(Msg::FlashDone(id));
    keys(&mut a, "ggVjj");
    assert_eq!(yanked(&keys(&mut a, "y")).0, "# Title\n\nfind me");
    // `h` walks left, and leaves only from the first column.
    keys(&mut a, "lh");
    assert_eq!(a.focus, Focus::Preview);
    keys(&mut a, "vl\u{1b}");
    assert!(a.focus == Focus::Preview && a.pager.selection().is_none());
    keys(&mut a, "0h");
    assert_eq!(a.focus, Focus::Objects);
}

#[test]
fn search_follows_the_typing_and_escape_goes_back() {
    let mut a = app();
    keys(&mut a, "j\n");
    keys(&mut a, "/me");
    assert_eq!(a.pager.cursor, Pos { line: 2, col: 5 });
    keys(&mut a, "\u{1b}");
    assert_eq!(a.pager.cursor, Pos::default());
}

#[test]
fn a_click_places_the_preview_cursor() {
    let mut a = app();
    keys(&mut a, "j");
    let preview = a.areas().preview;
    a.update(Msg::Mouse(Mouse::Click, preview.x + 4, preview.y + 3));
    assert_eq!((a.focus, a.pager.cursor), (Focus::Preview, Pos { line: 2, col: 3 }));
}

#[test]
fn a_narrow_terminal_still_shows_a_preview() {
    let mut a = sized(&[], (40, 12), Depth::True);
    keys(&mut a, "j\n");
    assert!(a.zoom && frame(&a).contains("# Title"));
    keys(&mut a, "h");
    assert!(!a.zoom && frame(&a).contains("a.md"));
}

#[test]
fn results_of_another_connection_are_dropped() {
    let mut a = app();
    let at = a.at.clone();
    let before = names(&a).len();
    let page = Page { entries: vec![entry(Kind::Object, "ghost", 1)], next: None };
    a.update(Msg::Listed { epoch: 99, at, request: 1, result: Ok(page) });
    assert_eq!(names(&a).len(), before);
}

#[test]
fn denied_bucket_listing_names_the_way_out() {
    let (mut a, _) = boot(&[], (120, 30), Depth::True);
    let fx = a.act(Action::Goto);
    assert!(fx.is_empty());
    for _ in 0..20 {
        a.update(Msg::Key(Key::Backspace));
    }
    let fx = a.update(Msg::Key(Key::Enter));
    for e in fx {
        if let Effect::List { epoch, at, request, .. } = e {
            let denied = Failure { code: "AccessDenied".into(), message: "AccessDenied: no".into() };
            a.update(Msg::Listed { epoch, at, request, result: Err(denied) });
        }
    }
    assert!(frame(&a).contains("ctrl-g opens one"), "{}", frame(&a));
}

#[test]
fn the_palette_finds_actions_in_the_users_words() {
    let a = app();
    for (query, action) in [
        ("download", Action::Download),
        ("save to disk", Action::Download),
        ("copy", Action::Yank),
        ("profile", Action::Connections),
        ("theme", Action::Themes),
        ("help", Action::Palette),
    ] {
        assert_eq!(a.palette_rows(query).first().map(|s| s.action), Some(action), "{query}");
    }
    assert_eq!(a.palette_rows("").len(), SPECS.len());
}

#[test]
fn the_palette_lights_the_match_in_the_name_or_the_help() {
    let mut a = app();
    keys(&mut a, "?/downl");
    assert!(lit(&a, "download").iter().any(|l| l == "downl"), "{}", frame(&a));
    keys(&mut a, "\u{1b}\u{1b}?/export");
    assert!(lit(&a, "save, write").iter().any(|l| l == "export"), "{}", frame(&a));
}

#[test]
fn a_disabled_command_keeps_its_help_and_does_nothing() {
    let mut a = app();
    assert!(a.unavailable(Action::Next).is_some());
    keys(&mut a, "?/next match");
    assert!(frame(&a).contains("next match") && !frame(&a).contains("unavailable"), "{}", frame(&a));
    keys(&mut a, "\n");
    assert!(matches!(a.overlay, Some(Overlay::Palette(_))));
}

#[test]
fn the_theme_picker_previews_restores_and_saves() {
    let mut a = app();
    a.act(Action::Themes);
    keys(&mut a, "j");
    assert_eq!(a.theme, 1);
    keys(&mut a, "\u{1b}");
    assert_eq!(a.theme, 0);
}

#[test]
fn the_mouse_selects_opens_and_runs_the_bar() {
    let mut a = app();
    let objects = a.areas().objects;
    a.update(Msg::Mouse(Mouse::Click, objects.x + 3, objects.y + 3));
    assert_eq!(a.cursor, 2);
    a.update(Msg::Mouse(Mouse::Double, objects.x + 3, objects.y + 3));
    assert_eq!(a.focus, Focus::Preview);
    let reading = a.areas().objects;
    a.update(Msg::Mouse(Mouse::Click, reading.x + 3, reading.y + 1));
    let x = frame(&a).lines().last().unwrap().find("download").unwrap();
    a.update(Msg::Mouse(Mouse::Click, x as u16, a.size.1 - 1));
    assert!(matches!(a.overlay, Some(Overlay::Download { .. })));
    a.update(Msg::Mouse(Mouse::Click, 0, 0));
    assert!(a.overlay.is_none());
    let fx = a.update(Msg::Mouse(Mouse::Click, objects.x + 3, objects.y + 3));
    run(&mut a, fx);
    let preview = a.areas().preview;
    a.update(Msg::Mouse(Mouse::Click, preview.x + 12, preview.y));
    let top = frame(&a).lines().nth(1).unwrap().to_owned();
    assert!(a.tab == preview::Tab::Raw, "{top}");
}

#[test]
fn every_overlay_draws_at_every_size() {
    for size in [(1, 1), (3, 2), (24, 6), (40, 10), (80, 24), (200, 60)] {
        for glyphs in ["nerd", "unicode", "ascii"] {
            for depth in [Depth::True, Depth::Indexed, Depth::None] {
                let mut a = sized(&[("glyphs", glyphs)], size, depth);
                for s in SPECS.iter().filter(|s| s.action != Action::ForceQuit && s.action != Action::Quit) {
                    let fx = a.act(s.action);
                    run(&mut a, fx);
                    let shown = frame(&a);
                    assert!(glyphs != "ascii" || shown.is_ascii(), "{shown}");
                    a.update(Msg::Key(Key::Esc));
                    a.update(Msg::Key(Key::Esc));
                }
            }
        }
    }
}

#[test]
fn every_level_shows_the_same_words() {
    let words = |level| {
        let shown = frame(&sized(&[("glyphs", level)], (80, 24), Depth::True));
        shown
            .split_whitespace()
            .filter(|w| w.len() > 2 && w.is_ascii())
            .map(str::to_owned)
            .filter(|w| w.chars().all(char::is_alphanumeric))
            .collect::<Vec<_>>()
    };
    assert_eq!(words("nerd"), words("unicode"));
    assert_eq!(words("nerd"), words("ascii"));
}

#[test]
fn the_main_frame() {
    let shown = frame(&sized(&[("glyphs", "ascii")], (80, 12), Depth::True));
    let want = [
        "+Objects 4-----------------------------++Contents------------------------------+",
        "|>/ dir/                     2026-01-01||loading                               |",
        "| - a.md                30B  2026-01-01||                                      |",
        "| - b.txt               10B  2026-01-01||                                      |",
        "| - c.txt               20B  2026-01-01||                                      |",
    ];
    let got: Vec<_> = shown.lines().skip(1).take(want.len()).collect();
    assert_eq!(got, want);
    assert!(shown.lines().last().unwrap().contains("? commands"));
}

#[test]
fn a_folder_shows_its_contents_without_tabs() {
    let mut a = app();
    assert!(a.preview.is_none());
    keys(&mut a, "]");
    assert!(a.tab == preview::Tab::Preview);
    assert!(!a.bar().iter().any(|(_, _, act)| *act == Action::NextTab));
    keys(&mut a, "j");
    assert!(frame(&a).contains("Preview - Raw - Info"));
    keys(&mut a, "]");
    assert!(a.tab == preview::Tab::Raw);
}

#[test]
fn the_log_opens_on_its_last_command_and_copies_it() {
    let mut a = app();
    a.act(Action::Log);
    assert!(frame(&a).contains("$ aws s3api list-objects-v2"));
    let Some(Overlay::Log { cursor }) = a.overlay else { panic!() };
    let line = a.log[cursor].1.clone();
    assert!(matches!(&keys(&mut a, "y")[..], [Effect::Yank(text), Effect::Flash(_)] if *text == line));
}

fn yanked(fx: &[Effect]) -> (String, u64) {
    let text = fx.iter().find_map(|e| match e {
        Effect::Yank(text) => Some(text.clone()),
        _ => None,
    });
    let id = fx.iter().find_map(|e| match e {
        Effect::Flash(n) => Some(*n),
        _ => None,
    });
    (text.unwrap(), id.unwrap())
}

#[test]
fn a_yank_spends_the_range_returns_to_the_anchor_and_flashes() {
    let mut a = app();
    keys(&mut a, "jvj");
    let (text, id) = yanked(&keys(&mut a, "yy"));
    assert_eq!(text.lines().count(), 2);
    assert!(!text.ends_with('\n'));
    assert_eq!((a.cursor, a.anchor, a.marks.len()), (1, None, 0));
    assert!(a.toast.is_none());
    assert!(a.flash.is_some());
    a.update(Msg::FlashDone(id));
    assert!(a.flash.is_none());
}

fn asked(top: &str, location: Option<&str>) -> (App, Vec<Effect>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.toml");
    let body = "[connections.one]\nendpoint='http://one'\n[connections.two]\nendpoint='http://two'\n";
    std::fs::write(&path, format!("{top}\n{body}")).unwrap();
    start(Boot {
        config: Config::load(&Sources { explicit: Some(path), ..Sources::default() }).unwrap(),
        location: location.map(Location::parse),
        depth: Depth::True,
        size: (120, 30),
        home: None,
        cwd: "/w".into(),
    })
}

#[test]
fn long_connections_line_up_and_cut_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.toml");
    let host = "https://oos.cloudgouv-eu-west-1.outscale.example.com";
    let body = format!(
        "[connections.customer-prod-nomadic]\nendpoint='{host}'\n\
         [connections.prod]\nendpoint='{host}'\naccess='read-write'\n"
    );
    std::fs::write(&path, body).unwrap();
    let (a, _) = start(Boot {
        config: Config::load(&Sources { explicit: Some(path), ..Sources::default() }).unwrap(),
        location: None,
        depth: Depth::True,
        size: (90, 20),
        home: None,
        cwd: "/w".into(),
    });
    let screen = frame(&a);
    let rows: Vec<&str> = screen.lines().filter(|l| l.contains("seeek config")).collect();
    assert_eq!(rows.len(), 2, "{screen}");
    let at = |row: &str| row[..row.find("oos.").unwrap()].chars().count();
    assert_eq!(at(rows[0]), at(rows[1]), "{screen}");
    assert!(rows[1].contains("… read-write"), "{screen}");
}

#[test]
fn an_open_choice_of_connection_is_asked_before_anything_is_contacted() {
    let (mut a, fx) = asked("", Some("b/p/"));
    assert!(matches!(fx[..], [Effect::Profiles { .. }]), "{fx:?}");
    assert!(frame(&a).contains("two                      two"));
    let fx = a.update(Msg::Key(Key::Down));
    assert!(fx.is_empty());
    let fx = a.update(Msg::Key(Key::Enter));
    assert!(matches!(&fx[0], Effect::Connect { conn, .. } if conn.endpoint == "http://two"));
    eprintln!("{:?} {:?} {:?} {}", names(&a), a.focus, a.filter.text, a.filtering);
    assert_eq!(a.at.uri(), "s3://b/p/");
    a.act(Action::Connections);
    a.update(Msg::Key(Key::Esc));
    assert!(!a.quit);

    let (mut a, _) = asked("", None);
    assert!(a.update(Msg::Key(Key::Esc)).is_empty() && a.quit);
}

#[test]
fn a_decided_connection_is_not_asked_for() {
    for top in ["connection='one'", "profile='p'", "endpoint='http://x'"] {
        let (a, fx) = asked(top, None);
        assert!(!a.choosing && matches!(fx[0], Effect::Connect { .. }), "{top}");
    }
}

#[test]
fn diagnostics_come_before_the_question() {
    let (mut a, _) = asked("nope=1", None);
    assert!(matches!(a.overlay, Some(Overlay::Diagnostics { .. })));
    a.update(Msg::Key(Key::Esc));
    assert!(!a.quit && matches!(a.overlay, Some(Overlay::Connections(_))));
}

#[test]
fn a_profile_behind_a_connection_is_not_offered_bare() {
    let (mut a, _) = asked("[connections.three]\nprofile='shared'", None);
    let names = vec!["other".into(), "shared".into()];
    a.update(Msg::Profiles { epoch: 1, names });
    let shown = frame(&a);
    assert!(shown.contains("other") && !shown.contains("shared"), "{shown}");
}

#[test]
fn a_failure_says_who_was_asked_and_where() {
    let (mut a, fx) = asked("connection='one'", None);
    for e in fx {
        if let Effect::List { epoch, at, request, .. } = e {
            let e = Failure { code: "InvalidAccessKeyId".into(), message: "no".into() };
            a.update(Msg::Listed { epoch, at, request, result: Err(e) });
        }
    }
    assert!(frame(&a).contains("Asked as one at one."), "{}", frame(&a));
}

fn binary(a: &mut App) {
    let fx = keys_raw(a, Key::Char('j'));
    let Some(Effect::Hover(n)) = fx.into_iter().find(|e| matches!(e, Effect::Hover(_))) else { panic!() };
    let fx = a.update(Msg::HoverDue(n));
    let Some(Effect::Preview { epoch, request, entry, width, .. }) =
        fx.into_iter().find(|e| matches!(e, Effect::Preview { .. }))
    else {
        panic!()
    };
    let head = Arc::new(Head {
        bytes: vec![0, 1, 2],
        total: 3,
        content_type: String::new(),
        encoding: String::new(),
        metadata: vec![],
        ..Head::default()
    });
    let doc = preview::build(&entry, "s3://b/k", &head, width);
    a.update(Msg::Previewed { epoch, request, result: Ok((head, doc)) });
}

fn keys_raw(a: &mut App, key: Key) -> Vec<Effect> {
    a.update(Msg::Key(key))
}

#[test]
fn only_text_is_entered() {
    let mut a = app();
    binary(&mut a);
    for key in [Key::Char('l'), Key::Enter, Key::Char('z')] {
        keys_raw(&mut a, key);
        assert!(a.focus == Focus::Objects && !a.zoom, "{key:?}");
    }
    for key in [Key::Tab, Key::BackTab, Key::Char('1'), Key::Char('2')] {
        assert!(keys_raw(&mut a, key).is_empty() && a.focus == Focus::Objects);
    }
}

#[test]
fn an_object_that_turns_out_binary_gives_the_focus_back() {
    let mut a = app();
    let fx = keys_raw(&mut a, Key::Char('j'));
    keys_raw(&mut a, Key::Enter);
    assert_eq!(a.focus, Focus::Preview);
    let Effect::Hover(n) = fx[0] else { panic!() };
    for e in a.update(Msg::HoverDue(n)) {
        if let Effect::Preview { epoch, request, .. } = e {
            let gone = Failure { code: "NoSuchKey".into(), message: "gone".into() };
            a.update(Msg::Previewed { epoch, request, result: Err(gone) });
        }
    }
    assert_eq!(a.focus, Focus::Objects);
}

#[test]
fn pickers_open_for_choosing_and_search_on_slash() {
    let at = |a: &App| match &a.overlay {
        Some(Overlay::Connections(p)) => (p.cursor, p.searching, p.search.text.clone()),
        other => panic!("{other:?}"),
    };
    let (mut a, _) = asked("", None);
    keys(&mut a, "j");
    assert_eq!(at(&a), (1, false, String::new()));
    keys(&mut a, "gG/");
    assert!(at(&a).1 && frame(&a).contains("/ "));
    keys(&mut a, "two");
    assert_eq!(at(&a), (0, true, "two".into()));
    assert!(!frame(&a).contains("http") && frame(&a).contains("/two"));
    keys(&mut a, "\u{1b}");
    assert_eq!(at(&a), (0, false, String::new()));
    let fx = keys(&mut a, "/two\n");
    assert!(matches!(&fx[0], Effect::Connect { conn, .. } if conn.name == "two"));

    let (mut a, _) = asked("", None);
    keys(&mut a, "/zzz\n");
    assert!(frame(&a).contains("No match.") && !a.quit);
    keys(&mut a, "\u{1b}q");
    assert!(a.quit);

    let mut a = app();
    keys(&mut a, "?/theme\n");
    assert!(matches!(a.overlay, Some(Overlay::Themes { .. })));
}

#[test]
fn the_connection_dialog_has_a_button_that_connects() {
    let (mut a, _) = asked("", None);
    let shown = frame(&a);
    assert!(
        shown.contains("⏎ Connect") && shown.contains(" Connection ") && !shown.contains("esc quits"),
        "{shown}"
    );
    let overlay = a.overlay.clone().unwrap();
    let button = a.buttons(&overlay, a.dialog_area(&overlay))[0].area;
    let fx = a.update(Msg::Mouse(Mouse::Click, button.x + 1, button.y));
    assert!(matches!(fx[0], Effect::Connect { .. }));
}

#[test]
fn a_dialog_sits_on_the_themes_background() {
    let (a, _) = asked("", None);
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    terminal.draw(|f| seeek::ui::draw(&a, f)).unwrap();
    let buffer = terminal.backend().buffer();
    let area = a.dialog_area(a.overlay.as_ref().unwrap());
    assert_eq!(buffer[(area.x, area.y)].bg, buffer[(0, 0)].bg);
    assert_eq!(buffer[(area.x + 5, area.bottom() - 2)].bg, buffer[(0, 0)].bg);
}

#[test]
fn clicking_a_choice_answers_the_row_under_the_pointer() {
    let mut a = app();
    planned(&mut a, 1);
    let area = a.dialog_area(a.overlay.as_ref().unwrap());
    let y = (area.y..area.bottom())
        .find(|y| frame(&a).lines().nth(usize::from(*y)).unwrap().contains("overwrite"))
        .unwrap();
    let fx = a.update(Msg::Mouse(Mouse::Click, area.x + 3, y));
    assert!(matches!(fx[..], [Effect::Download { overwrite: true, .. }]));
}

#[test]
fn stepping_right_slides_the_columns_into_place() {
    let mut a = app();
    let end = a.areas();
    keys(&mut a, "l");
    assert_eq!(a.at.uri(), "s3://b/dir/");
    assert!(a.sliding());
    assert_eq!(a.drawn().parent.x, end.objects.x);
    assert_eq!(a.drawn().objects.x, end.preview.x);
    frame(&a);
    let mut frames = 0;
    while a.sliding() {
        a.update(Msg::Frame);
        assert!(a.drawn().objects.right() <= a.size.0);
        frames += 1;
    }
    assert_eq!(frames, 13);
    assert_eq!(a.drawn().objects, end.objects);
}

#[test]
fn the_focused_preview_takes_two_columns_and_the_list_the_parents() {
    let mut a = app();
    let browse = a.areas();
    keys(&mut a, "j\n");
    let read = a.areas();
    assert_eq!((read.parent.width, read.objects), (0, browse.parent));
    assert_eq!((read.preview.x, read.preview.right()), (browse.objects.x, browse.preview.right()));
    assert!(a.sliding() && a.drawn().objects == browse.objects);
    while a.sliding() {
        a.update(Msg::Frame);
    }
    let shown = frame(&a);
    assert!(shown.contains("a.md") && shown.contains("# Title"), "{shown}");
    keys(&mut a, "\u{1b}");
    assert_eq!(a.areas().objects, browse.objects);
}

#[test]
fn stepping_left_slides_back_and_zero_is_instant() {
    let mut a = app();
    let end = a.areas();
    keys(&mut a, "h");
    assert_eq!(a.drawn().objects.x, end.parent.x);
    assert_eq!(a.drawn().preview.x, end.objects.x);
    let mut a = sized(&[("transition", "0")], (120, 30), Depth::True);
    keys(&mut a, "lh");
    assert!(!a.sliding());
}

#[test]
fn delete_on_a_read_only_connection_explains_and_does_nothing() {
    let mut a = app();
    assert!(frame(&a).lines().next().unwrap().ends_with("read-only "));
    let fx = keys(&mut a, "jd");
    assert!(fx.is_empty() && matches!(a.overlay, Some(Overlay::ReadOnly)));
    assert!(frame(&a).contains("nothing was deleted"));
    keys(&mut a, "\n");
    assert!(a.overlay.is_none());
    keys(&mut a, "?/delete\n");
    assert!(matches!(a.overlay, Some(Overlay::ReadOnly)));
}

#[test]
fn delete_asks_with_the_count_and_the_default_is_no() {
    let mut a = sized(&[("access", "read-write")], (120, 30), Depth::True);
    assert!(frame(&a).lines().next().unwrap().ends_with("read-write "));
    let removal = Removal { bucket: "b".into(), keys: vec!["a.md".into()], bytes: 30 };
    let fx = keys(&mut a, "jd");
    let [Effect::Survey { job, ref targets, .. }] = fx[..] else { panic!("{fx:?}") };
    assert_eq!(targets[0].key, "a.md");
    assert!(keys(&mut a, "y").is_empty(), "nothing to confirm while counting");
    a.update(Msg::Surveyed { job, result: Ok(removal.clone()) });
    assert!(frame(&a).contains("y deletes 1 object (30B) for good"), "{}", frame(&a));
    let fx = keys(&mut a, "\n");
    assert!(matches!(fx[..], [Effect::Forget { .. }]) && a.overlay.is_none());

    let fx = keys(&mut a, "d");
    let Effect::Survey { job, .. } = fx[0] else { panic!() };
    a.update(Msg::Surveyed { job, result: Ok(removal.clone()) });
    let fx = keys(&mut a, "y");
    assert!(matches!(&fx[..], [Effect::Delete { removal: r, .. }] if *r == removal), "{fx:?}");
    assert!(a.log.last().unwrap().1.contains("aws s3 rm s3://b/a.md"));
    assert!(frame(&a).contains("deleting 0/1 objects"));
    a.update(Msg::Removed { job, deleted: 1, errors: vec![] });
    let fx = a.update(Msg::RemoveDone { job, result: Ok(()) });
    assert_eq!(a.toast.as_ref().unwrap().text, "deleted 1 object");
    assert!(a.deleting.is_none());
    assert!(fx.iter().any(|e| matches!(e, Effect::List { at, .. } if *at == a.at)), "{fx:?}");
}

#[test]
fn an_empty_survey_closes_the_question() {
    let mut a = sized(&[("access", "read-write")], (120, 30), Depth::True);
    let fx = keys(&mut a, "d");
    let Effect::Survey { job, .. } = fx[0] else { panic!() };
    a.update(Msg::Surveyed { job, result: Ok(Removal::default()) });
    assert!(a.overlay.is_none());
    assert_eq!(a.toast.as_ref().unwrap().text, "nothing to delete");
}

#[test]
fn the_copy_menu_takes_a_line_per_entry_that_has_the_field() {
    let mut a = app();
    let at = a.at.clone();
    for e in &mut a.listings.get_mut(&at).unwrap().entries {
        e.etag = format!("\"{}-tag\"", e.key);
    }
    keys(&mut a, "y");
    assert!(matches!(a.overlay, Some(Overlay::Copy { .. })));
    let shown = frame(&a);
    assert!(shown.contains("ARN") && shown.contains("arn:aws:s3:::b/dir/"), "{shown}");
    keys(&mut a, "e");
    assert!(matches!(a.overlay, Some(Overlay::Copy { .. })), "a prefix has no ETag");
    keys(&mut a, "\u{1b}Vj");
    let (text, _) = yanked(&keys(&mut a, "ye"));
    assert_eq!(text, "a.md-tag");
    assert!(a.toast.as_ref().unwrap().text.contains("1 without one"));
    keys(&mut a, "kVj");
    let (text, _) = yanked(&keys(&mut a, "ya"));
    assert_eq!(text, "arn:aws:s3:::b/dir/\narn:aws:s3:::b/a.md");
    assert!(a.overlay.is_none() && a.anchor.is_none());
}

#[test]
fn version_ids_are_read_for_the_selected_objects() {
    let mut a = app();
    keys(&mut a, "Vjj");
    let fx = keys(&mut a, "yv");
    let Some(Effect::Versions { targets, .. }) = fx.iter().find(|e| matches!(e, Effect::Versions { .. }))
    else {
        panic!("{fx:?}")
    };
    let keys: Vec<_> = targets.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(keys, ["a.md", "b.txt"]);
    let fx = a.update(Msg::Versions(Ok(vec!["v1".into(), "null".into()])));
    assert!(matches!(&fx[..], [Effect::Yank(text)] if text == "v1\nnull"));
}

#[test]
fn presigned_urls_are_signed_for_the_chosen_time_and_warn_when_cut() {
    let mut a = sized(&[("presign_ttl", "12h")], (120, 30), Depth::True);
    keys(&mut a, "Vjj");
    keys(&mut a, "y");
    assert!(frame(&a).contains("valid ‹ 12h ›"), "{}", frame(&a));
    let fx = keys(&mut a, "lls");
    let Some(Effect::Presign { targets, secs, .. }) = fx.iter().find(|e| matches!(e, Effect::Presign { .. }))
    else {
        panic!("{fx:?}")
    };
    assert_eq!(*secs, 604_800, "stops at a week");
    assert_eq!(targets.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), ["a.md", "b.txt"]);

    let urls = vec!["https://a".into(), "https://b".into()];
    let fx = a.update(Msg::Presigned(Ok(Presigned { urls: urls.clone(), cut: None })));
    assert!(matches!(&fx[..], [Effect::Yank(text)] if *text == "https://a\nhttps://b"));
    assert_eq!(a.toast.as_ref().unwrap().text, "copied 2 presigned URLs, valid 7d");
    a.update(Msg::Presigned(Ok(Presigned { urls, cut: Some(1500) })));
    let toast = a.toast.as_ref().unwrap();
    assert_eq!(toast.text, "copied 2 presigned URLs, valid 25m only: the credentials expire then");
    assert_eq!(toast.tone, Tone::Warning);

    keys(&mut a, "yhhhhh");
    assert_eq!(a.ttl().0, "15m");
}

#[test]
fn prefixes_and_anonymous_connections_get_no_presigned_url() {
    let mut a = app();
    let fx = keys(&mut a, "ys");
    assert!(!fx.iter().any(|e| matches!(e, Effect::Presign { .. })));
    assert!(matches!(a.overlay, Some(Overlay::Copy { .. })), "a prefix has none");

    let mut a = sized(&[("anonymous", "true")], (120, 30), Depth::True);
    keys(&mut a, "y");
    assert!(frame(&a).contains("an anonymous connection cannot sign"));
    let fx = keys(&mut a, "s");
    assert!(!fx.iter().any(|e| matches!(e, Effect::Presign { .. })));
}

fn go_to(a: &mut App, uri: &str, entries: &[Entry]) {
    a.act(Action::Goto);
    for _ in 0..40 {
        a.update(Msg::Key(Key::Backspace));
    }
    for c in uri.chars() {
        a.update(Msg::Key(Key::Char(c)));
    }
    let fx = a.update(Msg::Key(Key::Enter));
    let fx = answer(a, fx, entries);
    run(a, fx);
}

#[test]
fn bookmarks_flip_between_files_in_two_folders() {
    let p = [entry(Kind::Object, "p/a.csv", 1), entry(Kind::Object, "p/b.csv", 1)];
    let q = [entry(Kind::Object, "q/a.csv", 1), entry(Kind::Object, "q/b.csv", 1)];
    let (mut a, fx) = boot(&[], (120, 30), Depth::True);
    let fx = answer(&mut a, fx, &p);
    run(&mut a, fx);
    keys(&mut a, "jm");
    go_to(&mut a, "s3://b/q/", &q);
    keys(&mut a, "m");
    assert!(frame(&a).contains("bookmark 2/2: s3://b/q/a.csv"), "{}", frame(&a));
    keys(&mut a, "/b\n");
    assert_eq!(names(&a), ["q/b.csv"]);

    let at = |a: &App| (a.at.uri(), a.entry().unwrap().key.clone());
    // Off a bookmark, back to the last one reached; the filter would hide it.
    a.update(Msg::Key(Key::Ctrl('o')));
    assert_eq!(at(&a), ("s3://b/q/".into(), "q/a.csv".into()));
    assert_eq!(a.filter.text, "");
    a.update(Msg::Key(Key::Ctrl('o')));
    assert_eq!(at(&a), ("s3://b/p/".into(), "p/b.csv".into()));
    keys(&mut a, "\t");
    assert_eq!(at(&a), ("s3://b/q/".into(), "q/a.csv".into()));
    keys(&mut a, "\t");
    assert_eq!(at(&a), ("s3://b/p/".into(), "p/b.csv".into()));

    keys(&mut a, "m\t");
    assert_eq!(at(&a), ("s3://b/q/".into(), "q/a.csv".into()));
    keys(&mut a, "m");
    a.update(Msg::Key(Key::Ctrl('o')));
    assert!(frame(&a).contains("no bookmarks"), "{}", frame(&a));
}

#[test]
fn a_bookmark_has_its_own_icon() {
    let mut a = sized(&[("glyphs", "ascii")], (120, 30), Depth::True);
    keys(&mut a, "m");
    let row = frame(&a).lines().find(|l| l.contains("dir/")).unwrap().to_owned();
    assert!(row.contains("* dir/"), "{row}");
}

fn stage(a: &App) -> Option<&Stage> {
    match &a.overlay {
        Some(Overlay::Edit(e)) => Some(&e.stage),
        _ => None,
    }
}

/// Opens the row below the first and answers up to the editor's exit.
fn edited(a: &mut App, changed: bool) -> u64 {
    let fx = keys(a, "je");
    let [Effect::Fetch { job, ref key, ref name, .. }] = fx[..] else { panic!("{fx:?}") };
    assert_eq!((key.as_str(), name.as_str()), ("a.md", "a.md"));
    let opened = Opened { path: "/tmp/seeek-x/a.md".into(), etag: "\"e\"".into() };
    let fx = a.update(Msg::Fetched { job, result: Ok(opened) });
    assert!(matches!(fx[..], [Effect::Edit { .. }]), "{fx:?}");
    let result = Ok(Edited { changed, bytes: 3, failed: None });
    let fx = a.update(Msg::Edited { job, result });
    if !changed {
        assert!(matches!(fx[..], [Effect::Release { keep: false, .. }]), "{fx:?}");
    }
    job
}

#[test]
fn an_object_opens_in_the_editor_and_an_unchanged_one_closes_quietly() {
    let mut a = app();
    edited(&mut a, false);
    assert!(a.overlay.is_none());
    assert_eq!(a.toast.as_ref().unwrap().text, "a.md closed unchanged");
}

#[test]
fn a_large_object_asks_first_and_the_download_can_be_cancelled() {
    let mut a = sized(&[("edit_ask_bytes", "20")], (120, 30), Depth::True);
    assert!(keys(&mut a, "je").is_empty());
    assert_eq!(stage(&a), Some(&Stage::Ask));
    assert!(frame(&a).contains("y downloads 30B to open it"), "{}", frame(&a));
    keys(&mut a, "n");
    assert!(a.overlay.is_none());
    assert!(matches!(keys(&mut a, "ey")[..], [Effect::Fetch { .. }]));
    let Some(Overlay::Edit(e)) = &a.overlay else { panic!() };
    a.update(Msg::Progress { job: e.job, bytes: 15 });
    assert!(frame(&a).contains("downloading 15B of 30B 50%"), "{}", frame(&a));
    assert!(matches!(keys(&mut a, "\u{1b}")[..], [Effect::Release { keep: false, .. }]));
    assert!(a.overlay.is_none());
}

#[test]
fn a_change_on_a_read_only_connection_is_kept_locally() {
    let mut a = app();
    edited(&mut a, true);
    assert!(matches!(stage(&a), Some(Stage::Changed { .. })));
    assert!(frame(&a).contains("the connection is read-only: nothing uploaded"), "{}", frame(&a));
    assert!(keys(&mut a, "y").is_empty());
    assert!(matches!(keys(&mut a, "\n")[..], [Effect::Release { keep: true, .. }]));
    assert!(a.toast.as_ref().unwrap().text.contains("/tmp/seeek-x/a.md"));
}

#[test]
fn a_change_is_uploaded_on_y_where_the_connection_allows() {
    let mut a = sized(&[("access", "read-write")], (120, 30), Depth::True);
    let job = edited(&mut a, true);
    assert!(frame(&a).contains("y uploads your version (3B) over it"), "{}", frame(&a));
    let fx = keys(&mut a, "y");
    let [Effect::Upload { ref key, ref etag, .. }] = fx[..] else { panic!("{fx:?}") };
    assert_eq!((key.as_str(), etag.as_str()), ("a.md", "\"e\""));
    assert!(matches!(stage(&a), Some(Stage::Uploading { .. })));
    let fx = a.update(Msg::Uploaded { job, result: Ok(()) });
    assert!(matches!(fx.first(), Some(Effect::Release { keep: false, .. })), "{fx:?}");
    assert_eq!(a.toast.as_ref().unwrap().text, "uploaded a.md (3B)");
}

#[test]
fn the_editor_opens_one_text_object() {
    let mut a = app();
    keys(&mut a, "e");
    assert_eq!(a.toast.as_ref().unwrap().text, "only objects open in the editor");
    keys(&mut a, "j jke");
    assert!(a.overlay.is_none());
    assert_eq!(a.toast.as_ref().unwrap().text, "the editor opens one object: esc clears the selection");
}

#[test]
fn in_the_preview_e_moves_and_ctrl_e_edits() {
    let mut a = app();
    keys(&mut a, "j\n");
    assert!(keys(&mut a, "e").is_empty() && a.overlay.is_none());
    let fx = a.update(Msg::Key(Key::Ctrl('e')));
    assert!(matches!(fx[..], [Effect::Fetch { .. }]), "{fx:?}");
    keys(&mut a, "\u{1b}");
    keys(&mut a, "w");
    assert!(a.overlay.is_none(), "w moves by word in the preview");
}
