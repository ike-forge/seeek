# seeek

A terminal explorer for S3 and S3-compatible storage ("seek"): yazi's columns
and vim's motions. Browse, preview, download and read in your editor; delete
and upload an edit only where a connection is configured `read-write`.

## Install

```sh
brew install ike-forge/tap/seeek
```

From source, with Rust 1.97 or later and a C compiler (for `aws-lc-rs`):

```sh
cargo install --path . --locked
```

Icons need a Nerd Font; without one set `glyphs = "unicode"` (or `"ascii"`).

## Use

```sh
seeek                                  # the default AWS profile
seeek --profile work s3://bucket/path
seeek --endpoint http://localhost:9000 --access-key-id ... --secret-access-key ...
seeek --config=./minio.toml
```

`?` lists and searches every command with its key. See
[docs/shortcuts.md](docs/shortcuts.md).

- **Download** (`w`): the object, the prefix or bucket with everything below it,
  or the marked entries. The prompt is prefilled; `Tab` completes directories.
  Existing files are only replaced when confirmed.
- **Edit** (`e`, `ctrl-e` in the preview): a text object, downloaded whole into
  a private temporary directory and opened in `editor`, else `$VISUAL`, else
  `$EDITOR`, else `vi`. A GUI editor needs its wait flag (`code --wait`).
  Above `edit_ask_bytes` it asks first; `Esc` stops the download. Closed
  unchanged, the copy is removed. Changed, `y` uploads it over the object,
  keeping its type, metadata, tags, storage class and encryption, and only if
  the object has not changed since it was opened; otherwise the copy is kept
  and its path shown. On a read-only connection the file is read-only too.
- **Info** (`i`): object count, total, average and largest size, oldest and
  newest change, and totals per storage class and extension, for a prefix, a
  bucket or the marked entries; `I` for the open location. It lists everything
  below, a request per 1000 keys, shows totals as they grow beside a spinner and
  stops when closed. Old versions and unfinished multipart uploads are not counted.
  On a bucket it first lists its region, versioning, default encryption, object
  lock, public access block, policy and lifecycle rules; `p` shows the policy.
  A setting the credentials may not read says so in its row.
- **Copy** (`y`): a menu of the S3 URI (`y` again), the `https://` URL, the
  ARN, the key, the name, the ETag, the version ID or a presigned URL, a line
  per selected entry that has it. The version ID costs a HEAD request per
  object; `null` where the bucket keeps no versions. A presigned URL is a GET
  anyone holding it can use until it expires: `h` `l` in the menu pick 15m,
  1h, 12h, 1d or 7d for the session, `presign_ttl` the default. Temporary
  credentials (SSO, an assumed role) expire sooner and take the URL with them;
  the status line says when.
- **Find** (`F`): every folder and object below the open location, one row
  each, filtered as you type; the query is matched against the path below
  (`2026 jan` keeps `reports/2026/january.txt`). Rows are listed a request per
  1000 keys and act like any other: download, delete, info, sort. At most
  `find_limit` rows are kept; a search cut there, stopped with `ctrl-k` or
  failed says so in the list's title and the status line.
- **Preview**: Markdown, HTML, JSON, CSV and TSV rendered, source code
  highlighted, gzip looked into, a hex dump for the rest. `[` and `]` switch
  between Preview, Raw and Info. Info has the type, storage class and restore
  state, encryption and KMS key, object lock and legal hold, tags and metadata;
  an archived Glacier object shows only Info. A prefix shows its contents instead.
  `l` focuses it: a vim-like cursor (`h j k l w b e 0 $ g G`), `v` and `V` to
  select, `y` to copy, `/` to search as you type. It copies the text as shown:
  tabs are four spaces.
- **Bookmarks** (`m`): keep the entry under the cursor, object or folder, with
  an icon of its own. `ctrl-o` and `Tab` (`ctrl-i`) walk them back and forth,
  wrapping, the cursor on the entry and its preview shown: with two bookmarks
  `ctrl-o` flips between `a/report.csv` and `b/report.csv`. Off a bookmark,
  `ctrl-o` returns to the last one reached. They are kept per connection and
  lost on quit.
- **Delete** (`d`): the object, the prefix with everything below it, or the
  marked entries; never a bucket. It lists what would go, asks with the count
  and size, and deletes only on `y`. Connections are `read-only` unless
  `access = "read-write"`; the header always shows which, and `d` on a
  read-only one explains instead.
- **Connections** (`C`): switch between AWS profiles and configured connections.
  Asked at startup when `[connections.*]` exist and neither `connection` nor any
  connection setting is given; nothing is contacted before the answer.
