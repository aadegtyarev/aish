# Changelog

All notable changes to aish are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

New entries go under **Unreleased**. At release time that heading becomes the
version and date, and the release notes on GitHub are taken from it.

## [Unreleased]

## [0.4.41] - 2026-12-03

### Fixed

- The process title follows the foreground program late under load: the follow stopped
  one second after the command started, before a slow fork, and waited for the command's
  first output. It polls while the command runs silent now. The pty test polls too,
  instead of a fixed pause.

## [0.4.40] - 2026-12-03

### Fixed

- Bash's own line about a finished background job leaked sometimes: it may come before
  the prompt marks, earlier than the poke-covered window. Job report lines are now
  swallowed from the moment bash's command finishes, not only while aish polls.

## [0.4.39] - 2026-12-02

### Changed

- The ghost suggestion is drawn with the terminal's bright black instead of the faint
  attribute, which old terminals (Konsole before 19.08) ignore and show plain white.

## [0.4.38] - 2026-12-02

### Changed

- Ghost suggestions wait up to 5 seconds for the first token instead of 2.5, so the first
  hint after the model went cold arrives instead of dying.

## [0.4.37] - 2026-12-02

### Fixed

- Bash's own line about a finished background job does not leak into the screen any more: it
  may come behind the escape sequence of the prompt, and the line was kept then.

## [0.4.36] - 2026-12-02

### Changed

- The language coach checks the wording without thoughts: a model that knows the language
  answers at once, and the verdict comes about twice as fast.

## [0.4.35] - 2026-12-02

### Fixed

- The ghost suggestion no longer spends tokens on reasoning: a local model that thinks about a
  few words took eight seconds to answer, and a cloud fallback with a cut budget answered with
  nothing.
- The ghost suggestion survives a reply that starts with a capital.

## [0.4.34] - 2026-12-02

### Fixed

- The ghost suggestion in the question line and in the compose line: the model was repeating the
  typed text instead of continuing it, so the suggestion did not appear.

## [0.4.33] - 2026-12-02

### Added

- `coach_tokens:` — how many tokens the language coach may use for one correction (320 by
  default), to calibrate it for the model in use.

## [0.4.32] - 2026-12-02

### Fixed

- The language coach keeps the commands, file names and technical terms as they are: it fixes the
  wording, not the subject.

## [0.4.31] - 2026-12-02

### Added

- The language coach checks the line of the Alt-Q compose line: its verdict goes under the line.

## [0.4.30] - 2026-12-02

### Fixed

- The request to an http proxy is sent in one piece.

## [0.4.29] - 2026-12-02

### Changed

- Connections to https providers are kept between requests through an http proxy too.

## [0.4.28] - 2026-12-02

### Added

- Suggestions see the lines of the command's help (or man page) that fit the word being typed;
  `suggest: {help: [...]}` lists the commands that may be run with `--help`, `off` for none.

## [0.4.27] - 2026-12-02

### Changed

- Connections to models are kept between requests: a question to an https provider starts about a
  quarter of a second sooner (not through a proxy yet).
- A suggestion model no longer thinks because its `effort` is set for chat: `complete` gets
  `effort: none` unless the role sets one.
- The question before a command says that Ctrl-C stops the model: Esc only declines the command.

## [0.4.26] - 2026-12-01

### Fixed

- After a question of the model any line was taken as the answer, commands too. Now the line starts with
  `? ` and only that is an answer; delete it and the line is a command.

### Added

- Command suggestions see the last command's output and your earlier commands with the same name.
  A local model reads the start of the next request right after a command.

### Changed

- A suggestion that would destroy data is cut before that part (`git che` gives `git checkout`)
  instead of not being shown.

## [0.4.25] - 2026-12-01

### Added

- `mask: off` or `on` on a provider or a model: whether secrets are cut out of what is sent to it.
- A command name with one possible ending is suggested without the model.

### Changed

- Suggestions with a command that does not exist here, or that destroys data (`rm -rf`,
  `git checkout -- .`), are not shown.
- `git checkout -- .`, `git checkout -f`, `git switch --discard-changes`, `git restore` and
  `git stash drop` from the model always ask before they run.

### Fixed

- A sentence was sometimes "completed" with just a `?`.

