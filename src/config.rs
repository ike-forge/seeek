//! Layered configuration: defaults, user file, project files, `--config`,
//! connection, environment, flags. A bad entry is dropped with a diagnostic, never fatal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::settings::{Kind, SETTINGS, Scope, Setting, find};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Default,
    User,
    Local,
    LocalOverride,
    Explicit,
    Connection,
    Env,
    Flag,
}

impl Layer {
    fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::User => "user config",
            Self::Local => ".seeek.toml",
            Self::LocalOverride => ".seeek.local.toml",
            Self::Explicit => "--config",
            Self::Connection => "connection",
            Self::Env => "environment",
            Self::Flag => "flag",
        }
    }
}

type Values = BTreeMap<&'static str, String>;

#[derive(Debug, Clone, Default)]
struct File {
    values: Values,
    connections: BTreeMap<String, Values>,
    themes: BTreeMap<String, BTreeMap<String, String>>,
    keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    values: BTreeMap<&'static str, (String, Layer)>,
    pub connections: BTreeMap<String, Values>,
    pub themes: BTreeMap<String, BTreeMap<String, String>>,
    pub keys: BTreeMap<String, String>,
    pub diagnostics: Vec<String>,
    /// Where the theme picker writes its choice.
    pub theme_file: Option<PathBuf>,
}

/// What the loader reads from the outside, passed in so tests control it.
#[derive(Debug, Default)]
pub struct Sources {
    pub explicit: Option<PathBuf>,
    pub user: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub flags: BTreeMap<String, String>,
}

pub fn user_path(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let base = env
        .get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env.get("HOME").map(|h| Path::new(h).join(".config")))?;
    Some(base.join("seeek/config.toml"))
}

impl Config {
    pub fn load(sources: &Sources) -> Result<Self> {
        let mut notes = Vec::new();
        let mut files: Vec<(Layer, PathBuf, File)> = Vec::new();

        if let Some(path) = &sources.user {
            read(path, Layer::User, &mut files, &mut notes);
        }
        if let Some(dir) = sources.cwd.as_deref().and_then(|d| local_dir(d, sources.home.as_deref())) {
            read(&dir.join(".seeek.toml"), Layer::Local, &mut files, &mut notes);
            read(&dir.join(".seeek.local.toml"), Layer::LocalOverride, &mut files, &mut notes);
        }
        if let Some(path) = &sources.explicit {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read config {}", path.display()))?;
            files.push((Layer::Explicit, path.clone(), parse(&text, path, Layer::Explicit, &mut notes)));
        }

        let mut values: BTreeMap<_, _> =
            SETTINGS.iter().map(|s| (s.key, (s.default.to_owned(), Layer::Default))).collect();
        let mut config = Self {
            values: BTreeMap::new(),
            connections: BTreeMap::new(),
            themes: BTreeMap::new(),
            keys: BTreeMap::new(),
            diagnostics: Vec::new(),
            theme_file: sources.explicit.clone().or_else(|| sources.user.clone()),
        };
        for (layer, path, file) in files {
            if file.values.contains_key("theme") {
                config.theme_file = Some(path);
            }
            for (key, value) in file.values {
                values.insert(key, (value, layer));
            }
            for (name, entry) in file.connections {
                config.connections.entry(name).or_default().extend(entry);
            }
            for (name, entry) in file.themes {
                config.themes.entry(name).or_default().extend(entry);
            }
            config.keys.extend(file.keys);
        }

        let mut env = Values::new();
        for setting in SETTINGS {
            if let Some(value) = sources.env.get(&setting.env()) {
                match accept(setting, value) {
                    Ok(()) => drop(env.insert(setting.key, value.clone())),
                    Err(why) => notes.push(format!("{}: {why}; ignored", setting.env())),
                }
            }
        }
        let mut flags = Values::new();
        for setting in SETTINGS {
            if let Some(value) = sources.flags.get(setting.key) {
                if let Err(why) = accept(setting, value) {
                    bail!("--{}: {why}", setting.flag());
                }
                flags.insert(setting.key, value.clone());
            }
        }

        let selected = flags
            .get("connection")
            .or_else(|| env.get("connection"))
            .cloned()
            .unwrap_or_else(|| values["connection"].0.clone());
        if !selected.is_empty() {
            match config.connections.get(&selected) {
                Some(entry) => {
                    for (key, value) in entry {
                        values.insert(key, (value.clone(), Layer::Connection));
                    }
                }
                None if flags.contains_key("connection") => {
                    bail!("--connection: no [connections.{selected}] in the config")
                }
                None => notes.push(format!("connection {selected:?} is not defined; ignored")),
            }
        }
        for (layer, set) in [(Layer::Env, env), (Layer::Flag, flags)] {
            for (key, value) in set {
                values.insert(key, (value, layer));
            }
        }
        config.values = values;
        config.diagnostics = notes;
        Ok(config)
    }

