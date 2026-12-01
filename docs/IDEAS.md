# Backlog and ideas

## TODO

- Asked to kill a process, gpt-oss-20b often finds the PID and shows `kill <pid>` as text instead of
  running it (2 of 6 in the task probe). The "do it with run" nudge fixed other tasks; a wording
  that names risky commands did not help here.
- `aish put` without a test of the `$XDG_DOWNLOAD_DIR` environment path (the `user-dirs.dirs` parse
  is tested).
- 0.4.10 leftovers are not cleaned: random `~/.cache/aish/s-*` directories on servers and the
  laptop's `<state>/aish/ssh/` markers (only 0.4.10 made them).
- Two import edges left after the cleanup: `llm::ask` ↔ `llm::agent` (`SYSTEM`, `masked_history`
  one way, `drive`/`start_turn` the other) and `status` → `llm` (only for the `Locked` trait).
- A `$VAR` added to the config's keys while aish runs is watched for `export` only after a restart.
- `narrow::ghost_longer_than_the_line_wraps_cleanly_and_leaves_no_residue` failed once under heavy
  load and passed on rerun; watch for it in CI.

## Deferred on purpose

Each needs a design pass before work starts.

- `aish get` (a server reads a laptop file) and "open this URL on the laptop": both let a server act
  on the laptop, which `aish put` (the laptop only receives into one directory, or sends what its user names) does not. A safe
  shape: `get` only from an outbox directory the user fills; URLs only http(s), shown and
  rate-limited.

## Out-of-process plugins

JSON-RPC 2.0 over stdio, LSP-style framing (`Content-Length`). The editor plugin hooks
(docs/PLUGINS.md) map to requests/notifications with plain data: `suggest`/`highlight`/`decorate`
are requests carrying `{text, cursor, generation}` and returning
suggestions/spans/rows; `on_key`, `on_buffer_change`, `on_submit`,
`on_block_finished` are notifications or requests; async answers are
notifications tagged with the `generation` they were computed for, which maps
onto `Handle::deliver`. A proxy `Plugin` implementation per process
keeps the in-process API unchanged.