## [0.4.24] - 2026-12-01

### Added

- Alt-Q over a running program (`keys: {compose: ...}`) opens a line with the model's suggestions; Enter
  types it into the program.
- `keys:` take `alt-<letter>` too.

## [0.4.23] - 2026-12-01

### Added

- Paths without Tab: the first 10 names under the line and a grey suggestion, after `cd`, in commands
  that take files, after `>` and `<`, and for any word with a `/`.

### Changed

- A `cd` from history is suggested only if the directory exists from here.

## [0.4.22] - 2026-12-01

### Changed

- The language coach always shows its line: `✎ Better: …`, a green `✎ ✓ Correct`, or
  `✎ Not checked: …` with the reason. It asks the `chat` model (was `complete`).

## [0.4.21] - 2026-12-01

### Added

- `suggest: {append|replace}` in the config changes the prompt of command suggestions.

### Changed

- Command suggestions: the model is asked for the whole line instead of its continuation, which small
  models get right far more often. A suggestion may take up to 2.5 s to start (was 1.5 s).
  A line with a newline in it gets no model suggestion.

## [0.4.20] - 2026-12-01

### Added

- `aish ssh --keep host` leaves the binary on that host on exit (it adds the host to `ssh: {keep: [...]}`);
  `ssh: {clean: off}` leaves it on every server. The laptop's files are removed as before.

## [0.4.19] - 2026-12-01

### Fixed

- `ai ssh`, `ai put` and `ai update` (or your `command:` name) only printed their help; now they run,
  and they are suggested and completed like the rest.
- `aish init ssh`, `--remove` and `--yes` in a session lost their arguments.

## [0.4.18] - 2026-12-01

### Added

- `aish put FILE... host:[dir]` on the laptop sends files and directories to a server with scp, over
  the connection of an open `aish ssh` if there is one.

### Changed

- `aish ssh` removes its binary, config, memory and skills from the server on exit, unless another
  session or a running aish there still needs them.
- `aish ssh` and `aish put` proposed by the model are always confirmed by you, like `ssh` and `scp`.

## [0.4.17] - 2026-12-01

### Added

- `aish help <command>` and `aish <command> --help` (or `-h`), in a session and outside it: usage,
  every argument and examples. `aish ssh` without a host and wrong arguments of `aish put`,
  `aish update` and `aish init` print the same text. Tab after `aish` also offers `ssh`, `put`
  and `update`.

## [0.4.16] - 2026-12-01

### Fixed

- `aish ssh` with an empty `XDG_RUNTIME_DIR` fell back to plain ssh ("Bad remote forwarding specification").
- Tab: `>ga` lost its `>`, `$HOME/de` became `\$HOME/dev`; nothing was offered after an open quote, `\ `,
  `~/x`, `<x`, `aish ssh` and `aish put`. A slow completion now has 2 s (was 0.3 s) before files are offered.
