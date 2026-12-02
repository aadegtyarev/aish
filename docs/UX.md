# aish: how it works

> The best interface is no interface.

aish looks and behaves like your ordinary bash: no banners, panels, frames or modes. The model
appears when you ask for it and goes away afterwards. UI text is English; the model replies in
`language:` (English by default), whatever language you ask in. Every setting is described in
[config.example.yaml](config.example.yaml).

```
 you ──▶ aish ──────────────────────────────▶ bash        ordinary commands: aish only watches
          │                                    │           (status line, history, suggestions)
          │ ? question                         │
          ▼                                    ▼
        model ──▶ answer under your line     output, exit code: the context for the next ?
          │
          └──▶ a command: read-only ones run by themselves, the rest wait for your Enter
```

## Principles

1. **Invisible by default.** If you don't talk to the model, aish is indistinguishable from bash:
   your PS1, aliases, `.bashrc`, `vim` and `ssh` are untouched.
2. **Two or three steps to any action.** No settings menu, no dialogs.
3. **Propose, don't do.** The model puts a command into your input line or, with your permission,
   types it into your bash. Nothing runs unasked except read-only commands and, in `judge` mode,
   commands the judge allows (risky ones still ask).
4. **Instant.** Typing never waits for the network. Model suggestions catch up; they don't block.
5. **Quiet.** Network and model errors are one dim line, not a stack trace.
6. **The terminal's palette.** Only the 16 ANSI colors (your theme is respected), `dim` for
   secondary things, one accent. `NO_COLOR` turns it all off.

## Install, first run, update

```
curl -fsSL https://aadegtyarev.github.io/aish/install.sh | bash
```

On Debian/Ubuntu this adds the signed apt repository and installs the package; elsewhere it
installs a verified release tarball into `~/.local/bin`. Then it runs `aish init`. Unattended:
`curl … | bash -s -- --yes`.

**`aish init`** (also available in a session) asks a few one-line questions; Enter takes the
default:

```
Start aish: 1 — in every interactive bash, 2 — also in tmux, 3 — manually only [1]
config exists, keeping: ~/.config/aish/config.yaml          ← or model autodetection
Regenerate from autodetect (the old one goes to .bak)? [n]  ← only if a config exists
  ~/.bashrc  +3 lines
Apply? [Y]
```

- A block between `# >>> aish >>>` and `# <<< aish <<<` is added at the top of `~/.bashrc`; running
  `init` again replaces it, and the first change to a file leaves `<file>.aish-bak`. An interactive
  bash with a terminal then `exec`s aish. `aish init --remove` removes the blocks; `--yes` applies
  the defaults without questions. Without a terminal it only prints what it would do.
- `aish init` also asks whether `ssh` should mean `aish ssh` in aish's shells; `aish init ssh` asks
  only that.
- With no config, aish probes llama.cpp (`:8080`), ollama (`:11434`), LM Studio (`:1234`),
  `$OPENAI_API_KEY` and `$DEEPSEEK_API_KEY`, writes a config and says so in one line. Keys are
  written as `$VAR` references, never as values. An existing config is kept unless you
  regenerate it.
- `chsh` is never called. `AISH_DISABLE=1 bash` starts plain bash.

**Update.** `aish update` replaces a tarball install with the latest release (`--check` only looks).
For a package install it prints `sudo apt update && sudo apt install --only-upgrade aish`. When a
newer release exists, aish shows one dim line ` ↑ aish 0.2.0 — aish update` at most once a day
(`update_check: off` disables the check).

## Typing

Fish-style editing with grey suggestions from history, then from the model. Tab gives bash
completion.