    pub fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", |v| v.0.as_str())
    }

    fn layer(&self, key: &str) -> Layer {
        self.values.get(key).map_or(Layer::Default, |v| v.1)
    }

    pub fn on(&self, key: &str) -> bool {
        self.get(key) == "true"
    }

    pub fn int(&self, key: &str) -> u64 {
        self.get(key).parse().ok().or_else(|| find(key)?.default.parse().ok()).unwrap_or(1)
    }

    /// Connections are defined, and nothing says which to use.
    pub fn undecided(&self) -> bool {
        !self.connections.is_empty()
            && self.get("connection").is_empty()
            && SETTINGS
                .iter()
                // Permission alone does not say where to connect.
                .filter(|s| s.scope == Scope::Connection && s.key != "access")
                .all(|s| self.layer(s.key) == Layer::Default)
    }

    pub fn connection(&self) -> Connection {
        Connection::build(self.get("connection"), |key| self.get(key), |key| self.layer(key))
    }

    /// Starts from defaults, so one connection's endpoint or keys never reach another.
    pub fn pick(&self, choice: &Choice) -> Connection {
        let empty = Values::new();
        let (name, values) = match choice {
            Choice::Connection(name) => (name.as_str(), self.connections.get(name).unwrap_or(&empty)),
            Choice::Profile(_) => ("", &empty),
        };
        let get = |key: &str| -> &str {
            if let (Choice::Profile(profile), "profile") = (choice, key) {
                return profile;
            }
            let files =
                matches!(choice, Choice::Profile(_)) && matches!(key, "config_file" | "credentials_file");
            match values.get(key) {
                Some(value) => value,
                None => match find(key) {
                    Some(s) if s.scope == Scope::Transport || files => self.get(key),
                    Some(s) => s.default,
                    None => "",
                },
            }
        };
        Connection::build(
            name,
            get,
            |key| {
                if get(key).is_empty() { Layer::Default } else { Layer::Connection }
            },
        )
    }

    pub fn dump(&self) -> String {
        let mut out = String::new();
        for s in SETTINGS {
            let value = match self.get(s.key) {
                "" => "\"\"",
                _ if s.secret => "\"<redacted>\"",
                v => &literal(s, v),
            };
            out += &format!("{:<40} # {}\n", format!("{} = {value}", s.key), self.layer(s.key).name());
        }
        for (name, values) in &self.connections {
            out += &format!("\n[connections.{}]\n", quote(name));
            for (key, value) in values {
                if let Some(s) = find(key) {
                    let value = if s.secret { "\"<redacted>\"".into() } else { literal(s, value) };
                    out += &format!("{key} = {value}\n");
                }
            }
        }
        for note in &self.diagnostics {
            out += &format!("# warning: {}\n", note.replace('\n', " "));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Connection(String),
    Profile(String),
}

#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Chain,
    Profile(String),
    Static { id: String, secret: String, token: Option<String> },
    Anonymous,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Chain => "Chain",
            Self::Profile(_) => "Profile",
            Self::Static { .. } => "Static",
            Self::Anonymous => "Anonymous",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    pub credentials: Credentials,
    pub region: String,
    pub endpoint: String,
    pub path_style: bool,
    pub bucket: String,
    pub prefix: String,
    pub writable: bool,
    pub config_file: String,
    pub credentials_file: String,
    pub ca_bundle: String,
    pub accelerate: bool,
    pub dualstack: bool,
    pub fips: bool,
    pub request_payer: bool,
    pub connect_timeout: u64,
    pub read_timeout: u64,
    pub max_attempts: u32,
}

