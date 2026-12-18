//! Against the mock server of `mise run s3:up`.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers")]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use seeek::app::{App, Boot, Cut, Effect, Msg, Overlay, Scan, Stage, start};
use seeek::config::{Config, Connection, Sources};
use seeek::keys::Key;
use seeek::location::Location;
use seeek::run::Runtime;
use seeek::s3::{Kind, Removal, Store, Target};
use seeek::stats::Stats;
use seeek::theme::Depth;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn config(extra: &[(&str, &str)]) -> Config {
    let mut flags = BTreeMap::new();
    for (k, v) in [
        ("endpoint", "http://127.0.0.1:5055"),
        ("region", "us-east-1"),
        ("access_key_id", "fixture"),
        ("secret_access_key", "fixture"),
    ]
    .iter()
    .chain(extra)
    {
        flags.insert((*k).to_owned(), (*v).to_owned());
    }
    Config::load(&Sources { flags, ..Sources::default() }).unwrap()
}

fn connection() -> Connection {
    config(&[]).connection()
}

fn store() -> Arc<Store> {
    Store::new(connection(), None)
}

fn target(kind: Kind, key: &str) -> Target {
    Target { kind, bucket: "docs".into(), key: key.into(), size: 0 }
}

#[tokio::test]
async fn lists_buckets_prefixes_and_pages() {
    let s = store();
    let root = s.list(&Location::default(), None).await.unwrap();
    let mut names: Vec<_> = root.entries.iter().map(|e| e.key.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["bulk", "docs", "empty", "vault", "versions"]);

    let reports = s.list(&Location::parse("docs/reports"), None).await.unwrap();
    let names: Vec<_> = reports.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["2025/", "2026/"], "the marker object is not an entry");

    let (mut token, mut total) = (None, 0);
    loop {
        let page = s.list(&Location::parse("bulk"), token).await.unwrap();
        total += page.entries.len();
        token = page.next;
        if token.is_none() {
            break;
        }
    }
    assert_eq!(total, 2500);
}

#[tokio::test]
async fn copies_the_current_version_id_and_null_where_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("versions", dir.path());
    s.until(|a| a.visible.len() == 1).await;
    s.keys("yv");
    // Answered by hand: the runtime would put it on this machine's clipboard.
    let ids = loop {
        match tokio::time::timeout(Duration::from_secs(20), s.rx.recv()).await.unwrap().unwrap() {
            Msg::Versions(result) => break result.unwrap(),
            msg => {
                let fx = s.app.update(msg);
                s.apply(fx);
            }
        }
    };
    let current = writer().head_object().bucket("versions").key("kept.txt").send().await.unwrap();
    assert_eq!(ids, [current.version_id().unwrap()]);
    assert_eq!(store().version("docs", "readme.md").await.unwrap(), "null");
}

#[tokio::test]
async fn a_presigned_url_reads_the_object_without_credentials() {
    let signed =
        store().presign(&[target(Kind::Object, "readme.md")], Duration::from_secs(900)).await.unwrap();
    assert_eq!(signed.cut, None, "static keys do not expire");
    let [url] = &signed.urls[..] else { panic!("{signed:?}") };
    assert!(url.contains("X-Amz-Expires=900"), "{url}");
    let path = url.strip_prefix("http://127.0.0.1:5055").unwrap();
    let mut stream = tokio::net::TcpStream::connect("127.0.0.1:5055").await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:5055\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200") && response.contains("# Seek"), "{response}");
}

#[tokio::test]
async fn measures_every_page_below_a_target() {
    let bucket = Target { bucket: "bulk".into(), ..target(Kind::Bucket, "") };
    let (mut stats, mut pages) = (Stats::default(), 0);
    store().measure(&[bucket, target(Kind::Prefix, "reports/")], &mut stats, |_| pages += 1).await.unwrap();
    assert_eq!(stats.total.objects, 2503, "the marker object is not counted");
    assert!(pages >= 4);
}

