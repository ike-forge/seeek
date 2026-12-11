# Agent instructions: seeek

Read first; fetch the shared guidelines, do not rely on a copy:

- https://github.com/ike-forge/agents-common-instructions/blob/master/general/README.md
- https://github.com/ike-forge/agents-common-instructions/blob/master/tui/README.md
- [docs/architecture.md](docs/architecture.md): structure and decisions
- [docs/shortcuts.md](docs/shortcuts.md): bindings, deviations, key budget

## Non-negotiables

- **Never write to S3 outside the fixture.**
- **Never run or test against anything but the fixture.** Picking a profile
  with `C` drops `--endpoint` and reaches real AWS; when driving the app, set
  `AWS_ENDPOINT_URL=http://127.0.0.1:5055` and a throwaway `HOME`.
- **A new setting goes in `SETTINGS`**, a new binding in `SPECS`, a new colour
  in `roles!`. Decide `local` for every setting.
- **Text from S3 is cleaned before drawing; keys are checked before becoming paths.**
- **`app.rs` does no I/O and reads no clock.**
- **No `unsafe`, no warnings, no ignored tests.**
- **Ported themes keep upstream hex values**; own themes pass the contrast test.

## Workflow

```
mise run ci       # formatting, clippy, cargo deny, fast tests: the gate
mise run s3:up    # seeded mock S3 on 127.0.0.1:5055, in the foreground
mise run test:it  # integration tests against it
mise run run      # the app against it
```

## Done

`mise run ci` and `mise run test:it` pass, and `docs/` and the README match the
change in the same commit.

## Git

Commit freely, never push. Conventional Commits.

## Releasing

Run the **Prepare release** workflow on `master`. It requires a green CI run
on that commit, bumps `version` in `Cargo.toml`, tags `v<version>` and
dispatches `release.yml`, which builds with cargo-dist and pushes `seeek.rb`
to `ike-forge/homebrew-tap` using the `HOMEBREW_TAP_TOKEN` secret.

`release.yml` is generated, plus a hand-edited retry of the tap push; see
`allow-dirty` in `dist-workspace.toml` before regenerating.
