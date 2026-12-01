# Shortcuts

`src/keys.rs` is the table; this is its rationale. A test fails on a key bound
twice.

| Key | Action | Rule |
|---|---|---|
| `j` `k` `g` `G` `ctrl-d` `ctrl-u`, arrows, `Home` `End` `PageUp` `PageDown` | move | vim |
| `h` `Backspace` / `l` `Enter` | parent / open | yazi; an object opens its preview |
| `w`, `ctrl-e` | download | vim's write; `ctrl-e` is LazyDB's export |
| `Space`, `v` | mark, visual range | yazi, vim |
| `y` | copy the `s3://` URI; in the log, the line | vim |
| `/` | filter the list, search the preview | vim |
| `n` `N` | next / previous match | vim |
| `s` `S` | sort by name, size, modified / reverse | LazyDB; shifted is the stronger variant |
| `r` | refresh | LazyGit |
| `[` `]` | Preview, Raw, Info | LazyGit |
| `J` `K` | scroll the preview from the list | yazi |
| `z` | wrap lines | free |
| `+` | zoom the preview | LazyGit's screen mode |
| `c` | connections | see below |
| `1` `2` `Tab` | focus a panel | LazyGit |
| `ctrl-g` | go to a URI | free chord |
| `ctrl-o` | back | vim |
| `ctrl-t` | themes | shared vocabulary |
| `ctrl-x` | cancel downloads | free chord; `Esc` would stop them by accident |
| `L` `D` | command log, diagnostics | shifted: rare |
| `?`, `ctrl-p` | palette | shared vocabulary |
| `Esc` `q` `ctrl-c` | leave, quit, quit now | shared vocabulary |

## Deviations

- The parent column has no number: it is context and never takes focus.
- `[` `]` `J` `K` act on the preview from the list, as in yazi: it always shows
  the list's cursor row.
- `c` is connections, not create: s3ek creates nothing.

## Deliberately unbound

- `d`, `a`, `e`, `R`, `u`: s3ek never writes to S3.
- `:`: there are no commands.
- `x`: the palette already lists every action.
- `ctrl-a`, `ctrl-b`, `ctrl-s`, `ctrl-q`, `ctrl-z`: the terminal's.

## Budget

- Letters free: `a b d e f i m o p t u x`
- Shifted free: `A B C E F H I M O P Q R T U V W X Y Z`
- Chords free: `f k l n r v y`; `ctrl-u` and `ctrl-w` edit inside text input