#[tokio::test]
async fn info_reaches_the_dialog() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("bulk", dir.path());
    s.until(|a| !a.visible.is_empty()).await;
    s.keys("I");
    s.until(|a| matches!(&a.overlay, Some(Overlay::Info(i)) if matches!(i.scan, Scan::Done))).await;
    let Some(Overlay::Info(info)) = &s.app.overlay else { panic!() };
    assert_eq!(info.stats.total.objects, 2500);
}

#[tokio::test]
async fn find_lists_every_folder_and_object_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("docs/", dir.path());
    s.until(|a| !a.visible.is_empty()).await;
    s.keys("F");
    s.until(|a| a.find.as_ref().is_some_and(|f| !f.running())).await;
    let find = s.app.find.as_ref().unwrap();
    assert!(find.gap().is_none());
    let names: Vec<_> = find.listing.entries.iter().map(|e| e.name.as_str()).collect();
    for want in ["reports/", "reports/2026/", "reports/2026/january.txt", "odd/日本語.txt", "readme.md"] {
        assert_eq!(names.iter().filter(|n| **n == want).count(), 1, "{want}: {names:?}");
    }
    s.keys("2026 jan");
    let shown: Vec<_> =
        s.app.visible.iter().map(|i| s.app.listing().unwrap().entries[*i].name.as_str()).collect();
    assert_eq!(shown, ["reports/2026/january.txt"]);
}

#[tokio::test]
async fn find_stops_at_its_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::with(&[("find_limit", "1000")], "bulk", dir.path());
    s.until(|a| !a.visible.is_empty()).await;
    s.keys("F");
    s.until(|a| a.find.as_ref().is_some_and(|f| !f.running())).await;
    let find = s.app.find.as_ref().unwrap();
    assert_eq!((find.listing.entries.len(), find.cut), (1000, Some(Cut::Limit(1000))));
}

#[tokio::test]
async fn a_preview_reads_only_the_head() {
    let s = store();
    let head = s.head("docs", "large.bin", 20 << 20, 4096).await.unwrap();
    assert_eq!((head.bytes.len(), head.total), (4096, 20 << 20));
    assert_eq!(head.metadata, [("owner".to_owned(), "fixture".to_owned())]);
    assert!(s.head("docs", "empty.txt", 0, 4096).await.unwrap().bytes.is_empty());
    assert_eq!(s.head("docs", "nope", 1, 10).await.unwrap_err().code, "NoSuchKey");
}

#[tokio::test]
async fn a_preview_carries_the_object_settings() {
    let s = store();
    let tagged = s.head("vault", "tagged.txt", 7, 4096).await.unwrap();
    assert_eq!(tagged.bytes, b"tagged\n");
    let tags = [("env".to_owned(), "prod".to_owned()), ("team".to_owned(), "data".to_owned())];
    assert_eq!(tagged.tags, tags);
    assert_eq!((tagged.encryption.as_str(), tagged.bucket_key), ("aws:kms", true));
    assert!(tagged.kms_key.ends_with("key/fixture"));

    let locked = s.head("vault", "locked.txt", 7, 4096).await.unwrap();
    assert_eq!((locked.lock.as_str(), locked.legal_hold.as_str()), ("GOVERNANCE", "ON"));
    assert_eq!(locked.retain_until, Some(4_070_908_800));

    let cold = s.head("vault", "cold.txt", 5, 4096).await.unwrap();
    assert!(cold.archived && cold.bytes.is_empty() && cold.restore.is_empty());
    assert!(cold.tags_failed.is_none());
    assert_eq!((cold.class.as_str(), cold.total), ("GLACIER", 5));

    let thawed = s.head("vault", "thawed.txt", 7, 4096).await.unwrap();
    assert!(!thawed.archived && thawed.restore.contains("ongoing-request=\"false\""));
}

