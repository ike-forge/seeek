//! Roles to colours. Own themes are contrast-tested; ported ones keep their
//! authors' hex values.

use std::collections::BTreeMap;

use ratatui::style::{Color, Modifier, Style};

pub fn hex(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

macro_rules! roles {
    ($($role:ident),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Palette { $(pub $role: u32),* }

        pub const ROLES: &[&str] = &[$(stringify!($role)),*];

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[allow(non_camel_case_types, reason = "variants are the config's role names")]
        pub enum Role { $($role),* }

        impl Palette {
            pub const fn get(&self, role: Role) -> u32 {
                match role { $(Role::$role => self.$role),* }
            }

            fn set(&mut self, name: &str, value: u32) -> bool {
                match name { $(stringify!($role) => self.$role = value,)* _ => return false }
                true
            }

            #[cfg(test)]
            fn all(&self) -> Vec<(&'static str, u32)> {
                vec![$((stringify!($role), self.$role)),*]
            }
        }
    };
}

roles! {
    background, surface, selection, marked_bg, match_bg, border, border_focused,
    text, text_dim, text_faint, accent, shortcut, success, warning, error, info,
    bucket, prefix, object, marked,
    keyword, string, number, comment, function, heading, link,
}

const SEEK_DARK: Palette = Palette {
    background: 0x141b22,
    surface: 0x1a232c,
    selection: 0x2a3b4c,
    marked_bg: 0x22303c,
    match_bg: 0x4a3d14,
    border: 0x4d5f70,
    border_focused: 0x5fd0c5,
    text: 0xe6edf3,
    text_dim: 0xb9c6d2,
    text_faint: 0xa0b0be,
    accent: 0x5fd0c5,
    shortcut: 0xf5b971,
    success: 0x8fd694,
    warning: 0xe8c860,
    error: 0xffa39a,
    info: 0x84c9f5,
    bucket: 0xf5b971,
    prefix: 0x84c9f5,
    object: 0xe6edf3,
    marked: 0xe8c860,
    keyword: 0xd4b0f7,
    string: 0x9edc9a,
    number: 0xf5b971,
    comment: 0xa0b0be,
    function: 0x84c9f5,
    heading: 0x5fd0c5,
    link: 0x84c9f5,
};

const SEEK_LIGHT: Palette = Palette {
    background: 0xf7fafb,
    surface: 0xeff4f6,
    selection: 0xdbe9ef,
    marked_bg: 0xe8f1f4,
    match_bg: 0xf7ebbd,
    border: 0xa5b5c1,
    border_focused: 0x00665e,
    text: 0x1d262e,
    text_dim: 0x42505c,
    text_faint: 0x536370,
    accent: 0x00625b,
    shortcut: 0x7d4600,
    success: 0x1c6127,
    warning: 0x6b5000,
    error: 0x9c2b22,
    info: 0x085d8c,
    bucket: 0x7d4600,
    prefix: 0x085d8c,
    object: 0x1d262e,
    marked: 0x6b5000,
    keyword: 0x69379b,
    string: 0x1c6127,
    number: 0x7d4600,
    comment: 0x536370,
    function: 0x085d8c,
    heading: 0x00625b,
    link: 0x085d8c,
};

/// Catppuccin's roles, in the order the flavour tables list them.
const fn catppuccin(c: [u32; 16]) -> Palette {
    let [
        base,
        mantle,
        surface0,
        surface1,
        overlay1,
        subtext0,
        subtext1,
        text,
        yellow,
        teal,
        mauve,
        blue,
        sky,
        peach,
        green,
        red,
    ] = c;
    Palette {
        background: base,
        surface: mantle,
        selection: surface1,
        marked_bg: surface0,
        match_bg: surface1,
        border: surface1,
        border_focused: blue,
        text,
        text_dim: subtext1,
        text_faint: subtext0,
        accent: teal,
        shortcut: yellow,
        success: green,
        warning: yellow,
        error: red,
        info: sky,
        bucket: peach,
        prefix: blue,
        object: text,
        marked: yellow,
        keyword: mauve,
        string: green,
        number: peach,
        comment: overlay1,
        function: blue,
        heading: mauve,
        link: sky,
    }
}

const LATTE: Palette = catppuccin([
    0xeff1f5, 0xe6e9ef, 0xccd0da, 0xbcc0cc, 0x8c8fa1, 0x6c6f85, 0x5c5f77, 0x4c4f69, 0xdf8e1d, 0x179299,
    0x8839ef, 0x1e66f5, 0x04a5e5, 0xfe640b, 0x40a02b, 0xd20f39,
]);
const FRAPPE: Palette = catppuccin([
    0x303446, 0x292c3c, 0x414559, 0x51576d, 0x838ba7, 0xa5adce, 0xb5bfe2, 0xc6d0f5, 0xe5c890, 0x81c8be,
    0xca9ee6, 0x8caaee, 0x99d1db, 0xef9f76, 0xa6d189, 0xe78284,
]);
const MACCHIATO: Palette = catppuccin([
    0x24273a, 0x1e2030, 0x363a4f, 0x494d64, 0x8087a2, 0xa5adcb, 0xb8c0e0, 0xcad3f5, 0xeed49f, 0x8bd5ca,
    0xc6a0f6, 0x8aadf4, 0x91d7e3, 0xf5a97f, 0xa6da95, 0xed8796,
]);
const MOCHA: Palette = catppuccin([
    0x1e1e2e, 0x181825, 0x313244, 0x45475a, 0x7f849c, 0xa6adc8, 0xbac2de, 0xcdd6f4, 0xf9e2af, 0x94e2d5,
    0xcba6f7, 0x89b4fa, 0x89dceb, 0xfab387, 0xa6e3a1, 0xf38ba8,
]);

const fn solarized(base: u32, highlight: u32, text: u32, dim: u32, faint: u32) -> Palette {
    Palette {
        background: base,
        surface: highlight,
        selection: highlight,
        marked_bg: highlight,
        match_bg: highlight,
        border: faint,
        border_focused: 0x268bd2,
        text,
        text_dim: dim,
        text_faint: faint,
        accent: 0x2aa198,
        shortcut: 0xb58900,
        success: 0x859900,
        warning: 0xb58900,
        error: 0xdc322f,
        info: 0x268bd2,
        bucket: 0xcb4b16,
        prefix: 0x268bd2,
        object: text,
        marked: 0xb58900,
        keyword: 0x859900,
        string: 0x2aa198,
        number: 0xd33682,
        comment: faint,
        function: 0x268bd2,
        heading: 0xcb4b16,
        link: 0x6c71c4,
    }
}

const DRACULA: Palette = Palette {
    background: 0x282a36,
    surface: 0x282a36,
    selection: 0x44475a,
    marked_bg: 0x44475a,
    match_bg: 0x44475a,
    border: 0x6272a4,
    border_focused: 0xbd93f9,
    text: 0xf8f8f2,
    text_dim: 0xf8f8f2,
    text_faint: 0x6272a4,
    accent: 0xbd93f9,
    shortcut: 0xf1fa8c,
    success: 0x50fa7b,
    warning: 0xffb86c,
    error: 0xff5555,
    info: 0x8be9fd,
    bucket: 0xffb86c,
    prefix: 0x8be9fd,
    object: 0xf8f8f2,
    marked: 0xf1fa8c,
    keyword: 0xff79c6,
    string: 0xf1fa8c,
    number: 0xbd93f9,
    comment: 0x6272a4,
    function: 0x50fa7b,
    heading: 0xbd93f9,
    link: 0x8be9fd,
};

const OWN: &[(&str, Palette)] = &[("seek-dark", SEEK_DARK), ("seek-light", SEEK_LIGHT)];
const PORTED: &[(&str, Palette)] = &[
    ("catppuccin-latte", LATTE),
    ("catppuccin-frappe", FRAPPE),
    ("catppuccin-macchiato", MACCHIATO),
    ("catppuccin-mocha", MOCHA),
    ("solarized-dark", solarized(0x002b36, 0x073642, 0x93a1a1, 0x839496, 0x586e75)),
    ("solarized-light", solarized(0xfdf6e3, 0xeee8d5, 0x586e75, 0x657b83, 0x93a1a1)),
    ("dracula", DRACULA),
];

/// Built-ins first, then the user's.
pub fn catalogue(
    user: &BTreeMap<String, BTreeMap<String, String>>,
    notes: &mut Vec<String>,
) -> Vec<(String, Palette)> {
    let mut all: Vec<(String, Palette)> =
        OWN.iter().chain(PORTED).map(|(n, p)| ((*n).to_owned(), *p)).collect();
    'themes: for (name, roles) in user {
        if all.iter().any(|t| t.0 == *name) {
            notes.push(format!("theme {name}: the name is taken; dropped"));
            continue;
        }
        let parent = roles.get("extends").map_or("seek-dark", String::as_str);
        let Some(mut palette) = OWN.iter().chain(PORTED).find(|t| t.0 == parent).map(|t| t.1) else {
            notes.push(format!("theme {name}: extends unknown {parent:?}; dropped"));
            continue;
        };
        for (role, value) in roles.iter().filter(|r| r.0 != "extends") {
            let Some(color) = hex(value) else {
                notes.push(format!("theme {name}: {role} is not #rrggbb; theme dropped"));
                continue 'themes;
            };
            if !palette.set(role, color) {
                notes.push(format!("theme {name}: unknown role {role}; ignored"));
            }
        }
        all.push((name.clone(), palette));
    }
    all
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Indexed,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ground {
    Theme,
    Terminal,
    Fixed(u32),
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub palette: Palette,
    pub depth: Depth,
    pub ground: Ground,
}

impl Theme {
    fn color(&self, value: u32) -> Color {
        let [_, r, g, b] = value.to_be_bytes();
        match self.depth {
            Depth::True => Color::Rgb(r, g, b),
            Depth::None => Color::Reset,
            Depth::Indexed => {
                let level = |v: u8| {
                    if v < 48 {
                        0
                    } else if v < 115 {
                        1
                    } else {
                        (v - 35) / 40
                    }
                };
                Color::Indexed(16 + 36 * level(r) + 6 * level(g) + level(b))
            }
        }
    }

    pub fn base(&self) -> Style {
        let style = Style::new().fg(self.color(self.palette.text));
        match self.ground {
            Ground::Theme => style.bg(self.color(self.palette.background)),
            Ground::Terminal => style,
            Ground::Fixed(value) => style.bg(self.color(value)),
        }
    }

    pub fn fg(&self, role: Role) -> Style {
        Style::new().fg(self.color(self.palette.get(role)))
    }

    pub fn wash_ground(&self) -> Style {
        Style::new().bg(self.color(self.palette.surface))
    }

    /// Background only, so a row keeps its colours. Without colour, reversed.
    pub fn wash(&self, role: Role) -> Style {
        if self.depth == Depth::None {
            let modifier = if role == Role::selection { Modifier::REVERSED } else { Modifier::UNDERLINED };
            return Style::new().add_modifier(modifier);
        }
        Style::new().bg(self.color(self.palette.get(role)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(value: u32) -> f64 {
        let [_, r, g, b] = value.to_be_bytes();
        let channel = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    fn ratio(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn own_themes_read_on_every_ground() {
        const GROUNDS: [&str; 5] = ["background", "surface", "selection", "marked_bg", "match_bg"];
        for (name, p) in OWN {
            for (role, color) in p.all() {
                for (ground, under) in p.all().into_iter().filter(|g| GROUNDS.contains(&g.0)) {
                    let floor = match role {
                        _ if GROUNDS.contains(&role) => continue,
                        "border" | "border_focused" if ground != "background" => continue,
                        "border" => 1.8,
                        "border_focused" => 3.0,
                        _ => 4.5,
                    };
                    let got = ratio(color, under);
                    assert!(got >= floor, "{name}: {role} on {ground} is {got:.2}");
                }
            }
            let tiers = [p.text, p.text_dim, p.text_faint].map(|c| ratio(c, p.background));
            assert!(tiers[0] > tiers[1] * 1.2 && tiers[1] > tiers[2] * 1.15, "{name}: {tiers:?}");
            assert!(p.shortcut != p.border_focused && p.shortcut != p.text_dim);
        }
    }

    #[test]
    fn a_partial_theme_inherits_and_a_bad_one_is_dropped() {
        let theme =
            |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let user = BTreeMap::from([
            ("mine".to_owned(), theme(&[("extends", "dracula"), ("text", "#010203")])),
            ("broken".to_owned(), theme(&[("text", "red")])),
        ]);
        let mut notes = Vec::new();
        let all = catalogue(&user, &mut notes);
        let mine = all.iter().find(|t| t.0 == "mine").unwrap().1;
        assert_eq!((mine.text, mine.border), (0x010203, DRACULA.border));
        assert!(all.iter().all(|t| t.0 != "broken"));
        assert_eq!(notes.len(), 1);
    }
}
