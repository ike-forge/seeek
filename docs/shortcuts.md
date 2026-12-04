# Shortcuts

`src/keys.rs` is the table; this is its rationale. A test fails on a key bound
twice.

| Key | Action | Rule |
|---|---|---|
| `j` `k` `g` `G` `ctrl-d` `ctrl-u`, arrows, `Home` `End` `PageUp` `PageDown` | move | vim |
| `h` `Backspace` / `l` `Enter` | parent / open; in the preview, left / right | yazi, vim; only a text object is entered |
| `w`, `ctrl-e` | download | vim's write; `ctrl-e` is LazyDB's export |
| `Space`, `v` `V` | mark, visual range; in the preview, select characters, lines | yazi, vim |
| `w` `b` `e` `0` `$` | in the preview: by word, to the line's ends | vim |
| `i` `I` | statistics of the entry or marks / of the open location | free (IntelliJ's `ctrl-i` arrives as `Tab`); shifted is the stronger variant |
| `y` | yank the `s3://` URI; in the log, the line; in the preview, the selection, else the line. Spends marks and range, flashes what it took; a zoomed preview hides the rows, so a URI yank toasts there | vim |
| `/` | filter the list (fuzzy: `scor nvi` keeps `scoring-nvidia-…`), search the pickers, and the preview incrementally | vim |
| `n` `N` | next / previous match | vim |
| `s` `S` | sort by name, size, modified / reverse | LazyDB; shifted is the stronger variant |
| `r` | refresh | LazyGit |
| `[` `]` | Preview, Raw, Info | LazyGit |
| `J` `K` | scroll the preview from the list | yazi |
| `z` | wrap lines | free |
| `+` | zoom the preview | LazyGit's screen mode |
| `c` | connections | see below |
| `ctrl-g` | go to a URI | free chord |
| `ctrl-o` | back | vim |
| `ctrl-t` | themes | shared vocabulary |
| `ctrl-x` | cancel downloads | free chord; `Esc` would stop them by accident |
| `L` `D` | command log, diagnostics | shifted: rare |
| `?`, `ctrl-p` | palette | shared vocabulary |
| `Esc` `q` `ctrl-c` | leave, quit, quit now | shared vocabulary |

## Deviations

- No panel numbers and no `Tab`: the columns are one path, left to right, and
  `h` `l` walk it. The preview takes focus only on text.
- In the focused preview `h` leaves only from column 0, `Esc` from anywhere
  (after the selection and the search), and `w` is a word motion: download is
  `ctrl-e` there.
- `j` `k` move by wrapped row, so a minified line stays reachable.
- A `y` without selection takes the line; there are no operators or counts.
- `[` `]` `J` `K` act on the preview from the list, as in yazi: it always shows
  the list's cursor row.
- `c` is connections, not create: seeek creates nothing.

## Deliberately unbound

- `d`, `a`, `e`, `R`, `u`: seeek never writes to S3.
- `:`: there are no commands.
- `x`: the palette already lists every action.
- `ctrl-a`, `ctrl-b`, `ctrl-s`, `ctrl-q`, `ctrl-z`: the terminal's.

## Budget

- Letters free: `a d f m o p t u x`; `b e` only outside the preview
- Shifted free: `A B C E F H M O P Q R T U W X Y Z`
- Chords free: `f k l n r v y`; `ctrl-u` and `ctrl-w` edit inside text input