#[tokio::test]
async fn bucket_settings_read_each_on_its_own() {
    let s = store();
    let vault = s.bucket("vault").await;
    let rows: Vec<String> = vault.rows.iter().map(|(k, v)| format!("{k:<14} {v}")).collect();
    let key = "arn:aws:kms:us-east-1:123456789012:key/fixture";
    assert_eq!(
        rows,
        [
            "region         us-east-1".to_owned(),
            "versioning     enabled".into(),
            "encryption     aws:kms, bucket key".into(),
            format!("kms key        {key}"),
            "object lock    on, GOVERNANCE for 30 days by default".into(),
            "public access  block public ACLs: on".into(),
            "               ignore public ACLs: on".into(),
            "               block public policy: off".into(),
            "               restrict public buckets: off".into(),
            "policy         2 statements".into(),
            "lifecycle      archive logs (enabled, prefix logs/)".into(),
            "                 to GLACIER after 30 days".into(),
            "                 expires after 365 days".into(),
            "               tidy (disabled)".into(),
            "                 old versions expire after 90 days".into(),
            "                 aborts uploads after 7 days".into(),
        ]
    );
    assert_eq!(vault.policy.first().map(String::as_str), Some("{"));
    assert!(vault.policy.iter().any(|l| l.contains(r#""Sid": "PublicRead""#)));

    let docs = s.bucket("docs").await;
    let values: Vec<&str> = docs.rows.iter().map(|(_, v)| v.as_str()).collect();
    assert_eq!(values, ["us-east-1", "never enabled", "none", "none", "none", "none", "none"]);
    assert!(docs.policy.is_empty());
}

#[tokio::test]
async fn info_on_a_bucket_shows_its_settings_and_policy() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("", dir.path());
    s.until(|a| a.visible.len() == 5).await;
    s.keys("Gki");
    s.until(|a| matches!(&a.overlay, Some(Overlay::Info(i)) if !i.reading)).await;
    let Some(Overlay::Info(info)) = &s.app.overlay else { panic!() };
    assert_eq!(info.rows()[0], ("region".into(), "us-east-1".into()));
    s.keys("p");
    let Some(Overlay::Info(info)) = &s.app.overlay else { panic!() };
    assert!(info.policy && info.rows()[0].1 == "{");
    s.keys("q");
    let Some(Overlay::Info(info)) = &s.app.overlay else { panic!() };
    assert!(!info.policy, "q leaves the policy, not the dialog");
    s.keys("\n");
    assert!(s.app.overlay.is_none());
}

#[tokio::test]
async fn an_unreachable_endpoint_is_an_error() {
    let mut conn = connection();
    conn.endpoint = "http://127.0.0.1:1".into();
    conn.max_attempts = 1;
    let e = Store::new(conn, None).list(&Location::default(), None).await.unwrap_err();
    assert!(e.message.to_lowercase().contains("refused"), "{}", e.message);
}

#[tokio::test]
async fn a_prefix_cannot_write_outside_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a/b/evil/");
    let plan =
        store().plan(&[target(Kind::Prefix, "evil/")], dest.to_str().unwrap(), dir.path()).await.unwrap();
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].path, dest.join("fine.txt"));
    assert_eq!(plan.rejected, ["evil/../../escape.txt", "evil//double.txt"]);
}

#[tokio::test]
async fn a_lone_object_goes_to_the_path_or_into_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let t = [target(Kind::Object, "reports/2026/january.txt")];
    for (input, want) in [("x.txt", "x.txt"), ("new/", "new/january.txt"), (".", "./january.txt")] {
        let plan = store().plan(&t, input, dir.path()).await.unwrap();
        assert_eq!(plan.items[0].path, dir.path().join(want));
    }
}

#[tokio::test]
async fn existing_files_are_kept_unless_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let s = store();
    let path = dir.path().join("j.txt");
    std::fs::write(&path, "mine").unwrap();
    let t = [target(Kind::Object, "reports/2026/january.txt")];
    let plan = s.plan(&t, "j.txt", dir.path()).await.unwrap();
    assert_eq!(plan.conflicts, 1);
    assert!(!s.download(&plan.items[0], false, "1", |_| {}).await.unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    assert!(s.download(&plan.items[0], true, "1", |_| {}).await.unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "january\n");
}

