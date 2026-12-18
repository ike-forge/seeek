//! Every setting, declared once: the flag, the environment variable, the TOML
//! key, the generated example and `--config-dump` all come from [`SETTINGS`].

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Bool,
    Int { min: u64, max: u64 },
    Choice(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Allowed in `[connections.*]` and reset when another connection is picked.
    Connection,
    /// Allowed in `[connections.*]`; survives a connection switch.
    Transport,
    App,
}

#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub key: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    pub help: &'static str,
    pub scope: Scope,
    /// A project file may come from an untrusted clone: it must not carry
    /// secrets, point at files that run `credential_process`, or weaken TLS.
    pub local: bool,
    pub secret: bool,
}

const fn set(
    key: &'static str,
    kind: Kind,
    default: &'static str,
    scope: Scope,
    help: &'static str,
) -> Setting {
    Setting { key, kind, default, help, scope, local: true, secret: false }
}

impl Setting {
    const fn user_only(mut self) -> Self {
        self.local = false;
        self
    }

    const fn secret(mut self) -> Self {
        self.local = false;
        self.secret = true;
        self
    }

    pub fn flag(&self) -> String {
        self.key.replace('_', "-")
    }

    pub fn env(&self) -> String {
        format!("SEEEK_{}", self.key.to_uppercase())
    }

    pub fn check(&self, value: &str) -> Result<(), String> {
        match self.kind {
            Kind::Text => Ok(()),
            Kind::Bool if matches!(value, "true" | "false") => Ok(()),
            Kind::Bool => Err("expected true or false".into()),
            Kind::Int { min, max } => match value.parse::<u64>() {
                Ok(n) if (min..=max).contains(&n) => Ok(()),
                _ => Err(format!("expected a whole number from {min} to {max}")),
            },
            Kind::Choice(all) if all.contains(&value) => Ok(()),
            Kind::Choice(all) => Err(format!("expected one of {}", all.join(", "))),
        }
    }
}

use Kind::{Bool, Choice, Int, Text};
use Scope::{App, Connection, Transport};

const fn int(min: u64, max: u64) -> Kind {
    Int { min, max }
}

pub const SETTINGS: &[Setting] = &[
    set("connection", Text, "", App, "name of a [connections.*] entry"),
    set("profile", Text, "", Connection, "profile in ~/.aws/credentials or ~/.aws/config"),
    set("region", Text, "", Connection, "empty: AWS_REGION, then the profile, then us-east-1"),
    set("endpoint", Text, "", Connection, "URL of an S3-compatible service"),
    set("access_key_id", Text, "", Connection, "static credentials; wins over a profile of the same layer")
        .user_only(),
    set("secret_access_key", Text, "", Connection, "visible in the process list when passed as a flag")
        .secret(),
    set("session_token", Text, "", Connection, "for temporary credentials").secret(),
    set("anonymous", Bool, "false", Connection, "send unsigned requests"),
    set(
        "path_style",
        Choice(&["auto", "true", "false"]),
        "auto",
        Connection,
        "auto, true or false; auto: on when an endpoint is set",
    ),
    set("bucket", Text, "", Connection, "open here; needed where listing buckets is denied"),
    set("prefix", Text, "", Connection, "prefix to open inside the bucket"),
    set(
        "access",
        Choice(&["read-only", "read-write"]),
        "read-only",
        Connection,
        "read-only or read-write; read-write allows deleting and uploading edits",
    )
    .user_only(),
    set("config_file", Text, "", Connection, "instead of ~/.aws/config").user_only(),
    set("credentials_file", Text, "", Connection, "instead of ~/.aws/credentials").user_only(),
    set("accelerate", Bool, "false", Connection, "S3 Transfer Acceleration"),
    set("dualstack", Bool, "false", Connection, "IPv6 endpoints"),
    set("fips", Bool, "false", Connection, "FIPS endpoints"),
    set("request_payer", Bool, "false", Connection, "accept charges for requester-pays buckets").user_only(),
    set("ca_bundle", Text, "", Transport, "PEM file trusted in addition to the system roots").user_only(),
    set("connect_timeout", int(1, 3600), "10", Transport, "seconds"),
    set("read_timeout", int(1, 3600), "30", Transport, "seconds until the first response byte"),
    set("max_attempts", int(1, 20), "3", Transport, "including the first"),
    set("download_dir", Text, "", App, "prefilled in the download prompt; empty: working directory")
        .user_only(),
    set("download_concurrency", int(1, 64), "4", App, "objects downloaded at once"),
    set("editor", Text, "", App, "command that opens a file; empty: VISUAL, then EDITOR, then vi")
        .user_only(),
    set(
        "edit_ask_bytes",
        int(0, 1_099_511_627_776),
        "10485760",
        App,
        "objects larger than this ask before they are downloaded for the editor",
    ),
    set(
        "preview_bytes",
        int(1024, 16_777_216),
        "262144",
        App,
        "read from the start of an object for its preview",
    ),
    set(
        "list_limit",
        int(1000, 1_000_000),
        "10000",
        App,
        "entries loaded up front; scrolling to the end loads more",
    ),
    set(
        "find_limit",
        int(1000, 10_000_000),
        "100000",
        App,
        "rows F keeps; the search stops there and says so",
    ),
    set(
        "presign_ttl",
        Choice(&["15m", "1h", "12h", "1d", "7d"]),
        "1h",
        App,
        "15m, 1h, 12h, 1d or 7d; how long a copied presigned URL works",
    ),
    set("sort", Choice(&["name", "size", "modified"]), "name", App, "name, size or modified"),
    set("reverse", Bool, "false", App, "reverse the sort"),
    set("wrap", Bool, "true", App, "wrap long preview lines"),
    set("transition", int(0, 1000), "200", App, "milliseconds the columns slide on h and l; 0: instant"),
    set("theme", Text, "seek-dark", App, "a built-in or [themes.*] name; ctrl-t lists them"),
    set("background", Text, "theme", App, "theme, terminal or #rrggbb"),
    set(
        "glyphs",
        Choice(&["nerd", "unicode", "ascii"]),
        "nerd",
        App,
        "nerd, unicode or ascii; without a Nerd Font pick unicode",
    ),
    set("mouse", Bool, "true", App, "capture the mouse; hold Shift to select text"),
];

pub fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}