- tmux (and anything that reads the terminal's foreground process) showed `aish` for every program
  run in a session; now it shows the program itself.

## [0.4.15] - 2026-11-29

### Added

- Variables you export in the session reach aish at the next prompt: keys the config refers to
  (`key: $NAME`) and the proxy settings, so `export DEEPSEEK_API_KEY=...`, `source .env` or
  `export HTTPS_PROXY=...` take effect without restarting aish.

### Fixed

- In a non-English locale bash's own "[1]+ Done" line (e.g. "Завершён") showed next to aish's job
  line; it is now recognised by the job's number and command, in any language.
- A background job that ended while another command ran (e.g. `kill %1`) was not reported at all;
  it now gets aish's job line at the next prompt.

## [0.4.14] - 2026-11-29

### Changed

- One proxy policy for every outgoing request (model calls, embeddings, web tools, the `aish ssh`
  gateway upstream, `aish update`): `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY` and `NO_PROXY`
  (hosts, `.domain`, `*`, CIDR). Loopback always goes direct. Before, only `aish update` used it.
- Config switches (`ssh.alias`, `ssh.memory`, `skills.auto`, `tools.*`, `update_check`, a model's
  `tools`) take on/off, yes/no or true/false. `run:` and `coach:` take their mode names: write
  `off`, not `false`. A bad value is an error that names its line and column.
- Internal cleanup across the code base (no other change in behaviour): one secret-path table and
  one read check for `read_file` and `run` (`read_file /proc/<pid>/status` is now refused like
  `cat`), the terminal output parsed with `vte`, `llm/agent.rs` split into five files, the module
  layer and dead editor API removed.
- Docs rewritten for people: README is a quick path (example, install, first steps, links), developer
  material moved to docs/DEVELOPMENT.md, docs/UX.md halved and checked against the code.

### Fixed

- `aish init` typed inside a session ran nothing: the line came back again and again.
- `./install.sh` from an unpacked release tarball installed the bundled binary only in theory: it went
  to apt or downloaded the latest release instead.
- `install.sh --yes` still asked `aish init`'s questions.

## [0.4.13] - 2026-11-29

### Added

- 32-bit ARM (armv7, hard-float): a static tarball and an `armhf` apt package, so Wiren Board WB6/WB7 and
  32-bit Raspberry Pi OS can `apt install aish`; `aish update` and `aish ssh` know the arch too.
- `aish put FILE...` on a server of an `aish ssh` laptop session sends files to the laptop's
  downloads folder, `aish/<host>/` (XDG download dir, else `~/Downloads`; never overwrites, 512 MiB
  per file, keeps 1 GiB free, one upload at a time, regular files only).

### Fixed

- `aish init` with no models found no longer prints "no config yet: run aish init first" in the middle of
  itself: the ssh alias question is skipped quietly (`aish init ssh` alone still says why).

## [0.4.12] - 2026-11-29

### Changed

- The approval prompt of a changing command no longer offers `a always`: `s` grants the session
  (judge mode until aish exits); a lasting `run: judge` is `aish run judge --save`.
- "Do X" and "how/what is X" are told apart: asked to do something, the model now runs the changing
  command (sudo too, after your approval) instead of printing it; a question still gets an answer.
  Measured on gpt-oss-20b: tasks done 30/36 (was 10/18), questions that ran a command 0/36.
- After you decline a command (Esc), the model asks once whether to put it in your input line to edit
  or run yourself, and inserts it on yes (gpt-oss-20b: asks 10/12, was 0/12).

## [0.4.11] - 2026-11-29

### Changed

- `aish ssh` (laptop mode) works with tmux on the server and survives disconnects: one directory
  `~/.cache/aish/s-<laptop id>/` per laptop, kept between sessions (what changed there is pulled on
  connect and on exit; a bad file is skipped with a dim line). Each session writes its own
  `gw/<pid>` (port and token); the server's aish picks the newest live one before every request.
  A port counts as live only if its listener belongs to the same user (or root), per `/proc/net/tcp`,
  so a port freed by a dropped connection cannot be taken over by someone else, even mid-conversation.
  With none, `?` says `the laptop is not connected: reconnect with aish ssh`, with no fallback to
  another model. `aish` typed in any pane of a tmux started in the session is a function exported by
  the session's shell (it survives `/etc/profile` resetting `PATH`). `memory.md` and `skills/` stay on
  the server between sessions; `ssh: {memory: off}` keeps memory off it.

## [0.4.10] - 2026-11-29

### Added

- `aish ssh [ssh options] host`: an interactive ssh session with aish on the server, using this
  machine's models, memory and skills; API keys never leave it (a key-holding proxy here, reached
  through an ssh remote forward). `ssh: {memory: off}` keeps memory.md off the server;
  `ssh: {alias: on}` (asked by `aish init`, or `aish init ssh`) makes `ssh` mean `aish ssh` in aish's
  shells. If the server has a working aish of its own (with a config), `aish ssh` uses it, with its
  own models and memory; `aish ssh --local host` or `ssh: {local: [host]}` gives the laptop's models
  instead. One dim line on connect says which. `aish ssh --install host` installs aish
  there and runs its `aish init`. Anything else (a remote command, `-N`, `-W`, no terminal, an
  unsupported server) is plain ssh.
- Providers take `via: <url>`: requests go there while `url` stays what aish checks the provider by (used by `aish ssh`).
- `AISH_CONFIG_DIR` points aish at another config directory.

### Changed

- The `memory` and `skill_save` rows show the lines removed and added (`memory (-1 +2 lines)`)
  instead of the size, so a rewrite that should have removed a note but replaced it is visible.

