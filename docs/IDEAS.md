# Backlog and ideas

## TODO

- Asked to kill a process, gpt-oss-20b often finds the PID and shows `kill <pid>` as text instead of
  running it (2 of 6 in the task probe). The "do it with run" nudge fixed other tasks; a wording that
  names risky commands did not help here.
- `aish put` without a test of the `$XDG_DOWNLOAD_DIR` environment path (the `user-dirs.dirs` parse
  is tested).
- 0.4.10 leftovers are not cleaned: random `~/.cache/aish/s-*` directories on servers and the
  laptop's `<state>/aish/ssh/` markers (only 0.4.10 made them).

## Deferred on purpose

Each needs a design pass before work starts.

- `aish get` (a server reads a laptop file) and "open this URL on the laptop": both let a server act
  on the laptop, which `aish put` (the laptop only receives into one directory) does not. A safe
  shape: `get` only from an outbox directory the user fills; URLs only http(s), shown and rate-limited.
