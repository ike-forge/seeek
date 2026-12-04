//! Totals over the objects below a prefix or bucket; no keys are kept.

use std::collections::BTreeMap;

use crate::text::{clean, date, grouped, size};

/// Distinct extensions held; keys can make up any number of them.
const TYPES: usize = 200;
const TOP: usize = 8;
const OTHER: &str = "other";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub objects: u64,
    pub bytes: u64,
}

impl Tally {
    fn add(&mut self, other: Self) {
        self.objects += other.objects;
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub total: Tally,
    pub largest: u64,
    pub oldest: Option<i64>,
    pub newest: Option<i64>,
    pub classes: BTreeMap<String, Tally>,
    pub types: BTreeMap<String, Tally>,
}

impl Stats {
    pub fn add(&mut self, key: &str, bytes: u64, modified: Option<i64>, class: &str) {
        // Directory markers.
        if bytes == 0 && key.ends_with('/') {
            return;
        }
        let one = Tally { objects: 1, bytes };
        self.total.add(one);
        self.largest = self.largest.max(bytes);
        self.oldest = self.oldest.into_iter().chain(modified).min();
        self.newest = self.newest.max(modified);
        // S3 leaves the class out for standard objects on some calls.
        let class = if class.is_empty() { "STANDARD" } else { class };
        self.classes.entry(clean(class)).or_default().add(one);
        let mut kind = extension(key);
        if self.types.len() >= TYPES && !self.types.contains_key(&kind) {
            kind = OTHER.into();
        }
        self.types.entry(kind).or_default().add(one);
    }

    /// Label and value; a blank pair separates the blocks.
    pub fn report(&self) -> Vec<(String, String)> {
        let row = |label: &str, value: String| (label.to_owned(), value);
        let Tally { objects, bytes } = self.total;
        let mut out = vec![
            row("objects", grouped(objects)),
            row("size", format!("{} ({} B)", size(bytes), grouped(bytes))),
        ];
        if objects == 0 {
            return out;
        }
        out.push(row("average", size(bytes / objects)));
        out.push(row("largest", size(self.largest)));
        for (label, when) in [("oldest", self.oldest), ("newest", self.newest)] {
            if let Some(when) = when {
                out.push(row(label, format!("{} UTC", date(when))));
            }
        }
        let share = |t: &Tally| {
            let s = if t.objects == 1 { "" } else { "s" };
            format!("{:>6}  {} object{s}", size(t.bytes), grouped(t.objects))
        };
        out.extend([row("", String::new()), row("storage class", String::new())]);
        out.extend(by_size(&self.classes).into_iter().map(|(name, t)| (format!(" {name}"), share(&t))));
        out.extend([row("", String::new()), row("type", String::new())]);
        let mut types = by_size(&self.types);
        if types.len() > TOP {
            let rest = types.split_off(TOP).into_iter().fold(Tally::default(), |mut sum, (_, t)| {
                sum.add(t);
                sum
            });
            types.push(("the rest".into(), rest));
        }
        out.extend(types.into_iter().map(|(name, t)| (format!(" {name}"), share(&t))));
        out
    }
}

fn by_size(map: &BTreeMap<String, Tally>) -> Vec<(String, Tally)> {
    let mut rows: Vec<_> = map.iter().map(|(k, v)| (k.clone(), *v)).collect();
    rows.sort_by_key(|(_, t)| std::cmp::Reverse((t.bytes, t.objects)));
    rows
}

/// `.gz`, lower case; what does not look like an extension counts as none.
fn extension(key: &str) -> String {
    let name = key.rsplit('/').next().unwrap_or(key);
    match name.rsplit_once('.') {
        Some((stem, e))
            if !stem.is_empty()
                && (1..=8).contains(&e.len())
                && e.bytes().all(|b| b.is_ascii_alphanumeric())
                && e.bytes().any(|b| b.is_ascii_alphabetic()) =>
        {
            format!(".{}", e.to_ascii_lowercase())
        }
        _ => "no extension".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_without_markers() {
        let mut s = Stats::default();
        s.add("a/", 0, Some(1), "");
        s.add("a/x.CSV", 10, Some(20), "");
        s.add("a/.env", 30, Some(5), "GLACIER");
        s.add("a/log.2026", 2, None, "STANDARD");
        assert_eq!(s.total, Tally { objects: 3, bytes: 42 });
        assert_eq!((s.largest, s.oldest, s.newest), (30, Some(5), Some(20)));
        assert_eq!(s.classes["STANDARD"], Tally { objects: 2, bytes: 12 });
        assert_eq!(s.types.keys().collect::<Vec<_>>(), [".csv", "no extension"]);
    }

    #[test]
    fn extensions_are_bounded() {
        let mut s = Stats::default();
        for i in 0..1000 {
            s.add(&format!("f.x{i}"), 1, None, "");
        }
        assert_eq!(s.types.len(), TYPES + 1);
        assert_eq!(s.types[OTHER].objects, 800);
        assert_eq!(s.report().iter().filter(|r| r.0.starts_with(" .") || r.0 == " the rest").count(), TOP);
    }
}