### Fixed

- The language coach no longer shows an answer as a correction: for "reply with the word pong" a small
  model replied "pong", shown as `✎ Better: pong`. A correction must stay close to the question.

## [0.4.9] - 2026-11-29

### Added

- `skills.match: <provider/alias>`: an embedding model ranks the skill catalog (`pick`) by cosine similarity instead of word overlap; any failure falls back to words.

### Changed

- The model saves to memory on "keep in mind", "from now on" and stated preferences, not only on "remember".
- The model may read `/proc/mounts` and `/proc/<pid>/mountinfo`.

### Fixed

- More commands from the model always ask you first: lines bash would history-expand (`!(`, `[!`,
  `${!`, `$!` at a line start), `for`/`select` over variables like `PROMPT_COMMAND`, code stored in a
  variable's value, `fc`, `history`, `complete`, `function`, and prefix variables such as `GIT_PAGER`,
  `LD_PRELOAD`, `EDITOR`. Harmless lines like `echo "hi!"` and `${!v}` no longer ask.
- `?N` without text no longer sends its default question to the language coach.

## [0.4.8] - 2026-11-29

### Added

- Suggestions know skills: `aish skills <name>`, and `@name` / `@-name` at the start of a `?` line.
  `?h` and `aish help` list the `@` forms.

## [0.4.7] - 2026-11-29

### Added

- Skills: short notes in `~/.config/aish/skills/<name>.md`: a `when: <topic: the words you type>` line, then the body. `? @name text` pins the body into the system prompt until `@-name` (`@all`, `@-all`; `?n` drops them);
  `skills: {auto: on}` shows the model a catalog and a `skill` tool; `pick: N` narrows the catalog by word
  overlap; a skill the model loads expires after `keep` questions. `aish skills` lists them with limit errors, `aish skills <name>` edits one, `@new-skill` has the model
  write one (`skill_save`, secrets refused). `skills: off` disables it.

### Fixed

- A llama.cpp server in router mode reported no context window, so aish assumed
  8192 and compacted the conversation far too early. aish now asks `/props` for
  the model by name. An unknown window is now assumed to be 32768 everywhere.

## [0.4.6] - 2026-11-28

### Added
- Memory: the model keeps short notes in `~/.config/aish/memory.md` (tool `memory`, shown as a `memory (N chars)`
  row) and gets them with every request. `memory: 2000` is the limit in characters, `memory: off` disables it;
  secrets are refused. `aish memory` opens the file in `$EDITOR`.
- `system: {append|replace: <text|file>}` changes the system prompt (`judge_prompt: {append}` now
  takes a file too). Requests keep a cache-friendly order: static prompt, memory, conversation,
  dynamic context last.

## [0.4.5] - 2026-11-28

### Added
- Session search: the model gets a `find` tool (text or regex over the last 100 commands and their
  output), `read_block` reads slices (`start_line`, `max_lines`) and says which lines a cut
  output omitted; `aish find <text>` does the same for you.

### Changed
- Help, hints, the model's prompt and the docs use the full `aish …` form. The short `ai`
  stays a configurable alias (`command: ai`, `command: off` turns it off).

### Fixed
- `aish` with a one-letter typo in a subcommand (`aish couch on`) gets `did you mean coach?`
  instead of going to bash as a script name.
- A reply like "thanks" no longer sends the model off with tools to investigate an older error
  in the context: the per-question hint now says "otherwise just reply".

## [0.4.4] - 2026-11-28

### Added
- Language coach: `coach: fix|on` (off by default), `ai coach on|fix|off [--save]`. A dim
  `✎ Better: ...` line (before or after the answer) when your question in the reply language has
  mistakes; `on` also completes the question as ghost text while you type it.

## [0.4.3] - 2026-11-28

### Added
- Chat mode: a bare `?` makes every new line start with `? ` (hint `chat · Esc exit`);
  delete the `? ` to run one bash command; Enter or Esc on a bare `? ` leaves.
  A bare `?` no longer asks about the last output: just ask (`? why`).

### Changed
- A remote model without a known context window is assumed to have 32k tokens
  (was 8k), so the conversation is no longer compacted every few questions.
