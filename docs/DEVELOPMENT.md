# Development

Everything runs in docker; nothing needs to be installed on the host except docker.

## Build and run

```
./dev.sh build            # cargo in docker; also: test, clippy -- -D warnings, fmt
./target/debug/aish      # runs on the host
```

Config: `$XDG_CONFIG_HOME/aish/config.yaml` (optional). Log: `~/.local/state/aish/aish.log`
(`RUST_LOG=aish=debug` logs every finished block).

## Checks

`./check.sh` runs everything CI runs: fmt, clippy, tests on bash 5.2 and 5.3, cargo-deny,
cargo-machete, typos, shellcheck and actionlint; it stops at the first failure.

- `./check.sh --quick`: fmt, clippy and the bash 5.2 tests.
- `./check.sh --no53` / `bash53`: everything but the bash 5.3 tests / only those (CI runs the two
  in parallel).
- `./check.sh bench`: builds release and measures startup and key-echo latency against plain bash
  (also a weekly CI job).

## Release packaging

`./pack.sh [--arch x86_64|aarch64|armv7|all]` builds in docker (musl targets, zig and
cargo-zigbuild for cross-linking, cargo-deb) into `dist/`: tarballs, `.deb`s and `SHA256SUMS`.
Pushing a `v*` tag runs the same script in GitHub Actions and publishes a release. The version
lives in the workspace `Cargo.toml`.

## Design

```
 host terminal (raw mode)
   │ keys                                        ▲ output
   ▼                                             │
 input thread ──▶ Controller ──▶ pty ──▶ bash -i --rcfile <generated>
                  (line editor,             │    hooks: OSC 133 marks, private OSC 1337
                   ? lines, prompts)        │    (command text, jobs, PATH, env)
                      ▲                     ▼
                      │          output thread: pty ──▶ strip private OSC ──▶ terminal
                      │                                   └──▶ BlockTracker (vte): blocks,
                      │                                        marks, jobs, PATH, env
 workers (aish-llm, blocking ureq): model answers, suggestions, judge, web
   └── results come back through a wake pipe; nothing on the key path waits for the network
```

- `aish` spawns `bash --rcfile <generated> -i` on a pty sized like the host terminal and puts the
  host terminal in raw mode (restored on exit and on panic). Exit code is bash's.
- Two blocking threads on raw fds, no async runtime: stdin to the pty master (4 KB stack buffer)
  and the pty master to stdout (64 KB reusable buffer). SIGWINCH is forwarded; Ctrl-C/Z are plain
  bytes.
- Output path: read, strip aish-private OSC (`osc::Filter`), write to the terminal, and only then
  feed the same chunk to the `vte`-based `blocks::BlockTracker`, so parsing never delays display.
- The generated rc sources `/etc/bash.bashrc` and `~/.bashrc`, then wraps `PROMPT_COMMAND` with a
  first and a last hook, wraps `PS1` with OSC 133 A/B and sets `PS0` to emit C. The first hook sees
  the real `$?`, emits the command text (`OSC 1337;aish;p=<percent-encoded>`, stripped before the
  terminal), `D;<exit>` and the status line. OSC 133 and OSC 7 are forwarded as is.
- Command text comes from `history 1`; commands skipped by `HISTCONTROL` or `set +o history` are
  recorded with an empty command.
- Network I/O (`crates/aish-llm`, blocking `ureq` on worker threads) never runs on the key path.
  One ureq agent is kept per proxy and read timeout, so a request reuses the idle connection to its
  host; a finished stream is read to its end, which is what puts the connection back in the pool.

### Line editor

bash prints its prompt; aish owns only the input area. After OSC 133;B and 10 ms of output
silence aish switches to prompt mode: keys go to the line editor (`crates/aish-editor`, a
standalone crate with a plugin architecture), bash's readline sees nothing until Enter, then the
line is typed into bash (`line\r`), so history, PS2 and everything else stay native. Anything typed
before the switch, `TERM=dumb`, `AISH_EDITOR=0`, or a running program (vim, ssh) is plain
passthrough. Output arriving while editing makes bash repaint its prompt and the line is redrawn.

**Language.** Everything aish itself prints (help, hints, notices, errors) and the docs, comments and
commit messages are in English. Other languages appear only in test data, quoted output of other
programs, and the model's replies (`language:`).

Robustness rules:

- aish's OSC 133 marks carry a per-session nonce (`aish=<id>`), so marks of foreign shells (ssh,
  docker exec) never start prompt mode.
- If bash echoes anything after the prompt mark (type-ahead), that prompt stays plain bash.
- Bytes for bash are never written while the controller lock is held, and a panic in the editor or
  a plugin drops the session to plain passthrough.
- The shell reports its PATH and the exported variables aish watches (proxy settings, keys the
  config refers to) whenever they change, over the private OSC tagged with the session nonce, so
  program output cannot forge them. PATH feeds the highlighter; the variables override aish's own
  environment for keys and the proxy.
- A submitted line is typed into bash as one bracketed paste when bash has it on.
- History comes from `$HISTFILE`. Completion candidates come from a long-lived `bash --norc -i`
  sidecar (pipes, no pty) that sources bash-completion and `~/.bashrc`; answers arrive
  asynchronously (300 ms limit, then plain file names).
- Model suggestions: a ghost plugin below history; 150 ms after the last key a worker asks for the
  continuation (`max_tokens` 48, stop `\n`). Stale answers are dropped, results are cached per
  line prefix, and 3 failures in a row pause requests for 60 s.
- The right-edge hint is `plugins::RightHint` with host-settable `HintText`.

### Where things are

| Path | What |
|---|---|
| `src/lib.rs`, `pty.rs`, `term.rs` | start-up, the pty and the two pumps, terminal mode |
| `src/proctitle.rs` | aish under the name of its foreground program (for tmux) |
| `src/rc.bash` | the generated rc: prompt hooks, marks, job and env reports |
| `src/blocks.rs`, `osc.rs`, `jobs.rs` | output parsing: blocks, marks, private OSC, the job table |
| `src/editor/` | the Controller (`ctl.rs`), prompt detection (`scan.rs`), bash job-line filter, the Ctrl-Q overlay |
| `src/module.rs`, `src/modules/` | history, highlight, completion and model wiring into the editor |
| `src/llm/` | everything model-side: `ask.rs` (a `?` turn), `agent/` (tools, prompt, approvals, paused turns), `allow*`/`hard.rs`/`judge.rs` (what may run), `skills.rs`, `web/`, `cmd.rs` (`aish …` lines) |
| `src/ssh/` | `aish ssh`: master connection, gateway, sync, `put` |
| `src/config.rs`, `config_edit.rs` | the config and targeted edits of it |
| `src/init.rs`, `update.rs`, `cli.rs` | `aish init`, `aish update`, the command line |
| `crates/aish-editor` | the line editor with its plugin API |
| `crates/aish-llm` | HTTP to models (chat, responses, embeddings), the `aish ssh` gateway route, the proxy policy |

Features are modules (history, highlight, completion, model); see [PLUGINS.md](PLUGINS.md). The
user-facing behaviour is in [UX.md](UX.md), the settings in
[config.example.yaml](config.example.yaml),
and the backlog in [IDEAS.md](IDEAS.md).
