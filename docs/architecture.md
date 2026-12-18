# Architecture

`update(Msg) -> Vec<Effect>` is pure (`app.rs`). `run.rs` interprets effects;
every result comes back as a `Msg`. `ui.rs` draws and decides nothing;
`layout.rs` is the geometry both sides compute from the terminal size.

| Module | Owns |
|---|---|
| `settings.rs` | every setting, once: flag, env, TOML key, example, dump |
| `config.rs` | layers, diagnostics, which credentials win |
| `keys.rs` | the one key table |
| `s3.rs` | AWS SDK: listing, ranged reads, download plans, downloads, uploads |
| `bookmark.rs` | bookmarks per connection, and where each is listed |
| `bucket.rs` | a bucket's settings as Info rows |
| `location.rs` | URIs, and the mapping of keys to local paths |
| `preview.rs` | bytes to styled lines |
| `stats.rs` | totals over listed objects |
| `pager.rs` | the preview's cursor, selection, search and scroll |
| `theme.rs` | roles and palettes |

## Decisions

- **Read-only by default.** The writes are `Store::delete` and
  `Store::upload`, which refuse unless the connection has
  `access = "read-write"`. `access` is per
  connection and user-only: a picked connection does not inherit it, and a
  project file cannot grant it.
- **A deletion is listed before it is confirmed.** `d` opens the dialog at
  once and `Effect::Survey` fills in the keys below prefixes; `y` sends
  exactly those keys, in DeleteObjects batches of a round size (10, 20, …
  100, 200, … up to the API's 1000) aiming for 20 progress steps. Each batch carries a
  Content-MD5 beside the SDK's CRC32: Outscale rejects it without one.
- **An edit is a private copy, uploaded only if changed and confirmed.** It
  downloads whole into a `tempfile` directory (0700), read-only on a read-only
  connection. `run.rs` hands the terminal over: the input thread parks behind
  a gate before the editor starts, so it reads no keys meant for it. The
  editor runs as git runs it, `sh -c '<editor> "$@"'`; an MD5 before and after
  decides whether anything changed. The upload sends `If-Match` with the
  ETag read at download, after a HEAD that checks it (servers without
  conditional writes get only the HEAD), and copies the object's headers,
  metadata and tags, so a PutObject does not strip them. Lock settings follow
  the bucket's default. A copy not uploaded is kept and its path shown.
- **A copied URL is built, not asked for**: virtual-hosted unless path style
  is set or the bucket has a dot, as the console shows it. Version IDs are the
  one copy that sends requests: a HEAD per object, eight at a time.
- **Presigned URLs are signed with one resolution of the credentials**, held
  as static keys for the signing, so their expiry is the URLs' and a shorter
  life than asked for can be reported. Only GET: seeek grants no writes.
- **Stale results are dropped by number.** Connections carry an epoch,
  listings and previews a request id.
- **Slides count frames, not time**: the runtime sends `Msg::Frame` every
  16 ms while one runs, so `app.rs` stays clock-free; `transition` 0 skips it.
- **Bucket settings are read side by side**, one Get call each, and fail one
  by one: a code meaning "never set" reads as `none`, a refusal as
  `not allowed`, so a narrow IAM role still gets the rest.
- **Info keeps totals, not keys**: distinct extensions are capped, so memory
  does not grow with the listing. One scan runs at a time.
- **A search keeps rows, up to `find_limit`.** `F` lists below the location
  without a delimiter and derives the folder rows from the keys. It runs on
  after the results are left and is kept for `F` at the same place. Whatever
  ends it short (the limit, `ctrl-k`, an error) stays in the list's title and
  the status line: results that look complete must be.
- **Bookmarks live in memory**: nothing is written, so they end with the
  process. A bookmark is a row, not a location: a jump opens the listing that
  shows it with the cursor on it, so a folder's bookmark lands beside it.
- **Previews are bounded and debounced**: `preview_bytes` from the start of the
  object, 120 ms after the cursor rests.
  Its headers fill the Info tab; tags cost a GetObjectTagging only when the
  tag count is not zero, and an archived object, which GetObject refuses, a
  HeadObject.
- **Object content and keys are hostile.** Text passes `text::clean` before it
  is drawn; keys pass `location::relative_path` before they become paths.
- **Downloads go through a temporary sibling** renamed at the end; a drop guard
  removes it, cancellation included.
- **A picked connection inherits nothing but transport settings**, so one
  endpoint never sees another's credentials. It applies to `C`; a connection
  selected at startup is a layer like any other.
- **Project files are fenced**: no secrets, no credential file paths
  (`credential_process` runs commands), no TLS or billing settings.
- **A named profile bypasses the SDK's default chain**, which would prefer
  `AWS_ACCESS_KEY_ID`.