#[tokio::test]
async fn an_aborted_download_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = store();
    let plan = s.plan(&[target(Kind::Object, "large.bin")], "big", dir.path()).await.unwrap();
    let (tx, mut rx) = unbounded_channel();
    let task = tokio::spawn(async move {
        s.download(&plan.items[0], false, "1", |n| {
            let _ = tx.send(n);
        })
        .await
    });
    rx.recv().await.unwrap();
    task.abort();
    let _ = task.await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The whole application, without a terminal.
struct Session {
    app: App,
    runtime: Runtime,
    rx: UnboundedReceiver<Msg>,
}

impl Session {
    fn new(at: &str, cwd: &std::path::Path) -> Self {
        Self::with(&[], at, cwd)
    }

    fn with(extra: &[(&str, &str)], at: &str, cwd: &std::path::Path) -> Self {
        let (tx, rx) = unbounded_channel();
        let (app, fx) = start(Boot {
            config: config(extra),
            location: Some(Location::parse(at)),
            depth: Depth::True,
            size: (120, 30),
            home: None,
            cwd: cwd.to_str().unwrap().into(),
        });
        let runtime = Runtime::new(tx, None, cwd.into());
        let mut session = Self { app, runtime, rx };
        session.apply(fx);
        session
    }

    /// Runs the editor where the terminal would.
    fn apply(&mut self, fx: Vec<Effect>) {
        fx.into_iter().for_each(|e| self.runtime.run(e));
        while let Some((job, editor)) = self.runtime.take_editor() {
            let fx = self.app.update(self.runtime.edit(job, &editor));
            fx.into_iter().for_each(|e| self.runtime.run(e));
        }
    }

    fn keys(&mut self, keys: &str) {
        for c in keys.chars() {
            let key = match c {
                '\n' => Key::Enter,
                '\u{15}' => Key::Ctrl('u'),
                c => Key::Char(c),
            };
            let fx = self.app.update(Msg::Key(key));
            self.apply(fx);
        }
    }

    async fn until(&mut self, what: impl Fn(&App) -> bool) {
        while !what(&self.app) {
            let msg = tokio::time::timeout(Duration::from_secs(20), self.rx.recv()).await;
            let fx = self.app.update(msg.expect("timed out").unwrap());
            self.apply(fx);
        }
    }
}

#[tokio::test]
async fn browses_previews_and_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("docs/reports/2026/", dir.path());
    s.until(|a| a.visible.len() == 2).await;
    s.until(|a| a.pager.rows.first().is_some_and(|r| r.spans[0].text == "february")).await;
    s.keys("w");
    let Some(Overlay::Download { input, .. }) = &s.app.overlay else { panic!() };
    assert_eq!(input.text, format!("{}/february.txt", dir.path().display()));
    s.keys("\n");
    s.until(|a| a.jobs.is_empty()).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("february.txt")).unwrap(), "february\n");

    s.keys("h");
    s.until(|a| a.at.uri() == "s3://docs/reports/" && a.entry().is_some_and(|e| e.name == "2026/")).await;
    s.keys("kvjw\n");
    s.until(|a| a.jobs.is_empty()).await;
    assert!(dir.path().join("2025/old.txt").is_file());
    assert!(dir.path().join("2026/january.txt").is_file());

    s.keys("gw\n");
    s.until(|a| matches!(a.overlay, Some(Overlay::Conflict { .. }))).await;
    s.keys("\n");
    assert!(s.app.overlay.is_none() && s.app.jobs.is_empty(), "the default answer cancels");
}

#[tokio::test]
async fn a_long_listing_loads_every_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new("bulk", dir.path());
    s.until(|a| a.visible.len() == 2500).await;
    s.keys("G");
    assert_eq!(s.app.entry().unwrap().name, "item-02499.txt");
}

/// For the objects a deletion test writes and removes; the seeded ones stay.
fn writer() -> aws_sdk_s3::Client {
    let conf = aws_sdk_s3::Config::builder()
        .behavior_version_latest()
        .endpoint_url("http://127.0.0.1:5055")
        .region(aws_sdk_s3::config::Region::new("us-east-1"))
        .credentials_provider(aws_credential_types::Credentials::new(
            "fixture", "fixture", None, None, "test",
        ))
        .force_path_style(true)
        .build();
    aws_sdk_s3::Client::from_conf(conf)
}

