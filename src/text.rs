use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Control and bidi-override characters from a key or an object must not reach the terminal.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

pub fn width(text: &str) -> usize {
    text.graphemes(true).map(UnicodeWidthStr::width).sum()
}

pub fn truncate(text: &str, max: usize, marker: &str) -> String {
    if width(text) <= max {
        return text.to_owned();
    }
    let room = max.saturating_sub(width(marker));
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        used += UnicodeWidthStr::width(g);
        if used > room {
            break;
        }
        out += g;
    }
    if width(marker) <= max { out + marker } else { out }
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1023.5 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes}B")
    } else if value < 9.95 {
        format!("{value:.1}{}", UNITS[unit])
    } else {
        format!("{value:.0}{}", UNITS[unit])
    }
}

/// In its largest whole unit, rounded down: `23m`, `6d`.
pub fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// `1,234,567`.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// UTC, `2026-01-31 12:34`. Days-to-date after Hinnant's `civil_from_days`.
pub fn date(secs: i64) -> String {
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let t = secs.rem_euclid(86_400);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", t / 3600, t / 60 % 60)
}

pub fn shell(arg: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// A one-line editor; the cursor is a byte offset on a grapheme boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Input {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_owned(), cursor: text.len() }
    }

    pub fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    fn before(&self) -> usize {
        self.text[..self.cursor].grapheme_indices(true).next_back().map_or(0, |g| g.0)
    }

    fn after(&self) -> usize {
        self.text[self.cursor..].graphemes(true).next().map_or(self.cursor, |g| self.cursor + g.len())
    }

    pub fn left(&mut self) {
        self.cursor = self.before();
    }

    pub fn right(&mut self) {
        self.cursor = self.after();
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.len();
    }

    pub fn backspace(&mut self) {
        let at = self.before();
        self.text.replace_range(at..self.cursor, "");
        self.cursor = at;
    }

    pub fn delete(&mut self) {
        let to = self.after();
        self.text.replace_range(self.cursor..to, "");
    }

    /// To the previous path separator or space.
    pub fn delete_word(&mut self) {
        let head = self.text[..self.cursor].trim_end_matches(['/', ' ']);
        let at = head.rfind(['/', ' ']).map_or(0, |i| i + 1);
        self.text.replace_range(at..self.cursor, "");
        self.cursor = at;
    }

    pub fn clear_left(&mut self) {
        self.text.replace_range(..self.cursor, "");
        self.cursor = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(
            [0, 1023, 1024, 10_240, 1 << 20, 1_048_300].map(size),
            ["0B", "1023B", "1.0K", "10K", "1.0M", "1.0M"]
        );
        assert_eq!([59, 60, 3599, 3600, 86_400, 604_800].map(span), ["59s", "1m", "59m", "1h", "1d", "7d"]);
        assert_eq!([0, 999, 1000, 1_234_567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
        assert_eq!(date(0), "1970-01-01 00:00");
        assert_eq!(date(951_827_696), "2000-02-29 12:34");
        assert_eq!(shell("a b'c"), r"'a b'\''c'");
    }

    #[test]
    fn truncates_by_cell_on_grapheme_boundaries() {
        assert_eq!(truncate("日本語", 5, "…"), "日本…");
        assert_eq!(truncate("e\u{301}abc", 2, "…"), "e\u{301}…");
        assert_eq!(truncate("abc", 0, "…"), "");
    }

    #[test]
    fn escape_sequences_are_defused() {
        assert_eq!(clean("a\u{1b}[31m\u{202e}"), "a\u{fffd}[31m\u{fffd}");
    }

    #[test]
    fn edits_whole_graphemes() {
        let mut i = Input::new("a/e\u{301}");
        i.backspace();
        assert_eq!(i.text, "a/");
        i.insert("b/c\n");
        i.delete_word();
        assert_eq!((i.text.as_str(), i.cursor), ("a/b/", 4));
        i.home();
        i.delete();
        i.right();
        i.clear_left();
        assert_eq!(i.text, "b/");
    }
}
