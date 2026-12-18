//! Interprets effects and drives the terminal.

use std::collections::HashMap;
use std::io::{Stdout, stdout};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::clipboard::CopyToClipboard;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

use crate::app::{App, Boot, Effect, FRAME_MS, Mouse, Msg, Scan, Tone, start};
use crate::clipboard;
use crate::config::save_theme;
use crate::keys::Key;
use crate::location::expand;
use crate::preview;
use crate::s3::{Plan, Store, profiles};

const HOVER: Duration = Duration::from_millis(120);
const FLASH: Duration = Duration::from_millis(480);
const TICK: Duration = Duration::from_millis(250);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// HeadObject requests in flight for a version ID copy.
const VERSIONS: usize = 8;
/// Progress is worth a frame this often, not once per chunk.
const PROGRESS: u64 = 256 * 1024;

pub struct Runtime {
    tx: UnboundedSender<Msg>,
    stores: HashMap<u64, Arc<Store>>,
    job_stores: HashMap<u64, Arc<Store>>,
    jobs: Vec<AbortHandle>,
    hover: Option<AbortHandle>,
    preview: Option<AbortHandle>,
    measure: Option<AbortHandle>,
    find: Option<AbortHandle>,
    home: Option<PathBuf>,
    cwd: PathBuf,
}

impl Runtime {
    pub fn new(tx: UnboundedSender<Msg>, home: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self {
            tx,
            stores: HashMap::new(),
            job_stores: HashMap::new(),
            jobs: vec![],
            hover: None,
            preview: None,
            measure: None,
            find: None,
            home,
            cwd,
        }
    }