#[tokio::test]
async fn a_read_only_store_refuses_to_delete() {
    let removal = Removal { bucket: "docs".into(), keys: vec!["readme.md".into()], bytes: 0 };
    let e = store().delete(&removal, |_, _| panic!("sent")).await.unwrap_err();
    assert!(e.message.contains("read-only"), "{}", e.message);
}

#[tokio::test]
async fn a_confirmed_prefix_is_deleted_and_its_neighbour_kept() {
    let client = writer();
    for key in ["trash/a.txt", "trash/sub/b.txt", "trashy.txt"] {
        let body = aws_sdk_s3::primitives::ByteStream::from_static(b"x");
        client.put_object().bucket("docs").key(key).body(body).send().await.unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::with(&[("access", "read-write")], "docs/", dir.path());
    s.until(|a| !a.visible.is_empty()).await;
    s.keys("/trash\n");
    assert_eq!(s.app.entry().unwrap().name, "trash/");
    s.keys("d");
    s.until(|a| matches!(&a.overlay, Some(Overlay::Delete { removal: Some(_), .. }))).await;
    let Some(Overlay::Delete { removal: Some(r), .. }) = &s.app.overlay else { panic!() };
    assert_eq!(r.keys, ["trash/a.txt", "trash/sub/b.txt"]);
    s.keys("y");
    s.until(|a| a.deleting.is_none()).await;
    assert_eq!(s.app.toast.as_ref().unwrap().text, "deleted 2 objects");
    s.until(|a| a.entry().is_some_and(|e| e.name == "trashy.txt")).await;
    let left = store().list(&Location::parse("docs/trash/"), None).await.unwrap();
    assert!(left.entries.is_empty());
    client.delete_object().bucket("docs").key("trashy.txt").send().await.unwrap();
}

/// An object of its own, with settings an upload must keep.
async fn scratch(client: &aws_sdk_s3::Client, key: &str) {
    client
        .put_object()
        .bucket("docs")
        .key(key)
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"before\n"))
        .content_type("text/plain")
        .metadata("owner", "fixture")
        .tagging("team=data&note=a%20b")
        .send()
        .await
        .unwrap();
}

async fn body(client: &aws_sdk_s3::Client, key: &str) -> String {
    let out = client.get_object().bucket("docs").key(key).send().await.unwrap();
    String::from_utf8(out.body.collect().await.unwrap().to_vec()).unwrap()
}

/// Opens `key`, below `docs/<dir>/`, in `editor`.
async fn open(dir: &str, key: &str, extra: &[(&str, &str)], cwd: &std::path::Path) -> Session {
    let mut s = Session::with(extra, &format!("docs/{dir}/"), cwd);
    s.until(|a| a.entry().is_some_and(|e| e.name == key)).await;
    s.until(|a| a.pager.rows.first().is_some_and(|r| r.spans[0].text == "before")).await;
    s.keys("e");
    s
}

fn stage(a: &App) -> Option<&Stage> {
    match &a.overlay {
        Some(Overlay::Edit(e)) => Some(&e.stage),
        _ => None,
    }
}