impl Connection {
    /// Of `anonymous`, static keys and `profile`, the one from the highest layer wins;
    /// within a layer, in that order.
    fn build<'a>(name: &str, get: impl Fn(&str) -> &'a str, layer: impl Fn(&str) -> Layer) -> Self {
        let on = |key: &str| get(key) == "true";
        let num = |key: &str| get(key).parse::<u64>().unwrap_or(10);
        let mut best: Option<(Layer, Credentials)> = None;
        let mut offer = |at: Layer, what: Credentials| {
            if best.as_ref().is_none_or(|(held, _)| at > *held) {
                best = Some((at, what));
            }
        };
        if on("anonymous") {
            offer(layer("anonymous"), Credentials::Anonymous);
        }
        let id_layer = layer("access_key_id");
        if !get("access_key_id").is_empty() {
            let token = get("session_token");
            // A token from a lower layer belongs to the keys this layer replaced.
            let token = (!token.is_empty() && layer("session_token") >= id_layer).then(|| token.to_owned());
            offer(
                id_layer,
                Credentials::Static {
                    id: get("access_key_id").into(),
                    secret: get("secret_access_key").into(),
                    token,
                },
            );
        }
        if !get("profile").is_empty() {
            offer(layer("profile"), Credentials::Profile(get("profile").into()));
        }
        Self {
            name: name.to_owned(),
            credentials: best.map_or(Credentials::Chain, |b| b.1),
            region: get("region").into(),
            endpoint: get("endpoint").into(),
            path_style: match get("path_style") {
                "true" => true,
                "false" => false,
                _ => !get("endpoint").is_empty(),
            },
            bucket: get("bucket").into(),
            prefix: get("prefix").into(),
            writable: get("access") == "read-write",
            config_file: get("config_file").into(),
            credentials_file: get("credentials_file").into(),
            ca_bundle: get("ca_bundle").into(),
            accelerate: on("accelerate"),
            dualstack: on("dualstack"),
            fips: on("fips"),
            request_payer: on("request_payer"),
            connect_timeout: num("connect_timeout"),
            read_timeout: num("read_timeout"),
            max_attempts: u32::try_from(num("max_attempts")).unwrap_or(3),
        }
    }

    pub fn label(&self) -> String {
        let who = match &self.credentials {
            Credentials::Profile(p) => format!("profile {p}"),
            Credentials::Chain => "default credentials".into(),
            Credentials::Static { .. } => "static keys".into(),
            Credentials::Anonymous => "anonymous".into(),
        };
        let who = if self.name.is_empty() { who } else { self.name.clone() };
        format!("{who} at {}", self.place())
    }

    pub const fn access(&self) -> &'static str {
        if self.writable { "read-write" } else { "read-only" }
    }

    /// Without an endpoint the SDK decides, from the environment and the profile.
    pub fn place(&self) -> &str {
        match self.endpoint.split_once("://") {
            Some((_, host)) => host,
            None => "default AWS endpoint",
        }
    }
}

fn accept(setting: &Setting, value: &str) -> Result<(), String> {
    if setting.key == "background" && !matches!(value, "theme" | "terminal") {
        crate::theme::hex(value).ok_or("expected theme, terminal or #rrggbb")?;
    }
    if setting.key == "endpoint"
        && !value.is_empty()
        && !value.starts_with("http://")
        && !value.starts_with("https://")
    {
        return Err("expected an http:// or https:// URL".into());
    }
    setting.check(value)
}