    pub fn run(&mut self, effect: Effect) {
        let tx = self.tx.clone();
        match effect {
            Effect::Connect { epoch, conn } => {
                self.stores.clear();
                self.stores.insert(epoch, Store::new(conn, self.home.clone()));
            }
            Effect::List { epoch, at, token, request } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                tokio::spawn(async move {
                    let result = store.list(&at, token).await;
                    let _ = tx.send(Msg::Listed { epoch, at, request, result });
                });
            }
            Effect::Hover(n) => {
                if let Some(old) = self.preview.take() {
                    old.abort();
                }
                let task = tokio::spawn(async move {
                    tokio::time::sleep(HOVER).await;
                    let _ = tx.send(Msg::HoverDue(n));
                });
                if let Some(old) = self.hover.replace(task.abort_handle()) {
                    old.abort();
                }
            }
            Effect::Preview { epoch, request, bucket, entry, limit, width } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                let task = tokio::spawn(async move {
                    let result = match store.head(&bucket, &entry.key, entry.size, limit).await {
                        Err(e) => Err(e),
                        Ok(head) => {
                            let head = Arc::new(head);
                            let held = head.clone();
                            let built = tokio::task::spawn_blocking(move || {
                                let uri = format!("s3://{bucket}/{}", entry.key);
                                preview::build(&entry, &uri, &held, width)
                            });
                            match built.await {
                                Ok(doc) => Ok((head, doc)),
                                Err(_) => Err(crate::s3::Failure {
                                    code: String::new(),
                                    message: "the preview renderer failed on this object".into(),
                                }),
                            }
                        }
                    };
                    let _ = tx.send(Msg::Previewed { epoch, request, result });
                });
                self.preview = Some(task.abort_handle());
            }
            Effect::Render { epoch, request, bucket, entry, head, width } => {
                tokio::task::spawn_blocking(move || {
                    let uri = format!("s3://{bucket}/{}", entry.key);
                    let doc = preview::build(&entry, &uri, &head, width);
                    let _ = tx.send(Msg::Rendered { epoch, request, doc });
                });
            }
            Effect::Plan { job, epoch, targets, input } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                self.job_stores.insert(job, store.clone());
                let cwd = self.cwd.clone();
                let task = tokio::spawn(async move {
                    let result = store.plan(&targets, &input, &cwd).await;
                    let _ = tx.send(Msg::Planned { job, result });
                });
                self.track(task.abort_handle());
            }
            Effect::Download { job, plan, overwrite, concurrency } => {
                let Some(store) = self.job_stores.remove(&job) else {
                    return;
                };
                let task = tokio::spawn(download(store, tx, job, plan, overwrite, concurrency));
                self.track(task.abort_handle());
            }
            Effect::Forget { job } => drop(self.job_stores.remove(&job)),
            Effect::Survey { job, epoch, targets } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                self.job_stores.insert(job, store.clone());
                tokio::spawn(async move {
                    let result = store.removal(&targets).await;
                    let _ = tx.send(Msg::Surveyed { job, result });
                });
            }
            Effect::Delete { job, removal } => {
                let Some(store) = self.job_stores.remove(&job) else {
                    return;
                };
                let task = tokio::spawn(async move {
                    let result = store
                        .delete(&removal, |deleted, errors| {
                            let _ = tx.send(Msg::Removed { job, deleted, errors });
                        })
                        .await;
                    let _ = tx.send(Msg::RemoveDone { job, result });
                });
                self.track(task.abort_handle());
            }
            Effect::Cancel => {
                self.jobs.drain(..).for_each(|j| j.abort());
                self.job_stores.clear();
            }
            Effect::Measure { epoch, id, targets, mut stats } => {
                self.stop_measure();
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                let task = tokio::spawn(async move {
                    let result = store
                        .measure(&targets, &mut stats, |so_far| {
                            let stats = Box::new(so_far.clone());
                            let _ = tx.send(Msg::Measured { id, stats, scan: Scan::Running });
                        })
                        .await;
                    let scan = result.map_or_else(Scan::Failed, |()| Scan::Done);
                    let _ = tx.send(Msg::Measured { id, stats, scan });
                });
                self.measure = Some(task.abort_handle());
            }
            Effect::StopMeasure => self.stop_measure(),
            Effect::Describe { epoch, id, bucket } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                tokio::spawn(async move {
                    let bucket = Box::new(store.bucket(&bucket).await);
                    let _ = tx.send(Msg::Described { id, bucket });
                });
            }
            Effect::Find { epoch, id, at } => {
                self.stop_find();
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                let task = tokio::spawn(async move {
                    let result = store
                        .find(&at, |entries| {
                            let _ = tx.send(Msg::Found { id, entries, scan: Scan::Running });
                        })
                        .await;
                    let scan = result.map_or_else(Scan::Failed, |()| Scan::Done);
                    let _ = tx.send(Msg::Found { id, entries: vec![], scan });
                });
                self.find = Some(task.abort_handle());
            }
            Effect::StopFind => self.stop_find(),
            Effect::Profiles { epoch, conn } => {
                let home = self.home.clone();
                tokio::spawn(async move {
                    let names = profiles(&conn, home.as_deref()).await;
                    let _ = tx.send(Msg::Profiles { epoch, names });
                });
            }
            Effect::Complete(input) => {
                let (home, cwd) = (self.home.clone(), self.cwd.clone());
                tokio::task::spawn_blocking(move || {
                    let matches = complete(&input, home.as_deref(), &cwd);
                    let _ = tx.send(Msg::Completed { input, matches });
                });
            }
            Effect::Versions { epoch, targets } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                tokio::spawn(async move {
                    let result = futures::stream::iter(targets)
                        .map(|t| {
                            let store = store.clone();
                            async move { store.version(&t.bucket, &t.key).await }
                        })
                        .buffered(VERSIONS)
                        .collect::<Vec<_>>()
                        .await
                        .into_iter()
                        .collect();
                    let _ = tx.send(Msg::Versions(result));
                });
            }
            Effect::Presign { epoch, targets, secs } => {
                let Some(store) = self.stores.get(&epoch).cloned() else {
                    return;
                };
                tokio::spawn(async move {
                    let result = store.presign(&targets, Duration::from_secs(secs)).await;
                    let _ = tx.send(Msg::Presigned(result));
                });
            }
            Effect::Yank(text) => {
                let _ = execute!(stdout(), CopyToClipboard::to_clipboard_from(&text));
                clipboard::hand_off(&text);
            }
            Effect::Flash(n) => {
                tokio::spawn(async move {
                    tokio::time::sleep(FLASH).await;
                    let _ = tx.send(Msg::FlashDone(n));
                });
            }
            Effect::SaveTheme(path, name) => {
                let note = match save_theme(&path, &name) {
                    Ok(()) => Msg::Note(Tone::Success, format!("theme {name} saved")),
                    Err(e) => Msg::Note(
                        Tone::Error,
                        format!("theme kept for this session; cannot write {}: {e}", path.display()),
                    ),
                };
                let _ = tx.send(note);
            }
        }
    }

    fn stop_measure(&mut self) {
        if let Some(task) = self.measure.take() {
            task.abort();
        }
    }

    fn stop_find(&mut self) {
        if let Some(task) = self.find.take() {
            task.abort();
        }
    }

    fn track(&mut self, handle: AbortHandle) {
        self.jobs.retain(|j| !j.is_finished());
        self.jobs.push(handle);
    }
}