#[tokio::test]
async fn an_edit_is_uploaded_with_the_objects_settings() {
    let client = writer();
    scratch(&client, "edit-up/note.txt").await;
    let dir = tempfile::tempdir().unwrap();
    let extra = [("access", "read-write"), ("editor", "printf 'after\\n' >")];
    let mut s = open("edit-up", "note.txt", &extra, dir.path()).await;
    s.until(|a| matches!(stage(a), Some(Stage::Changed { .. }))).await;
    s.keys("y");
    s.until(|a| a.overlay.is_none()).await;
    assert_eq!(s.app.toast.as_ref().unwrap().text, "uploaded note.txt (6B)");
    assert_eq!(body(&client, "edit-up/note.txt").await, "after\n");
    let head = client.head_object().bucket("docs").key("edit-up/note.txt").send().await.unwrap();
    assert_eq!(head.content_type(), Some("text/plain"));
    assert_eq!(head.metadata().unwrap().get("owner").map(String::as_str), Some("fixture"));
    let tags = client.get_object_tagging().bucket("docs").key("edit-up/note.txt").send().await.unwrap();
    let mut tags: Vec<_> = tags.tag_set().iter().map(|t| format!("{}={}", t.key(), t.value())).collect();
    tags.sort();
    assert_eq!(tags, ["note=a b", "team=data"]);
    client.delete_object().bucket("docs").key("edit-up/note.txt").send().await.unwrap();
}

#[tokio::test]
async fn an_unchanged_edit_uploads_nothing() {
    let client = writer();
    scratch(&client, "edit-same/note.txt").await;
    let dir = tempfile::tempdir().unwrap();
    let extra = [("access", "read-write"), ("editor", "true")];
    let mut s = open("edit-same", "note.txt", &extra, dir.path()).await;
    s.until(|a| a.overlay.is_none()).await;
    assert_eq!(s.app.toast.as_ref().unwrap().text, "note.txt closed unchanged");
    client.delete_object().bucket("docs").key("edit-same/note.txt").send().await.unwrap();
}

#[tokio::test]
async fn a_read_only_connection_gives_a_read_only_file_and_keeps_a_forced_change() {
    let client = writer();
    scratch(&client, "edit-ro/note.txt").await;
    let dir = tempfile::tempdir().unwrap();
    let refused = [("editor", "printf 'after\\n' 2>/dev/null >")];
    let mut s = open("edit-ro", "note.txt", &refused, dir.path()).await;
    s.until(|a| a.overlay.is_none()).await;
    assert!(s.app.toast.as_ref().unwrap().text.contains("exited with status"));

    let forced = [("editor", "f() { chmod u+w \"$1\" && printf 'after\\n' > \"$1\"; }; f")];
    let mut s = open("edit-ro", "note.txt", &forced, dir.path()).await;
    s.until(|a| matches!(stage(a), Some(Stage::Changed { .. }))).await;
    let Some(Stage::Changed { path, .. }) = stage(&s.app).cloned() else { panic!() };
    s.keys("y\n");
    assert!(s.app.overlay.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after\n");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(body(&client, "edit-ro/note.txt").await, "before\n");
    client.delete_object().bucket("docs").key("edit-ro/note.txt").send().await.unwrap();
}

#[tokio::test]
async fn an_object_changed_meanwhile_is_not_overwritten() {
    let client = writer();
    scratch(&client, "edit-race/note.txt").await;
    let dir = tempfile::tempdir().unwrap();
    let extra = [("access", "read-write"), ("editor", "printf 'mine\\n' >")];
    let mut s = open("edit-race", "note.txt", &extra, dir.path()).await;
    s.until(|a| matches!(stage(a), Some(Stage::Changed { .. }))).await;
    let Some(Stage::Changed { path, .. }) = stage(&s.app).cloned() else { panic!() };
    let theirs = aws_sdk_s3::primitives::ByteStream::from_static(b"theirs\n");
    client.put_object().bucket("docs").key("edit-race/note.txt").body(theirs).send().await.unwrap();
    s.keys("y");
    s.until(|a| a.overlay.is_none()).await;
    let toast = &s.app.toast.as_ref().unwrap().text;
    assert!(toast.contains("changed since it was opened"), "{toast}");
    assert_eq!(body(&client, "edit-race/note.txt").await, "theirs\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine\n");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    client.delete_object().bucket("docs").key("edit-race/note.txt").send().await.unwrap();
}

#[tokio::test]
async fn a_read_only_store_refuses_to_upload() {
    let e =
        store().upload("docs", "readme.md", std::path::Path::new("/nonexistent"), "\"x\"").await.unwrap_err();
    assert!(e.message.contains("read-only"), "{}", e.message);
}
