use std::path::{Component, Path, PathBuf};

/// An empty bucket is the account: the list of buckets.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    pub bucket: String,
    pub prefix: String,
}

impl Location {
    /// Accepts `s3://bucket/prefix`, `bucket/prefix`, `bucket` and the empty string.
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        let text = text.strip_prefix("s3://").unwrap_or(text);
        let (bucket, prefix) = text.split_once('/').unwrap_or((text, ""));
        Self::new(bucket, prefix)
    }

    /// A missing trailing delimiter is added.
    pub fn new(bucket: &str, prefix: &str) -> Self {
        let slash = if prefix.is_empty() || prefix.ends_with('/') { "" } else { "/" };
        Self {
            bucket: bucket.to_owned(),
            prefix: if bucket.is_empty() { String::new() } else { format!("{prefix}{slash}") },
        }
    }

    pub fn is_root(&self) -> bool {
        self.bucket.is_empty()
    }

    pub fn parent(&self) -> Option<Self> {
        if self.is_root() {
            return None;
        }
        let Some(inner) = self.prefix.strip_suffix('/') else {
            return Some(Self::default());
        };
        let cut = inner.rfind('/').map_or(0, |i| i + 1);
        Some(Self { bucket: self.bucket.clone(), prefix: inner[..cut].to_owned() })
    }

    /// The key of the entry in the parent that leads here.
    pub fn key_in_parent(&self) -> &str {
        if self.prefix.is_empty() { &self.bucket } else { &self.prefix }
    }

    pub fn uri(&self) -> String {
        format!("s3://{}{}{}", self.bucket, if self.is_root() { "" } else { "/" }, self.prefix)
    }
}

/// Where a key lands below a download directory. `None` for a key that has no
/// faithful local path, above all one that would leave the directory.
pub fn relative_path(key: &str) -> Option<PathBuf> {
    let safe = !key.contains('\0')
        && !(cfg!(windows) && key.contains(['\\', ':']))
        && key.split('/').all(|part| !matches!(part, "" | "." | ".."));
    let path = PathBuf::from(key);
    (safe && path.components().all(|c| matches!(c, Component::Normal(_)))).then_some(path)
}

pub fn expand(input: &str, home: Option<&Path>, cwd: &Path) -> PathBuf {
    let input = input.trim();
    match (input.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => cwd.join(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_spelling() {
        for (text, uri) in
            [("s3://b/a/c", "s3://b/a/c/"), ("b/a/", "s3://b/a/"), ("b", "s3://b/"), ("s3://", "s3://")]
        {
            assert_eq!(Location::parse(text).uri(), uri);
        }
    }

    #[test]
    fn parents_lead_back_to_the_account() {
        let mut at = Location::parse("b/a//c/");
        let mut seen = vec![];
        while let Some(up) = at.parent() {
            seen.push(up.uri());
            at = up;
        }
        assert_eq!(seen, ["s3://b/a//", "s3://b/a/", "s3://b/", "s3://"]);
    }

    #[test]
    fn keys_cannot_escape_the_download_directory() {
        for key in ["../x", "a/../../x", "/etc/passwd", "a//b", "..", "a/", "./a", "", "a\0"] {
            assert_eq!(relative_path(key), None, "{key:?}");
        }
        assert_eq!(relative_path("a/..b/c"), Some(PathBuf::from("a/..b/c")));
    }

    #[test]
    fn expands_home() {
        let (home, cwd) = (Path::new("/h"), Path::new("/w"));
        assert_eq!(expand("~/x", Some(home), cwd), Path::new("/h/x"));
        assert_eq!(expand("x", Some(home), cwd), Path::new("/w/x"));
        assert_eq!(expand("/x", Some(home), cwd), Path::new("/x"));
        assert_eq!(expand("~x", Some(home), cwd), Path::new("/w/~x"));
    }
}