/// One task, so aborting it drops every transfer and its temporary file.
async fn download(
    store: Arc<Store>,
    tx: UnboundedSender<Msg>,
    job: u64,
    plan: Plan,
    overwrite: bool,
    concurrency: usize,
) {
    futures::stream::iter(plan.items.iter().enumerate())
        .for_each_concurrent(concurrency, |(i, item)| {
            let (store, tx) = (&store, &tx);
            async move {
                let mut pending = 0;
                let outcome = store
                    .download(item, overwrite, &format!("{job}-{i}"), |bytes| {
                        pending += bytes;
                        if pending >= PROGRESS {
                            let _ = tx.send(Msg::Progress { job, bytes: std::mem::take(&mut pending) });
                        }
                    })
                    .await;
                let _ = tx.send(Msg::Progress { job, bytes: pending });
                let _ = tx.send(Msg::FileDone { job, outcome });
            }
        })
        .await;
    let _ = tx.send(Msg::JobDone { job });
}

/// Directories that extend what was typed, spelled the way it was typed.
fn complete(input: &str, home: Option<&Path>, cwd: &Path) -> Vec<String> {
    if input == "~" {
        return vec!["~/".into()];
    }
    let cut = input.rfind('/').map_or(0, |i| i + 1);
    let (head, stem) = input.split_at(cut);
    let Ok(entries) = std::fs::read_dir(expand(head, home, cwd)) else {
        return vec![];
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(stem) && (!n.starts_with('.') || stem.starts_with('.')))
        .map(|n| format!("{head}{n}/"))
        .collect();
    out.sort();
    out
}

fn key(event: KeyEvent) -> Option<Key> {
    let mods = event.modifiers;
    if event.kind == KeyEventKind::Release || mods.contains(KeyModifiers::ALT) {
        return None;
    }
    Some(match event.code {
        KeyCode::Char(c) if mods.contains(KeyModifiers::CONTROL) => Key::Ctrl(c.to_ascii_lowercase()),
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        _ => return None,
    })
}

#[derive(Default)]
struct Clicks(Option<(Instant, u16, u16)>);

impl Clicks {
    fn message(&mut self, event: Event) -> Option<Msg> {
        Some(match event {
            Event::Key(e) => Msg::Key(key(e)?),
            Event::Paste(text) => Msg::Paste(text),
            Event::Resize(w, h) => Msg::Resize(w, h),
            Event::Mouse(m) => {
                let kind = match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let now = Instant::now();
                        let double = self
                            .0
                            .is_some_and(|(at, x, y)| now - at < DOUBLE_CLICK && (x, y) == (m.column, m.row));
                        self.0 = (!double).then_some((now, m.column, m.row));
                        if double { Mouse::Double } else { Mouse::Click }
                    }
                    MouseEventKind::ScrollUp => Mouse::ScrollUp,
                    MouseEventKind::ScrollDown => Mouse::ScrollDown,
                    _ => return None,
                };
                Msg::Mouse(kind, m.column, m.row)
            }
            _ => return None,
        })
    }
}

fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(
        stdout(),
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}

struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
    }
}

pub async fn run(mut boot: Boot, home: Option<PathBuf>, cwd: PathBuf) -> Result<()> {
    let mouse = boot.config.on("mouse");
    let hook = std::panic::take_hook();
    let main = std::thread::current().id();
    // A panicking renderer task is reported in the app; only the main thread ends it.
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == main {
            restore();
            hook(info);
        }
    }));
    let _screen = Screen;
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    if mouse {
        execute!(stdout(), EnableMouseCapture)?;
    }
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let size = terminal.size()?;
    boot.size = (size.width, size.height);

    let (tx, rx) = unbounded_channel();
    let input = tx.clone();
    std::thread::spawn(move || {
        let mut clicks = Clicks::default();
        while let Ok(event) = event::read() {
            if let Some(msg) = clicks.message(event)
                && input.send(msg).is_err()
            {
                break;
            }
        }
    });
    let (app, effects) = start(boot);
    let mut runtime = Runtime::new(tx, home, cwd);
    effects.into_iter().for_each(|e| runtime.run(e));
    let done = drive(app, &mut runtime, rx, &mut terminal).await;
    // Dropped transfers remove their temporary files.
    runtime.run(Effect::Cancel);
    done
}

async fn drive(
    mut app: App,
    runtime: &mut Runtime,
    mut rx: UnboundedReceiver<Msg>,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
) -> Result<()> {
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut frames = tokio::time::interval(Duration::from_millis(FRAME_MS));
    frames.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    while !app.quit {
        terminal.draw(|frame| crate::ui::draw(&app, frame))?;
        let first = tokio::select! {
            msg = rx.recv() => msg,
            _ = ticker.tick(), if app.busy() => Some(Msg::Tick),
            _ = frames.tick(), if app.sliding() => Some(Msg::Frame),
        };
        let Some(first) = first else { break };
        let sliding = app.sliding();
        let mut next = Some(first);
        while let Some(msg) = next {
            for effect in app.update(msg) {
                runtime.run(effect);
            }
            next = if app.quit { None } else { rx.try_recv().ok() };
        }
        if app.sliding() && !sliding {
            frames.reset();
        }
    }
    Ok(())
}