- On a narrow screen the model is told the width and keeps its lines short.
- Small local models gather facts with their tools far more reliably (a short
  nudge next to the question).

## [0.4.2] - 2026-11-28

### Added
- The model can `ask` you a question (with optional numbered choices; answer
  in the input line, which shows `answer · Esc skip` meanwhile) and `insert` a
  command into your input line for you to run or edit.

### Changed
- With tools on, the final ```bash block of an answer is no longer put into
  the input line; the model hands commands over with `insert`.
- In judge mode `ssh`, `scp`, `sftp`, `rsync`, `sshpass` and `mosh` always ask
  you, whatever the judge says.

### Fixed
- Resizing the terminal (a phone keyboard shown or hidden) while the model
  waits for your approval or answers no longer lets bash repaint its prompt over
  it; the hidden approval looked idle while it still waited for Enter.
- An empty answer from the model shows a dim `empty answer` note.

## [0.4.1] - 2026-11-28

### Changed
- The model answers with facts it gathers itself (read-only commands, files,
  the terminal history, the web) instead of listing commands to try; asked how
  to do something, it explains and offers to do it.

### Added
- The model always replies in English, like aish itself, whatever the
  question's language; `language:` in the config picks another one.

## [0.4.0] - 2026-11-28

### Removed
- The legacy `?!` question form (`?n` starts a new conversation; `?!` is now an
  ordinary shell line).
- The reserved `tools: {skills: ...}` switch; it did nothing. An old config that
  still has it keeps working.

### Changed
- Smaller binary: 5.59 MB -> 4.78 MB (glibc release build) after dropping the
  regex, `time`, crossterm and `serde_yaml` dependencies (YAML now via the
  maintained `serde_norway` fork).
- Commands the model runs without asking are stricter: a `#` comment, `\r` or a
  line continuation now needs your approval, and anything under `~/.docker` is
  treated as secret.
- Files aish creates (its rc files, a new `~/.bashrc`, the first config) are
  private (0600).
- `RUST_LOG` takes `target=level` lists (`aish=debug`); other syntax falls back
  to `info`.

### Fixed
- `aish init` wrote `config.yaml` readable by everyone; it is now private
  (0600) like every other write of the config. If your config holds API keys,
  run `chmod 600 ~/.config/aish/config.yaml`.
- A crash inside `ai` help or status no longer leaves the terminal in the wrong
  mode.

## [0.3.3] - 2026-11-28

### Fixed
- A ghost suggestion that is a different whole command (`sudo apt install htop`
  after `sudo apt install <x>`) is no longer glued to the end of the line.
- The model answers the question asked rather than the last error, and its
  final command has no `<placeholders>`.

## [0.3.2] - 2026-11-28

### Changed
- The model knows it runs inside aish and reads the aish docs (or points to
  `ai help`) for questions about aish itself.

## [0.3.1] - 2026-11-28

### Fixed
- The model no longer claims, or offers to undo, a change it never made; when
  nothing was changed it says so.

## [0.3.0] - 2026-11-28

### Fixed
- A word like `-é` in a command no longer crashes the read-only check; paths
  through `/proc/<pid>/root` or `/cwd` are refused.
- The hard list (which turns a judge ALLOW into a question) now also sees a command
  behind any wrapper (`setarch x86_64 rm -rf`, `env -S`, `script -c`), `git -c`,
  interpreters and shell-state builtins.