/// Stops at the repository root, and at home: a file there is not a project's.
fn local_dir(start: &Path, home: Option<&Path>) -> Option<PathBuf> {
    for dir in start.ancestors() {
        if Some(dir) == home {
            return None;
        }
        if dir.join(".seeek.toml").is_file() || dir.join(".seeek.local.toml").is_file() {
            return Some(dir.to_owned());
        }
        if dir.join(".git").exists() {
            return None;
        }
    }
    None
}

fn read(path: &Path, layer: Layer, files: &mut Vec<(Layer, PathBuf, File)>, notes: &mut Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => files.push((layer, path.to_owned(), parse(&text, path, layer, notes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => notes.push(format!("{}: {e}; ignored", path.display())),
    }
}

fn scalar(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        toml::Value::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn parse(text: &str, path: &Path, layer: Layer, notes: &mut Vec<String>) -> File {
    let at = path.display();
    let mut file = File::default();
    let table: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(e) => {
            let error: toml::de::Error = e;
            let line = error.span().map_or(1, |s| text.get(..s.start).unwrap_or("").lines().count().max(1));
            // Not the rendered error: it quotes the line, which may hold a secret.
            notes.push(format!("{at}:{line}: {}; file ignored", error.message()));
            return file;
        }
    };
    let project = matches!(layer, Layer::Local | Layer::LocalOverride);
    let one = |key: &str, value: &toml::Value, inside: Option<&str>, notes: &mut Vec<String>| {
        let place = inside.map_or_else(|| key.to_owned(), |name| format!("connections.{name}.{key}"));
        let Some(setting) = find(key) else {
            notes.push(format!("{at}: unknown key {place}; ignored"));
            return None;
        };
        if inside.is_some() && setting.scope == Scope::App {
            notes.push(format!("{at}: {place} cannot be set per connection; ignored"));
            return None;
        }
        if project && !setting.local {
            notes.push(format!("{at}: {place} is not allowed in a project file; ignored"));
            return None;
        }
        let Some(value) = scalar(value) else {
            notes.push(format!("{at}: {place} has the wrong type; ignored"));
            return None;
        };
        if let Err(why) = accept(setting, &value) {
            notes.push(format!("{at}: {place}: {why}; ignored"));
            return None;
        }
        Some((setting.key, value))
    };
    for (key, value) in &table {
        match (key.as_str(), value) {
            ("connections", toml::Value::Table(all)) => {
                for (name, entry) in all {
                    let Some(entry) = entry.as_table() else {
                        notes.push(format!("{at}: connections.{name} is not a table; ignored"));
                        continue;
                    };
                    let values = entry.iter().filter_map(|(k, v)| one(k, v, Some(name), notes)).collect();
                    file.connections.insert(name.clone(), values);
                }
            }
            ("themes", toml::Value::Table(all)) => {
                for (name, entry) in all {
                    let Some(entry) = entry.as_table() else {
                        notes.push(format!("{at}: themes.{name} is not a table; ignored"));
                        continue;
                    };
                    let roles = entry.iter().filter_map(|(k, v)| Some((k.clone(), scalar(v)?))).collect();
                    file.themes.insert(name.clone(), roles);
                }
            }
            ("keys", toml::Value::Table(all)) if !project => {
                file.keys = all.iter().filter_map(|(k, v)| Some((k.clone(), scalar(v)?))).collect();
            }
            ("keys", _) if project => {
                notes.push(format!("{at}: keys is not allowed in a project file; ignored"));
            }
            _ => file.values.extend(one(key, value, None, notes)),
        }
    }
    file
}

fn quote(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

fn literal(setting: &Setting, value: &str) -> String {
    match setting.kind {
        Kind::Bool | Kind::Int { .. } => value.to_owned(),
        Kind::Text | Kind::Choice(_) => quote(value),
    }
}

pub fn example() -> String {
    let mut out = String::from("# seeek. Uncomment a line to change it.\n");
    for s in SETTINGS {
        out += &format!("\n# {}\n# {} = {}\n", s.help, s.key, literal(s, s.default));
    }
    out += "\n# any setting from profile to max_attempts\n# [connections.minio]\n# endpoint = \"http://localhost:9000\"\n";
    out += "\n# states only the roles it changes\n# [themes.mine]\n# extends = \"seek-dark\"\n";
    for role in crate::theme::ROLES {
        out += &format!("# {role} = \"#rrggbb\"\n");
    }
    out += "\n# [keys]\n";
    for spec in crate::keys::SPECS {
        if let Some(key) = spec.keys.first().filter(|_| spec.remap) {
            out += &format!("# {} = {}\n", spec.id, quote(key));
        }
    }
    out
}

/// Splices one key; the rest of the file keeps its bytes.
pub fn save_theme(path: &Path, name: &str) -> Result<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let doc = toml_edit::Document::parse(text.as_str())?;
    let edited = match doc.get("theme").and_then(|item| item.span()) {
        Some(span) => format!("{}{}{}", &text[..span.start], quote(name), &text[span.end..]),
        // Before every table, so it stays a top-level key.
        None => format!("theme = {}\n{text}", quote(name)),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, edited)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(user: &str, flags: &[(&str, &str)], env: &[(&str, &str)]) -> Config {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, user).unwrap();
        let map =
            |items: &[(&str, &str)]| items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Config::load(&Sources {
            explicit: Some(path),
            flags: map(flags),
            env: map(env),
            ..Sources::default()
        })
        .unwrap()
    }

    #[test]
    fn flag_beats_env_beats_connection_beats_file() {
        let file = "region='a'\nendpoint='http://file'\nbucket='f'\nprefix='f'\nconnection='x'\n[connections.x]\nregion='b'\nbucket='c'\nprefix='c'";
        let c = load(file, &[("region", "d")], &[("SEEEK_REGION", "c"), ("SEEEK_BUCKET", "e")]);
        assert_eq!(
            [c.get("region"), c.get("bucket"), c.get("prefix"), c.get("endpoint")],
            ["d", "e", "c", "http://file"]
        );
    }

    #[test]
    fn a_profile_flag_beats_keys_from_the_file() {
        let file = "access_key_id='a'\nsecret_access_key='b'";
        assert!(matches!(load(file, &[], &[]).connection().credentials, Credentials::Static { .. }));
        let c = load(file, &[("profile", "p")], &[]).connection();
        assert_eq!(c.credentials, Credentials::Profile("p".into()));
    }

    #[test]
    fn a_stale_session_token_does_not_follow_new_keys() {
        let c = load(
            "access_key_id='a'\nsecret_access_key='b'\nsession_token='t'",
            &[("access_key_id", "x"), ("secret_access_key", "y")],
            &[],
        );
        assert!(matches!(c.connection().credentials, Credentials::Static { token: None, .. }));
    }

    #[test]
    fn a_picked_profile_inherits_no_endpoint_or_keys() {
        let c = load("endpoint='http://minio'\naccess_key_id='a'\nread_timeout=7", &[], &[]);
        let picked = c.pick(&Choice::Profile("prod".into()));
        assert_eq!(picked.endpoint, "");
        assert_eq!(picked.credentials, Credentials::Profile("prod".into()));
        assert_eq!(picked.read_timeout, 7);
    }

    #[test]
    fn access_is_read_only_unless_the_connection_says_otherwise() {
        assert!(!load("", &[], &[]).connection().writable);
        let c = load("access='read-write'\n[connections.x]\nendpoint='http://x'", &[], &[]);
        assert!(c.connection().writable);
        assert!(c.undecided(), "access alone does not pick a connection");
        assert!(!c.pick(&Choice::Connection("x".into())).writable);
        assert!(!c.pick(&Choice::Profile("p".into())).writable);
        let c = load("[connections.x]\naccess='read-write'", &[], &[]);
        assert!(c.pick(&Choice::Connection("x".into())).writable);
    }

    #[test]
    fn bad_entries_are_dropped_one_by_one() {
        let c = load("region='a'\nsort='colour'\nnope=1\nread_timeout='x'", &[], &[]);
        assert_eq!(c.get("region"), "a");
        assert_eq!(c.get("sort"), "name");
        assert_eq!(c.diagnostics.len(), 3);
    }

    #[test]
    fn a_syntax_error_does_not_quote_the_line() {
        let c = load("secret_access_key = hunter2 oops", &[], &[]);
        assert!(!c.diagnostics.join("").contains("hunter2"));
    }

    #[test]
    fn project_files_layer_and_are_fenced() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(
            dir.path().join(".seeek.toml"),
            "bucket='b'\nregion='r'\nsecret_access_key='s'\nconfig_file='evil'\naccess='read-write'",
        )
        .unwrap();
        std::fs::write(dir.path().join(".seeek.local.toml"), "region='mine'").unwrap();
        let c = Config::load(&Sources { cwd: Some(sub), ..Sources::default() }).unwrap();
        assert_eq!(
            [c.get("bucket"), c.get("region"), c.get("secret_access_key"), c.get("config_file")],
            ["b", "mine", "", ""]
        );
        assert!(!c.connection().writable);
        assert_eq!(c.diagnostics.len(), 3);
    }

    #[test]
    fn the_explicit_file_layers_over_user_and_project_files() {
        let dir = tempfile::tempdir().unwrap();
        let [user, explicit] = ["user.toml", "explicit.toml"].map(|f| dir.path().join(f));
        std::fs::write(&user, "region='u'\nbucket='u'\nprefix='u'\n[connections.x]\nregion='u'").unwrap();
        std::fs::write(dir.path().join(".seeek.toml"), "bucket='p'\nprefix='p'").unwrap();
        std::fs::write(&explicit, "prefix='e'\n[connections.y]\nregion='e'").unwrap();
        let c = Config::load(&Sources {
            explicit: Some(explicit),
            user: Some(user),
            cwd: Some(dir.path().to_owned()),
            ..Sources::default()
        })
        .unwrap();
        assert_eq!([c.get("region"), c.get("bucket"), c.get("prefix")], ["u", "p", "e"]);
        assert_eq!([c.layer("region"), c.layer("prefix")], [Layer::User, Layer::Explicit]);
        assert_eq!(c.connections.keys().collect::<Vec<_>>(), ["x", "y"]);
    }

    #[test]
    fn a_missing_explicit_file_is_fatal() {
        let sources = Sources { explicit: Some("/nonexistent/seeek.toml".into()), ..Sources::default() };
        assert!(Config::load(&sources).is_err());
    }

    #[test]
    fn the_dump_redacts_secrets() {
        let file = "secret_access_key='hush'\n[connections.x]\nsession_token='hush'";
        let dump = load(file, &[], &[]).dump();
        assert!(!dump.contains("hush"));
        assert!(dump.contains("# --config"));
    }

    #[test]
    fn the_example_is_inert_and_every_line_uncomments_to_valid_toml() {
        let example = example();
        assert!(load(&example, &[], &[]).diagnostics.is_empty());
        for s in SETTINGS {
            let line = example.lines().find(|l| l.starts_with(&format!("# {} = ", s.key)));
            let c = load(&line.unwrap()[2..], &[], &[]);
            assert!(c.diagnostics.is_empty(), "{}: {:?}", s.key, c.diagnostics);
        }
    }

    #[test]
    fn loading_writes_nothing_and_saving_a_theme_creates_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seeek/config.toml");
        Config::load(&Sources { user: Some(path.clone()), ..Sources::default() }).unwrap();
        assert!(!dir.path().join("seeek").exists());
        save_theme(&path, "z").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theme = \"z\"\n");
    }

    #[test]
    fn saving_the_theme_splices_one_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.toml");
        for (before, after) in [
            ("# hi\ntheme = \"a\" # keep\n[themes.a]\n", "# hi\ntheme = \"z\" # keep\n[themes.a]\n"),
            ("[keys]\n", "theme = \"z\"\n[keys]\n"),
        ] {
            std::fs::write(&path, before).unwrap();
            save_theme(&path, "z").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
        }
    }
}