- **Command log** (`L`): the `aws` command line equivalent of what ran.

## Configuration

Defaults are built in. `$XDG_CONFIG_HOME/seeek/config.toml` is optional and
holds only overrides; it is never created unless a theme is saved from the
picker. Lowest to highest:

1. defaults
2. the user file
3. `.seeek.toml`, then `.seeek.local.toml` (keep it out of git), in the nearest
   directory up to the repository root
4. the file given by `--config` or `SEEEK_CONFIG`; it must exist
5. the selected `[connections.<name>]`
6. `SEEEK_<SETTING>` variables
7. flags: every setting has one, `access_key_id` is `--access-key-id`

Tables merge key by key. `seeek --config-dump` prints the effective values and
where each came from, `seeek --config-default` a template with every setting
commented out.

```toml
download_dir = "~/Downloads"

[connections.minio]
endpoint = "http://localhost:9000"
access_key_id = "minioadmin"
secret_access_key = "minioadmin"
access = "read-write"

[keys]
download = "o"
```

Without `profile`, `access_key_id` or `anonymous`, the AWS defaults apply:
`AWS_*` variables, then `~/.aws` including SSO, assumed roles and
`credential_process`. If several are set, the one from the highest layer wins.

Project files cannot set `access`, `access_key_id`, `secret_access_key`, `session_token`,
`config_file`, `credentials_file`, `ca_bundle`, `request_payer`, `download_dir`,
`editor` or `[keys]`.

| Setting | Default | |
|---|---|---|
| `connection` | `""` | name of a [connections.*] entry |
| `profile` | `""` | profile in ~/.aws/credentials or ~/.aws/config |
| `region` | `""` | empty: AWS_REGION, then the profile, then us-east-1 |
| `endpoint` | `""` | URL of an S3-compatible service |
| `access_key_id` | `""` | static credentials; wins over a profile of the same layer |
| `secret_access_key` | `""` | visible in the process list when passed as a flag |
| `session_token` | `""` | for temporary credentials |
| `anonymous` | `false` | send unsigned requests |
| `path_style` | `"auto"` | auto, true or false; auto: on when an endpoint is set |
| `bucket` | `""` | open here; needed where listing buckets is denied |
| `prefix` | `""` | prefix to open inside the bucket |
| `access` | `"read-only"` | read-only or read-write; read-write allows deleting and uploading edits |
| `config_file` | `""` | instead of ~/.aws/config |
| `credentials_file` | `""` | instead of ~/.aws/credentials |
| `accelerate` | `false` | S3 Transfer Acceleration |
| `dualstack` | `false` | IPv6 endpoints |
| `fips` | `false` | FIPS endpoints |
| `request_payer` | `false` | accept charges for requester-pays buckets |
| `ca_bundle` | `""` | PEM file trusted in addition to the system roots |
| `connect_timeout` | `10` | seconds |
| `read_timeout` | `30` | seconds until the first response byte |
| `max_attempts` | `3` | including the first |
| `download_dir` | `""` | prefilled in the download prompt; empty: working directory |
| `download_concurrency` | `4` | objects downloaded at once |
| `editor` | `""` | command that opens a file; empty: VISUAL, then EDITOR, then vi |
| `edit_ask_bytes` | `10485760` | objects larger than this ask before they are downloaded for the editor |
| `preview_bytes` | `262144` | read from the start of an object for its preview |
| `list_limit` | `10000` | entries loaded up front; scrolling to the end loads more |
| `find_limit` | `100000` | rows F keeps; the search stops there and says so |
| `presign_ttl` | `"1h"` | 15m, 1h, 12h, 1d or 7d; how long a copied presigned URL works |
| `sort` | `"name"` | name, size or modified |
| `reverse` | `false` | reverse the sort |
| `wrap` | `true` | wrap long preview lines |
| `transition` | `200` | milliseconds the columns slide on h and l, and into the preview; 0: instant |
| `theme` | `"seek-dark"` | a built-in or [themes.*] name; ctrl-t lists them |
| `background` | `"theme"` | theme, terminal or #rrggbb |
| `glyphs` | `"nerd"` | nerd, unicode or ascii; without a Nerd Font pick unicode |
| `mouse` | `true` | capture the mouse; hold Shift to select text |

With `background` other than `theme`, the contrast the themes are tested for no
longer holds.

## Not supported

Uploading new files, deleting buckets or object versions, SSE-C keys, and skipping TLS verification
(use `ca_bundle`).