- Read-only commands that run unasked are stricter: git only as whole commands
  (`status`, `diff --stat`, `log --oneline -5` ...), no `cargo metadata` or
  `journalctl`, paths resolved as the kernel does (no `/dev/fd/../..` into another
  process's environment).
- Commands too long to be shown whole (12 rows, 1000 characters) are refused in every
  mode, before anything is judged or asked.
- If bash never starts the command aish typed (syntax error, cancelled quote), the
  model is told it did not run; the next command you run is no longer taken for its
  result, and a command that comes back changed is no longer taken for it either.
- Keys typed before an approval prompt appeared count towards the 700 ms quiet window,
  so finishing a line with Enter cannot approve a command.
- `AISH_JUDGE_TIMEOUT_MS` works in debug builds only.
- A refused `read_file` says why (`read_file refused: secret file · ~/.ssh/…`),
  reason first so it survives narrow screens.
- Tool lines (`read_file`, `run`, `⚖`, …) are cut to the screen width and
  never wrap.

### Added
- `run: judge`: a model decides instead of you. Whatever is not read-only goes to a
  one-shot judge (no tools, no history; sees the command, cwd and your last
  question) that answers ALLOW / ASK / DENY with a short reason: `⚖ allowed · …` runs
  it, `⚖ denied · …` refuses it (the agent is told why), ASK, garbage, an error or an
  8 s timeout shows the prompt with the reason. A command on the hard list (sudo/su, `rm -r/-f`, dd, mkfs, fdisk/parted, shutdown, `curl | sh`,
  `chmod/chown -R`, `git push --force`, `git -c`, `!` history expansion, interpreters, shell state,
  also behind any wrapper) never runs on ALLOW: you decide.
  `run:` also takes `{mode, judge, judge_prompt: {append|replace}}`; `ai run judge
  [--save]`; the wait shows `judging`; local llama.cpp gets a GBNF grammar. In `ask`,
  `s` switches the session to `judge` and `a` saves `run: judge`; an unknown `run:`
  value means `ask`.
- `prefix:` in the config picks the character that starts a question: `?` (default),
  `,`, `@`, `#` or `;`. Detection, highlighting, the right-edge marker and all hints
  follow it; anything else is a config error that names the allowed set.
- Conversation commands: `?n` new conversation (`?!` stays as a hidden alias for one
  release), `?c` compact now, `?h` short help; the forms are also in `ai help`.
- Auto-compaction: `compact:` (`model`, `at`, `size`, `prompt`). Past `at` of the chat
  model's context window the next `?` summarises the memory first (`◇ compacted
  12.4k → 1.1k tokens`); on failure the oldest turns are dropped. The window comes from
  `context_window`, a local llama.cpp's `/props`, or defaults to 8192, and `ai status`
  shows it (`ctx 32k`).

### Changed — UI text is English
- Every string aish prints (hints, notices, `ai help`/`models`/`profile`, errors, `init`
  and first-run lines, the waiting indicator, the overlay, the update notice) is
  English; the conversation with the model still follows your language
  (the system prompt says so). Docs are English too.

### Fixed
- `aish init` puts its `.bashrc` block at the very top and execs the binary by
  absolute path, so the outer bash runs nothing first: banners and other output
  from `.bashrc` no longer appear twice. Rerun `aish init` to move an old block.

### Added
- The model may run commands itself, with your permission. For a command that is not
  read-only the agent shows a dim prompt under the answer (`│ ▶ cmd`, `Enter run ·
  s session · a always · Esc no`). Enter types the command into your bash as if you
  did (visible, sudo can prompt, `cd` persists, Ctrl-C works) and the model gets the
  exit code, the output tail and the duration; `s` switches to `judge` until aish
  exits, `a` also saves `run: judge`, Esc declines (the model is told and goes on). It
  is typed only into an empty line at an idle prompt. `ai run` shows the mode, `ai run
  ask|judge|off` sets it (`--save` keeps it); `off` is the old behaviour (the command
  goes into your input line). `run:` in the config.
- Per-tool switches: `tools: {run, files, web, skills}` in the config (`skills` is
  reserved), `ai tools` lists them, `ai tools web off [--save]` changes one. An off
  tool is not sent to the model and not mentioned in its prompt; a call to it is
  refused. `tools: {run: off}` means no run tool at all (not even read-only commands),
  unlike `ai run off`.
- A waiting indicator for `?` answers (also in the Ctrl-Q overlay): one dim
  status row, `│ ⠹ waiting · 4s`, updated in place and replaced by the
  answer; phases connecting / waiting / thinking / loading model (llama.cpp
  router mode), `Ctrl-C — cancel` after 10 s when it fits; cut to the width.
- Bare model aliases: `ai chat ds` works when only one provider has `ds`
  (`provider/alias` still works and is required when names collide); roles in
  the config accept them too, and `ai chat` suggests them.
- `ai help` (and `ai -h`), `ai models`, `ai model [chat|complete] <model>` and
  `ai profile [name]`; `ai chat|complete <model>` now saves the choice to the
  config too (only the role's lines are edited, comments and the rest stay;
  if the file's shape is unusual the change is for the session only).
- Fallback models: a role may be a list (`chat: {id: [mellum, ds]}`); when a
  model refuses, times out, answers 5xx or 404 before any output, the next one
  answers (`↪ ds · mellum unavailable`) and the failed one is skipped for 60 s,
  also for `complete`, silently. Secret masking follows the model that answers.
- Profiles: `profiles:` and `profile:` in the config choose sets of roles.
- Lines starting with `ai` never reach bash or the model: anything but a
  subcommand prints a dim `did you mean chat?` (when close), `ask the model: ? <question>`
  and the help (a bare `ai` shows the help too). Unknown models, roles and profiles
  get a dim hint with the closest name; `ai`/`aish` are no longer highlighted as unknown
  commands; ghost hint `→ chat` for a near-miss.

### Fixed
- `aish status`: a space between `complete` and the model name.

## [0.2.1] - 2026-11-28

### Fixed
- Narrow terminals (phones, ~36 columns): a prompt that exactly fills the row
  no longer disables ghost text, the marker, Ctrl-R, Tab and notices (UTF-8).
- Notices, the first-run line and the Ctrl-Q overlay are cut to the width;
  multi-row and two-line prompts keep their rows, and a `?` answer is no
  longer overwritten by the repainted prompt; cleaner redraw after a resize.
- bash 5.3: typing after a terminal resize no longer overwrites the prompt.
- The first-run and update lines show up as soon as they are ready, also when
  the background check finishes after the prompt was drawn.

## [0.2.0] - 2026-11-27

### Added
- Install and update straight from GitHub: a signed apt repository on GitHub Pages
  (`https://aadegtyarev.github.io/aish`), `curl -fsSL .../install.sh | bash`
  (apt on Debian/Ubuntu, else a checksum-verified tarball into `~/.local/bin`), and
  `aish update [--check]` for tarball installs (a package install prints the apt command).
- A quiet once-a-day background check for a newer release: one dim line
  ` ↑ aish X.Y.Z — aish update`; `update_check: off` disables it.
- Web tools for the agent: `web_search` and `web_read`, each with a configurable
  chain of backends (provider's own search, DuckDuckGo, Brave; direct fetch with
  SSRF protection, Jina Reader). Read-only, run without asking, also in the
  Ctrl-Q overlay; queries and URLs are masked. Config: `web:` (`web: off` to
  disable), per model `web: native`.
- Ctrl-Q asks the model from anywhere, also in the middle of a running command
  (ssh, REPLs, docker exec): an overlay with the command's recent output that
  can type the answer's command into the program (never pressing Enter).
  Configurable with `keys: {ask: ...}`; at the prompt it toggles `? `.

## [0.1.0] - 2026-11-27

First public release.

### Added
- Bash in a PTY with shell integration: command blocks with output, exit code,
  cwd and duration.
- Own line editor: history ghost suggestions, inline fuzzy Ctrl-R, syntax
  highlighting, Tab completion from bash in a compact pager.
- `?` asks the model about the last output or the shell: `?`, `? text`, `?N`,
  `?!` to forget the conversation. A suggested command lands in the prompt and
  runs only on Enter.
- Agent tools: read-only commands run automatically from an allowlist, plus
  reading blocks, jobs and files. Secrets are masked for cloud providers.
- Background jobs tracking with short notices (` ✓ [1] cmd · 2m13s`).
- OpenAI-compatible providers, chat and responses APIs, local and cloud;
  separate models for completion and chat; simple YAML config.
- `ai` control command (name configurable or off), with argument suggestions.
- First run detects llama.cpp, ollama, LM Studio, `OPENAI_API_KEY` and
  `DEEPSEEK_API_KEY`.
- `aish init` hooks aish into `.bashrc` and `.tmux.conf`; `--remove` undoes it.
- Line editor as a separate MIT library crate with plugin hooks
  (`crates/aish-editor`, not on crates.io yet).
- Static musl binaries and deb packages for x86_64 and arm64.

[Unreleased]: https://github.com/aadegtyarev/aish/compare/v0.4.41...HEAD
[0.4.41]: https://github.com/aadegtyarev/aish/compare/v0.4.40...v0.4.41
[0.4.40]: https://github.com/aadegtyarev/aish/compare/v0.4.39...v0.4.40
[0.4.39]: https://github.com/aadegtyarev/aish/compare/v0.4.38...v0.4.39
[0.4.38]: https://github.com/aadegtyarev/aish/compare/v0.4.37...v0.4.38
[0.4.37]: https://github.com/aadegtyarev/aish/compare/v0.4.36...v0.4.37
[0.4.36]: https://github.com/aadegtyarev/aish/compare/v0.4.35...v0.4.36
[0.4.35]: https://github.com/aadegtyarev/aish/compare/v0.4.34...v0.4.35
[0.4.34]: https://github.com/aadegtyarev/aish/compare/v0.4.33...v0.4.34
[0.4.33]: https://github.com/aadegtyarev/aish/compare/v0.4.32...v0.4.33
[0.4.32]: https://github.com/aadegtyarev/aish/compare/v0.4.31...v0.4.32
[0.4.31]: https://github.com/aadegtyarev/aish/compare/v0.4.30...v0.4.31
[0.4.30]: https://github.com/aadegtyarev/aish/compare/v0.4.29...v0.4.30
[0.4.29]: https://github.com/aadegtyarev/aish/compare/v0.4.28...v0.4.29
[0.4.28]: https://github.com/aadegtyarev/aish/compare/v0.4.27...v0.4.28
[0.4.27]: https://github.com/aadegtyarev/aish/compare/v0.4.26...v0.4.27
[0.4.26]: https://github.com/aadegtyarev/aish/compare/v0.4.25...v0.4.26
[0.4.25]: https://github.com/aadegtyarev/aish/compare/v0.4.24...v0.4.25
[0.4.24]: https://github.com/aadegtyarev/aish/compare/v0.4.23...v0.4.24
[0.4.23]: https://github.com/aadegtyarev/aish/compare/v0.4.22...v0.4.23
[0.4.22]: https://github.com/aadegtyarev/aish/compare/v0.4.21...v0.4.22
[0.4.21]: https://github.com/aadegtyarev/aish/compare/v0.4.20...v0.4.21
[0.4.20]: https://github.com/aadegtyarev/aish/compare/v0.4.19...v0.4.20
[0.4.19]: https://github.com/aadegtyarev/aish/compare/v0.4.18...v0.4.19
[0.4.18]: https://github.com/aadegtyarev/aish/compare/v0.4.17...v0.4.18
[0.4.17]: https://github.com/aadegtyarev/aish/compare/v0.4.16...v0.4.17
[0.4.16]: https://github.com/aadegtyarev/aish/compare/v0.4.15...v0.4.16
[0.4.15]: https://github.com/aadegtyarev/aish/compare/v0.4.14...v0.4.15
[0.4.14]: https://github.com/aadegtyarev/aish/compare/v0.4.13...v0.4.14
[0.4.13]: https://github.com/aadegtyarev/aish/compare/v0.4.12...v0.4.13
[0.4.12]: https://github.com/aadegtyarev/aish/compare/v0.4.11...v0.4.12
[0.4.11]: https://github.com/aadegtyarev/aish/compare/v0.4.10...v0.4.11
[0.4.10]: https://github.com/aadegtyarev/aish/compare/v0.4.9...v0.4.10
[0.4.9]: https://github.com/aadegtyarev/aish/compare/v0.4.8...v0.4.9
[0.4.8]: https://github.com/aadegtyarev/aish/compare/v0.4.7...v0.4.8
[0.4.7]: https://github.com/aadegtyarev/aish/compare/v0.4.6...v0.4.7
[0.4.6]: https://github.com/aadegtyarev/aish/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/aadegtyarev/aish/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/aadegtyarev/aish/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/aadegtyarev/aish/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/aadegtyarev/aish/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/aadegtyarev/aish/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/aadegtyarev/aish/compare/v0.3.3...v0.4.0
[0.3.3]: https://github.com/aadegtyarev/aish/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/aadegtyarev/aish/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/aadegtyarev/aish/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/aadegtyarev/aish/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/aadegtyarev/aish/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/aadegtyarev/aish/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/aadegtyarev/aish/releases/tag/v0.1.0
