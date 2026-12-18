# Shortcuts

`src/keys.rs` is the table; this is its rationale. A test fails on a key bound
twice.

| Key | Action | Rule |
|---|---|---|
| `j` `k` `g` `G` `ctrl-d` `ctrl-u`, arrows, `Home` `End` `PageUp` `PageDown` | move | vim |
| `h` `Backspace` / `l` `Enter` | parent / open; in the preview, left / right | yazi, vim; only a text object is entered |
| `w` | download | vim's write |
| `e`, `ctrl-e` | open the text object in the editor; a change uploads on `y` | LazyGit's edit; `ctrl-e` where the preview takes `e` |
| `Space`, `v` `V` | mark, visual range; in the preview, select characters, lines | yazi, vim |
| `w` `b` `e` `0` `$` | in the preview: by word, to the line's ends | vim |
| `m` | bookmark the entry, or drop its bookmark; the icon turns to a bookmark in the shortcut colour, apart from marks' band | vim's mark, without a register: there are at most a handful |
| `ctrl-o` `Tab` | previous / next bookmark, wrapping; `ctrl-o` off a bookmark returns to the last one reached | vim's jumplist; terminals send `ctrl-i` as `Tab` |
| `d` | delete the entry or marks; asks `y`/`n`, defaulting to no; on a read-only connection, says so instead | vim, LazyGit |
| `i` `I` | statistics of the entry or marks / of the open location | free (IntelliJ's `ctrl-i` arrives as `Tab`); shifted is the stronger variant |
| `p` | in Info on a bucket: its policy; `Esc` goes back | free; a dialog button, like `y` there |
| `y` | open the copy menu: `y` URI, `u` URL, `a` ARN, `p` key, `n` name, `e` ETag, `v` version ID, `s` presigned URL, `h` `l` its lifetime; in the log, the line; in the preview, the selection, else the line. Spends marks and range, flashes what it took; a zoomed preview hides the rows, so it toasts there | vim, LazyGit's copy menu; `yy` keeps the URI one key away |
| `/` | filter the list (fuzzy: `scor nvi` keeps `scoring-nvidia-…`, the matched letters lit), search the pickers, and the preview incrementally | vim |
| `F` | find: every folder and object below the open location, one row each, the query matched against the path. `h` or `Esc` goes back; `F` there again shows the same results | free; the stronger `/`, whose own shift is the palette's `?` |
| `n` `N` | next / previous match | vim |
| `s` `S` | sort by name, size, modified / reverse | LazyDB; shifted is the stronger variant |
| `r` | refresh | LazyGit |
| `[` `]` | Preview, Raw, Info | LazyGit |
| `J` `K` | scroll the preview from the list | yazi |
| `W` | wrap lines | free |
| `z` | zoom the preview | LazyDB |
| `C` | connections | LazyDB |
| `ctrl-g` | go to a URI | free chord |
| `ctrl-t` | themes | shared vocabulary |
| `ctrl-k` | cancel downloads, deletions and searches | LazyDB; `Esc` would stop them by accident |
| `L` `D` | command log, diagnostics | shifted: rare |
| `?`, `ctrl-p` | palette | shared vocabulary |
| `Esc` `q` `ctrl-c` | leave, quit, quit now | shared vocabulary |

## Deviations

- No panel numbers, and `Tab` does not switch panels: the columns are one
  path, left to right, and `h` `l` walk it. The preview takes focus only on text; focused, it takes two
  columns and the list moves into the parent's.
- In the focused preview `h` leaves only from column 0, `Esc` from anywhere
  (after the selection and the search), and `w` and `e` are word motions: the
  editor is `ctrl-e` there, and download needs the list. `ctrl-s`, the obvious
  chord for it, is flow control.
- `j` `k` move by wrapped row, so a minified line stays reachable.
- A `y` without selection takes the line; there are no operators or counts.
- `[` `]` `J` `K` act on the preview from the list, as in yazi: it always shows
  the list's cursor row.
- `y` confirms a deletion, as in the quit prompt; the dialog opens on `d`
  itself, so a `y` meant as yank never meets it.

## Deliberately unbound

- `a`, `R`: seeek creates and renames nothing; it writes only deletions and edits.
- `u`: a deletion cannot be undone.
- `:`: there are no commands.
- `x`: the palette already lists every action.
- `ctrl-a`, `ctrl-b`, `ctrl-s`, `ctrl-q`, `ctrl-z`: the terminal's.

## Budget

- Letters free: `a c f o p t u x`; `b` only outside the preview
- Shifted free: `A B E H M O P Q R T U X Y Z`
- `Tab` free only inside text input, where it completes
- Chords free: `f l n r v x y`; `ctrl-u` and `ctrl-w` edit inside text input