| Keys | Action |
|---|---|
| →, End, Ctrl-F | accept the whole suggestion (at the end of the line) |
| Alt-→, Alt-F | accept one word of it |
| ←/→, Ctrl-B/F, Home/End, Ctrl-A/E | move |
| Alt-B/F, Ctrl-←/→, Alt-←/→ | move by word |
| Backspace, Ctrl-H, Del, Ctrl-D | delete (Ctrl-D on an empty line: end of input) |
| Ctrl-W, Alt-Backspace, Alt-D, Ctrl-U, Ctrl-K, Ctrl-Y | kill and yank |
| Ctrl-_, Ctrl-T | undo, transpose |
| ↑/↓, Ctrl-P/N | history, filtered by what you typed |
| Ctrl-R | inline fuzzy history search: ↑/↓ select, Enter takes it, Esc cancels |
| Tab | bash completion; one match is inserted, else a pager (Tab, Shift-Tab, arrows; Enter accepts, Esc reverts) |
| Ctrl-Space | ask the model for a suggestion now |
| Ctrl-Q | at the prompt: add or remove `? ` at the start of the line; while a program runs: [ask the model](#ask-from-any-program-ctrl-q) |
| Ctrl-C, Ctrl-L | clear the line, clear the screen |

Pasted text is inserted as is. Colors: an unknown first word is red, strings yellow, `$vars` cyan,
comments dim. The model suggests after a short pause, never for an empty line or when history
already has the exact continuation. A command name with one possible ending is completed without
the model; the model's commands that do not exist here are not shown, and one that would destroy
data when what you typed does not is cut before that part (`git checkout -- .` is `git checkout`).
The model sees the directory, the recent commands, the last one's output, your earlier commands with
the same name, and the lines of the command's help that fit the word being typed. For that aish runs
`--help` of the commands in `suggest: {help: [...]}` (a short list by default, `off` for none) and reads
man pages of the others; nothing you type is run.

Paths need no Tab: while one is typed, what is there is listed dim under the line (the first 10, then
`… 4 more · Tab`), and the first match is the grey suggestion unless history has one. That is after
`cd` (directories only), in the arguments of commands that take files (`cat`, `vim`, `cp`, `ls`, …), after
`>` and `<`, and for any word with a `/`. A `cd` from history is suggested only if it leads somewhere
from here. With nothing typed yet only `cd` gets a grey guess.

A running program (vim, ssh) gets your keys untouched.

After a command, aish shows a dim ` ✗ 2` if it failed and ` ✓ 14.2s` if it took over 5 seconds,
combined as ` ✗ 2 · 14.2s`; otherwise nothing. A
background job that ends while you are at the prompt gets one line above it
(` ✓ [1] cargo build · 2m13s`, ` ✗ [2] npm test · 41s · exit 1`) instead of bash's
`[1]+ Done`, also when it ended while another command ran (`kill %1`). `cmd &`, `jobs`,
`fg` and Ctrl-Z work as always, and `? what about job 2` gives the model the job list.

## Asking with `?`

A line `? text` goes to the model with context: the last command and its output, the directory, the
git state. A *block* is one command with its output and exit code.

```
$ cargo build
error[E0425]: cannot find value `x` in this scope
 ✗ 101

$ ? why                    ← a short question about the last block
 │ `x` is not declared in main.rs:12 — probably a typo, you meant `xs`.
 │ You can fix it like this:
$ sed -i '12s/\bx\b/xs/' src/main.rs        ← the command is in the input line

$ ? find the 10 biggest files here
$ du -ah . | sort -rh | head -10             ← Enter runs it; edit it first if you like
```

| Line | Does |
|---|---|
| `? text` | ask |
| `?` | chat mode on or off |
| `?N text` | take the last N blocks as context (default 1) |
| `?n` | new conversation (loaded skills are unloaded; memory.md stays) |
| `?c` | compact the conversation now |
| `?h` | this list (also at the end of `aish help`) |
| `? @name text` | load a skill until `? @-name` |
| `? @-name` | unload a skill (`@-all`: all) |

**Chat mode.** A bare `?` + Enter turns it on (`◇ chat on`): every new line starts with `? ` and the
right edge says `chat · Esc exit`. Delete the `? ` to run one bash command; the next line has it
again. Enter or Esc on a line holding only `? ` leaves the mode. It lasts for the session.

**The answer.** It streams under your line with a dim bar `│`, no frames. A dim row shows what is
going on (`│ ⠹ waiting · 4s`) and `Ctrl-C — cancel` after 10 s. Ctrl-C stops the answer (`│ ⏹`). A
command the model proposes lands in your input line or in a run prompt (below); Enter decides. Keys
typed while it streams are applied afterwards, except that they are dropped when the answer puts a
command into the input line. Models without function calling put a final ```` ```bash ```` block
into the input line.

**Conversation.** The next `?` remembers the earlier ones. When the conversation passes `compact.at`
(70%) of the context window, the next `?` first summarises it (`◇ compacted 12.4k → 1.1k tokens`);
`?c` does it now. If that fails, the oldest turns are dropped.

**The prefix.** In bash `?` is a glob, so only the prefix alone, prefix + space + text, prefix +
digits and prefix + one command letter go to the model; `?.txt`, `?? *` and `?foo` stay commands.
To run a bare `?` as a glob, write `\?`. `prefix:` picks another character from `?` `,` `@` `#`
`;`; with `#`, real comments need no space (`#text`).

## The agent

If the model supports function calling, `?` becomes a small loop: it gathers facts itself and
proposes commands that change things one at a time (at most 12 steps; Ctrl-C stops).

```
$ ? why doesn't it build
 │ Checking the status.
 │ $ git status · 12 lines                 ← a read-only command ran by itself
 │ Needs a build with logs:
$ cargo build 2>&1 | tail -30               ← in the input line; Enter runs it
...                                          ← the loop continues when the block ends
 │ The error is in main.rs:12, fixing…
```

```
? question ──▶ model ──┬──▶ read-only command ──── aish runs it ────────┐
                       ├──▶ other command ──── waits for you (run mode) ┤
                       │                                                ▼
                       │                      the output goes back to the model, the loop goes on
                       └──▶ a plain answer: the turn ends
```

**Read-only commands** (a built-in list: `ls`, `cat`, `grep`, `find`, `du`, `df`, `ps`,
`git status/diff/log`, …, plus your `allow:`) run by aish itself, outside your terminal, and leave a
dim `│ $ cmd · N lines`. Not read-only: anything with `;`, `&`, `$(…)`, `$VAR`, a glob, a redirect
into a file, or a pipe into a program that is not on the list.

**Everything else** depends on the run mode; `aish run` shows it, `aish run ask|judge|off` sets it
for the session, `--save` writes it to the config.

| Mode | A command that changes things | A risky one (sudo, `rm -rf`, …) |
|---|---|---|
| `ask` (default) | the prompt below: **Enter** runs it, **s** runs it and lets the judge decide for the rest of the session, **Esc** declines | the same prompt |
| `judge` | a separate model decides: `│ ⚖ allowed · reason` runs it, `│ ⚖ denied · reason` refuses it, anything else shows the prompt with the reason | the prompt, even when the judge allows (a deny still refuses) |
| `off` | goes into your input line and the turn pauses; you run it, the model continues when the block ends | the same |

```
│ ▶ apt list --upgradable
│   Enter run · s session · Esc no · ^C stop
```

The command is shown exactly as it will be typed; one over 12 rows is refused and the model splits
it. Keys pressed while you were typing don't count. **Enter** types the command into your bash as
if you had: its output is an ordinary block, sudo can ask for a password, Ctrl-C stops it, and the
model gets the exit code and the end of the output. After **Esc** the model may offer to put the
command in your input line instead. The judge (`run.judge`, by default the chat model) sees only
the command, the directory and your last question. Risky commands: sudo, `rm -r/-f`, dd, mkfs,
`curl | sh`, `chmod -R`, `git push --force`, interpreters and the like. In `off` mode, Ctrl-C or a
different command stops the agent.

**Tools.** `aish tools [run|files|web on|off]` switches them; an off tool is not offered to the
model. `tools: {run: off}` removes the run tool entirely, read-only commands included, which is
stronger than `aish run off`.

| Tool | Does |
|---|---|
| `run` | read-only or approved commands, optionally in the background (output goes to a log) |
| `read_block`, `find` | read an earlier block; search the last 100 commands and their output |
| `jobs`, `job_output` | list background jobs, read a job's log |
| `read_file` | read a file (secret files such as `~/.ssh/*`, `.env*` and aish's config are refused) |
| `skill_save` | write a skill file (only after `? @new-skill`) |
| `web_search`, `web_read` | see [Web](#web) |
| `memory`, `skill` | see [Memory and skills](#memory-skills-system-prompt) |
| `insert(command)` | hand you a command to run or edit: `Enter insert · Esc no · ^C stop`; nothing runs |
| `ask(question, choices?)` | ask you something; the next line starts with `? `, type the answer there (a number picks a choice). Esc skips; delete the `? ` to run a command instead (the question is dropped) |

A model without function support is detected from the provider's error and used in single-step
mode for the session; `tools: off` on the model forces that.

## Ask from any program: Ctrl-Q

`?` works at the prompt. While a program runs (`ssh`, `python`, `psql`, `docker exec`, a long build)
press **Ctrl-Q** (`keys: {ask: ...}` changes it).

```
  ssh prod · last 200 lines             ← dim context: the command and how much output
? why is this slow                      ← an ordinary input line
│ Looks like the disk is full of logs: ...
│   du -sh /var/log/* | sort -h | tail
  Enter — insert · Esc — close
```

- The overlay is a question screen over the program; the program's screen comes back when it
  closes. The program is not paused: its output is held, and a program that keeps writing waits.
  Nothing is lost, and what you type is not passed to it.
- Context is the tail of the program's output, the command and the directory.
- Tools: `read_block`, `find`, `jobs`, `job_output`, web search and reading; no commands and no
  local files (the program may be on another machine).
- If the answer ends with a command, **Enter** types it into the program without pressing Enter;
  you run it. A multi-line command is inserted only if the program uses bracketed paste.
- Esc closes. Ctrl-C cuts an answer in progress. Anything typed afterwards is a follow-up question.
  Ctrl-Q on an empty line closes the overlay and sends the program a real Ctrl-Q.

### A line for the program: Alt-Q

Alt-Q (`keys: {compose: ...}`) opens a line at the bottom of the screen, over the running program, with the
model's grey suggestions for the sentence you type:

```
> 
✎ why did the build fail?                 Enter insert · Esc
```

- → accepts the suggestion. **Enter** types the text into the program without pressing Enter. Esc, or
  Ctrl-C on an empty line, drops it. Alt-Enter starts a new line; a program without bracketed paste
  gets the lines joined with spaces.
- With `coach:` on or fix the coach checks the line too: after a pause in typing its verdict goes
  under it (`✎ Better: …`, `✎ ✓ Correct`; a long one wraps). A line the coach cannot check (a
  command, another language) shows nothing. Nothing is left behind when the line closes.
- Long text wraps and the line grows. The program's output is held meanwhile, as in the overlay.
- The program's screen stays: on the main screen it may move up to make room, a full-screen program
  redraws itself when the line closes.
- On a Russian keyboard layout the same key works. Alt-Q on an empty line sends the program a real Alt-Q.

## Memory, skills, system prompt

**Memory.** The model keeps short notes about you and your machines in `~/.config/aish/memory.md`
and gets them with every request (`memory:` sets the limit, `off` disables it). Each write shows a
row like `memory (-1 +2 lines)`; text that looks like a secret is refused. `aish memory` opens the
file. The Ctrl-Q overlay reads the notes but cannot change them.

**Skills.** A skill is a short note for a task, in `~/.config/aish/skills/<name>.md` (name:
`a-z0-9-`, up to 32 characters). The first line is `when: <topic and the words you type>`; the rest
is the body. A file without it, or over the limits, is never loaded.

```
deploy.md
when: deploy this site: staging, prod, rollback
./deploy.sh staging, only after the tests pass
prod only from main; ask me first
```

- `? @deploy roll out the release` loads the skill for the conversation; `@-deploy` unloads it,
  `@all` and `@-all` do both for every skill. A line of only tokens prints `◆ loaded deploy`. This
  works without `auto` and without tools, but not in the Ctrl-Q overlay.
- With `skills: {auto: on}` the model sees a catalog and loads skills itself (`◆ deploy`); they stay
  for `keep` questions. `pick: N` shows the N skills closest to your question in full, by words or,
  with `match:`, by embeddings.
- `aish skills` lists skills with their sizes and any limit errors, `aish skills <name>` edits one,
  and `? @new-skill …` has the model write one with you.

**System prompt.** `system: {append: …}` adds your rules, `system: {replace: …}` swaps the base text
(a text or a file). The reply language, tool guides and memory are always added. `suggest:` does the
same for command suggestions: the model must reply with the whole line, starting with what is typed.

## Web

`web_search(query)` and `web_read(url)` run by themselves and leave one dim line: `↗ search: query ·
duckduckgo`, `↗ host/path… · direct`. Each goes through a chain of backends (`web:` in the config);
an unavailable one is skipped. `provider` is the model's built-in search (`web: native` on the
model; on for OpenAI Responses). `direct` reads public addresses only. `web: off` turns both tools
off. The query or URL goes to a third-party service, so the query is always masked, even for a local
provider, and a URL with a secret is refused. Page text reaches the model as data, not instructions.

## Language coach

Off by default (`coach:`, or `aish coach on|fix|off [--save]`). You practise the reply language
(`language:`). With `fix`, one line comes with the answer to every question you type:

```
│ ✎ Better: How do I find the biggest files here?
│ Use `du -ah . | sort -rh | head`...
```

| Line | Means |
|---|---|
| `✎ Better: …` (dim) | a corrected version |
| `✎ ✓ Correct` (green) | nothing to correct (case and punctuation do not count) |
| `✎ Not checked: …` (dim) | why: another language, a slow or unavailable model, an unusable reply |

The coach is told that the text is usually about computers and to keep the commands, file names and
technical terms as they are: it fixes the wording, not the subject.

A correction may take 320 tokens (`coach_tokens:` in the config); raise it when a long question
comes back cut (`✎ Not checked: …`), lower it when the model rambles. The check is asked without
thoughts: the model knows the language, so the verdict comes at once.

It is a small request to the `chat` model; the line appears before the answer or right after
it, never inside it. A turn that is stopped or fails may have none. `on` also completes the question as grey
text while you type. The Alt-Q line is checked as well: there the verdict goes under the line.

## The `aish` command

Inside a session, `aish` (or the alias `ai`; `command:` renames or drops it) takes these:

| Command | Does |
|---|---|
| `aish status` | providers, roles and whether they answer |
| `aish models` | models by provider |
| `aish model [chat\|complete] <model>` | switch a role's model and save it (`aish chat <model>` is the same) |
| `aish profile [name]` | list profiles, or switch and save |
| `aish run`, `aish tools`, `aish coach` | the settings above; `--save` keeps them |
| `aish find <text>` | search this session's commands and output |
| `aish on`, `aish off` | model suggestions on or off |
| `aish memory`, `aish skills [name]` | edit memory.md, list or edit skills |
| `aish config` | put `${EDITOR:-vi} ~/.config/aish/config.yaml` in the input line |
| `aish init`, `aish update` | set up, update |
| `aish ssh`, `aish put` | see [aish ssh](#aish-ssh) |
| `aish help` | all of this (a bare `aish` is the same) |
| `aish help <command>`, `aish <command> --help` | that command's arguments and examples |

Arguments are completed: → accepts the suggestion, Tab lists the options. Outside a session
`status`, `config`, `help`, `models`, `model`, `profile`, `init`, `update`, `ssh` and `put` also
work as commands; other arguments go to bash. `aish update`, `aish ssh` and `aish put` run the aish
program itself; `ai ssh` and the like become `aish ssh` (the history keeps that form). The alias works
only as the first word of a line: `cd x && ai put f nas:` needs `aish`.

A model is an `alias` (if unique) or `provider/alias`. Switching edits only the role's line in the
config; if the file's shape is unusual, the change lasts for the session and a dim line says so. A
role may list several models: `aish model chat ds` puts that one first and keeps the rest as
fallbacks. When a model fails to connect, times out or answers 5xx/404 before the first token, the
next one is used (`↪ ds · mellum unavailable`) and the failed one is tried last for a minute.
`profiles:` are named sets of roles; with one active, `aish model` edits it.

**Lines that start with `aish`.** A line starting with the alias (`ai`) is always aish's: an
unknown word prints `unknown chst · did you mean chat?` and the help. With `aish`, the same happens
for a subcommand or a near typo of one (3 or more letters); anything else (`aish run.sh`,
`aish -c ls`) goes to bash.

## aish ssh

`aish ssh [ssh options] host` is `ssh` with aish on the server. The server needs bash 4.4+ and
Linux (x86_64, aarch64 or armv7). In this section, **the laptop** is the machine you run
`aish ssh` from.

```
aish ssh -p 2222 me@nas            # a login with aish on nas
aish ssh --local nas               # the laptop's models even if nas has its own aish
aish ssh --keep nas                # leave the binary on nas on exit
aish ssh --install nas             # install aish on nas and run its `aish init`
```

**Whose models.**

| The server | `aish ssh nas` | `aish ssh --local nas` |
|---|---|---|
| has its own aish with a config | its models, memory and config | the laptop's |
| has no aish (or no config) | the laptop's | the laptop's |

A host listed in `ssh: {local: [...]}` always gets the laptop's. One dim line says which:

```
aish ssh · nas: its own aish · --local for the laptop's models
aish ssh · nas: the laptop's models
```

**With the laptop's models:**

```
 laptop                                          server
 ──────                                          ──────
 aish ssh nas ═══════ one ssh connection ══════▶ aish  (copied to ~/.cache/aish)
 proxy holding your API keys ◀── forwarded port ── ? requests  (no keys on the server)
 memory.md, skills/ ◀──── on connect and exit ───▶ ~/.cache/aish/s-<id>/
 <Downloads>/aish/nas/ ◀───────────────────────── aish put FILE
```

There is one connection and one password. API keys never leave the laptop: the server reaches the
models through the proxy. On connect the server's changes to memory and skills come back and the
laptop's go out; on exit the server's changes come back; if a file changed on both sides, the
laptop's stays and the server's is saved as `<file>.<host>`, with a dim line listing it. `aish`
works in tmux panes on the server too. If the laptop is gone, `?` says
`the laptop is not connected: reconnect with aish ssh`.

The cost: during a session `memory.md`, `skills/` and your config without its keys are on the
server, readable by whoever can read that account (`ssh: {memory: off}` keeps memory off it), and
whoever can write there gets files applied on the laptop at the next connect (listed in the dim line).

**Cleanup.** On exit, once the server's changes are back, aish removes its binary and the laptop's
files from `~/.cache/aish`. They stay while another session of the laptop is connected or an aish
started from there still runs (a tmux pane, another laptop's session); when the connection broke; or
when something there could not be taken. The next clean exit removes them. Other laptops' files are
never touched. The next login copies the binary (about 7 MB) again, unless it was left there:
`aish ssh --keep nas` adds `nas` to `ssh: {keep: [...]}` (one dim line says so) and the binary stays
on it from then on; `ssh: {clean: off}` leaves it on every server. The laptop's files are removed
either way. To undo, edit the config: the next clean exit removes the binary.

**Files to the laptop.** On the server, `aish put FILE...` works only in a session with the laptop's models. It
sends files (up to 512 MiB each) to `<Downloads>/aish/<host>/` on the laptop (the XDG download
directory) and prints where. A taken name gets ` (1)`, ` (2)`: nothing is overwritten. Only regular
files are sent, not directories.

**Files to the server.** On the laptop (another terminal), `aish put FILE... host:[dir]` copies files
and directories with `scp`, over the connection of an open `aish ssh` to that host if there is one
(no second login; `nas:` finds a session to `me@nas`), else with a login of its own. Without `dir`
they go to the home directory. As with scp, files of the same name are overwritten, and a local name
with `:` is written `./a:b`. The laptop starts it: a server cannot read the laptop's files.

**Plain ssh.** A remote command, `-N`, `-W` and similar options, or no terminal give plain `ssh`.
If something fails on the way (unsupported architecture, no bash 4.4+), one dim line says why and
plain `ssh` runs over the same connection.

**Settings** (`ssh:`): `local` lists hosts that always get the laptop's models, `memory: off` keeps
memory.md off servers, `clean: off` leaves the binary on servers on exit, `keep` lists hosts where
it stays with `clean: on` (the default), `alias: on` makes `ssh` mean `aish ssh` in aish's shells.

`aish ssh --install host` puts the same binary at `~/.local/bin/aish` on the server and runs
`aish init` there; its models are autodetected and nothing is copied from the laptop. A rerun
updates the binary.

## Screen

What the dim signs mean:

| Sign | Means |
|---|---|
| ` ✗ 2`, ` ✓ 14.2s` | the last command failed (exit 2) / took over 5 s |
| ` ✓ [1] cmd · 2m13s`, ` ✗ [2] cmd · 41s · exit 1` | a background job ended |
| `│ …` | the model's answer |
| `│ ⠹ waiting · 4s` | the model is working; `│ ⏹` it was stopped |
| `│ $ cmd · N lines` | a read-only command the model ran |
| `│ ▶ cmd` + `Enter run · s session · Esc no · ^C stop` | a command waiting for you |
| `│ ⚖ allowed / denied · reason` | the judge's verdict |
| `↗ search: …`, `↗ host/path…` | the model searched the web / read a page |
| `◇ chat on`, `◇ compacted 12.4k → 1.1k` | chat mode, the conversation was summarised |
| `◆ deploy` | a skill was loaded |
| `memory (-1 +2 lines)` | the model changed its notes |
| `↪ ds · mellum unavailable` | a model failed, the next one answers |
| `✎ Better: …`, `✎ ✓ Correct`, `✎ Not checked: …` | the language coach (also under the Alt-Q line) |
| ` ↑ aish 0.5.0 — aish update` | a new release |

- **Right-edge hint.** A dim marker at the right edge of the input row: `?` normally, `[N] ?` with
  N background jobs, `⋯` while a model suggestion is slow, `chat · Esc exit` in chat mode. It is
  hidden when there is no room, when the input wraps, and with `NO_COLOR`, and it is not in
  scrollback.
- **Colors.** Suggestions, the answer bar and service lines are dim, errors and `✗` red, `✓` green,
  code in answers cyan, bold stays bold.
- **Narrow screens.** The UI works down to about 36 columns: long notices are cut with `…` and hints
  get shorter.

## Security and privacy

- Secrets are masked before text goes to a non-local provider (anything but localhost, LAN and
  `*.local`): `*_KEY=`, `*TOKEN*`, `Authorization:`, private keys, passwords in URLs. `mask: off` (or
  `on`) on a provider or a model overrides that. Web search and reading are always masked.
- Proxy: every outgoing request (models, web tools, `aish ssh`, `aish update`) follows `HTTPS_PROXY`
  / `HTTP_PROXY` by scheme (`ALL_PROXY` as the fallback; credentials in the URL work) and
  `NO_PROXY` (hosts, `.domain`, `*`, IPv4 CIDR). Loopback (`127.0.0.0/8`, `::1`, `localhost`) is
  always direct, so the local gateway and `aish put` never see the proxy.
- Variables you export in the session (keys referenced by the config, proxy settings) reach aish
  at the next prompt: the shell reports changes over a private channel only it can write to, and
  an unset variable counts as unset. Values are never logged, shown or sent to the model.
- Nothing runs without your Enter (or your `s`), except read-only commands. In `judge` mode risky
  commands still ask.
- A planted `.git/config` (a clean filter, `gpg.program`) can make read-only git
  commands run a program: the same risk as running the command yourself in that repository.
