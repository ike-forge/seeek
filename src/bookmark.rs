//! Entries kept for the session, per connection, walked in the order they were added.

use std::collections::BTreeMap;

use crate::location::Location;

/// A bucket has an empty key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub bucket: String,
    pub key: String,
}

impl Bookmark {
    /// The listing that shows it, and its key there.
    pub fn place(&self) -> (Location, &str) {
        if self.key.is_empty() {
            return (Location::default(), &self.bucket);
        }
        let inner = self.key.strip_suffix('/').unwrap_or(&self.key);
        let dir = inner.rfind('/').map_or("", |i| &self.key[..=i]);
        (Location::new(&self.bucket, dir), &self.key)
    }

    /// The last segment, as the listing names it.
    pub fn name(&self) -> &str {
        let (_, key) = self.place();
        let inner = key.strip_suffix('/').unwrap_or(key);
        inner.rfind('/').map_or(key, |i| &key[i + 1..])
    }

    pub fn uri(&self) -> String {
        format!("s3://{}/{}", self.bucket, self.key)
    }
}

#[derive(Debug, Default)]
struct Ring {
    list: Vec<Bookmark>,
    last: usize,
}

#[derive(Debug, Default)]
pub struct Bookmarks {
    rings: BTreeMap<String, Ring>,
    current: String,
}

impl Bookmarks {
    /// Makes the bookmarks of `connection` the ones the other methods act on.
    pub fn select(&mut self, connection: String) {
        self.current = connection;
    }

    fn ring(&self) -> Option<&Ring> {
        self.rings.get(&self.current)
    }

    pub fn len(&self) -> usize {
        self.ring().map_or(0, |r| r.list.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Position from 0.
    pub fn index(&self, bucket: &str, key: &str) -> Option<usize> {
        self.ring()?.list.iter().position(|b| b.bucket == bucket && b.key == key)
    }

    /// Adds `bookmark` at the end, or removes it; true when added.
    pub fn toggle(&mut self, bookmark: Bookmark) -> bool {
        let ring = self.rings.entry(self.current.clone()).or_default();
        if let Some(i) = ring.list.iter().position(|b| *b == bookmark) {
            ring.list.remove(i);
            ring.last = ring.last.min(ring.list.len().saturating_sub(1));
            return false;
        }
        ring.list.push(bookmark);
        ring.last = ring.list.len() - 1;
        true
    }

    /// From a bookmark, the next or previous one, wrapping; from elsewhere,
    /// the one last reached.
    pub fn step(&mut self, from: Option<usize>, forward: bool) -> Option<(usize, Bookmark)> {
        let ring = self.rings.get_mut(&self.current)?;
        let n = ring.list.len();
        if n == 0 {
            return None;
        }
        let i = match from {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None => ring.last.min(n - 1),
        };
        ring.last = i;
        Some((i, ring.list[i].clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(bucket: &str, key: &str) -> Bookmark {
        Bookmark { bucket: bucket.into(), key: key.into() }
    }

    #[test]
    fn a_bookmark_is_found_in_its_parent() {
        assert_eq!(mark("b", "p/q/f.csv").place(), (Location::new("b", "p/q/"), "p/q/f.csv"));
        assert_eq!(mark("b", "p/q/").place(), (Location::new("b", "p/"), "p/q/"));
        assert_eq!(mark("b", "f.csv").place(), (Location::new("b", ""), "f.csv"));
        assert_eq!(mark("b", "").place(), (Location::default(), "b"));
        assert_eq!(mark("b", "p/q/").name(), "q/");
        assert_eq!(mark("b", "p/f.csv").name(), "f.csv");
        assert_eq!(mark("b", "").name(), "b");
    }

    #[test]
    fn steps_wrap_and_start_from_the_last_reached() {
        let mut marks = Bookmarks::default();
        marks.select("one".into());
        assert_eq!(marks.step(None, false), None);
        assert!(marks.toggle(mark("b", "p/a")));
        assert!(marks.toggle(mark("b", "q/a")));
        assert!(marks.toggle(mark("b", "r/a")));
        assert_eq!(marks.step(None, false).unwrap().0, 2);
        assert_eq!(marks.step(Some(0), false).unwrap().0, 2);
        assert_eq!(marks.step(Some(2), true).unwrap().0, 0);
        assert_eq!(marks.step(None, true).unwrap().0, 0);
        assert!(!marks.toggle(mark("b", "p/a")));
        assert_eq!(marks.step(None, true).unwrap().1, mark("b", "q/a"));
        assert_eq!(marks.index("b", "r/a"), Some(1));

        marks.select("two".into());
        assert!(marks.is_empty());
        marks.select("one".into());
        assert_eq!(marks.len(), 2);
    }
}
