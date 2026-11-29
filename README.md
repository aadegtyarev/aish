# aish

Your bash plus a fish-style line editor (grey suggestions, fuzzy history, a completion pager). The
model speaks only when you ask:

```
$ cargo build
error[E0425]: cannot find value `x` in this scope
 ✗ 101

$ ? why
 │ `x` is not declared in main.rs:12 — probably a typo, you meant `xs`.
$ sed -i '12s/\bx\b/xs/' src/main.rs        ← the fix is in your input line; Enter runs it
```

**Ctrl-Q** asks from inside any running program (ssh, python, psql). Inspired by fish, Warp and
atuin. Docs: [how it works](docs/UX.md), [all settings](docs/config.example.yaml).

## Install

```
curl -fsSL https://aadegtyarev.github.io/aish/install.sh | bash
```

On Debian/Ubuntu this adds the signed apt repository and installs the package (asking once before
using sudo); elsewhere it installs a verified release tarball into `~/.local/bin`. Then it runs
`aish init`. Unattended: `curl … | bash -s -- --yes`.

Other ways:

- Debian/Ubuntu package (amd64, arm64, armhf): `sudo apt install ./aish_<ver>_amd64.deb`, then
  `aish init`.
- Static tarball (x86_64, aarch64, armv7): unpack and run `./install.sh` (`--prefix DIR`,
  `--no-init`).
- From source: `./install.sh` builds with cargo (or docker via `./dev.sh`) and installs.

If something goes wrong, `AISH_DISABLE=1 bash` starts plain bash.

## First steps

- `? why is the build failing` asks the model about the last command. The answer streams under
  your line; a proposed command lands in your input line, and Enter runs it.
- A bare `?` turns on chat mode: every line starts with `? `. Esc leaves it.
- **Ctrl-Q** while a program runs opens a question screen over it; the program's screen comes
  back when it closes.
- → accepts the grey suggestion. Tab completes, Ctrl-R searches history.
- `aish help` lists the commands, `aish config` opens the config. The first run detects local
  models (llama.cpp, ollama, LM Studio) and `$OPENAI_API_KEY` / `$DEEPSEEK_API_KEY`.

## What else

- **Agent:** runs read-only commands itself, asks before anything else
  ([more](docs/UX.md#the-agent)).
- **Run modes:** `aish run ask|judge|off` decides who approves commands
  ([more](docs/UX.md#the-agent)).
- **Memory:** notes about you and your machines, kept between sessions
  ([more](docs/UX.md#memory-skills-system-prompt)).
- **Skills:** short task notes you load with `? @name`
  ([more](docs/UX.md#memory-skills-system-prompt)).
- **Web:** search and page reading for the model ([more](docs/UX.md#web)).
- **Language coach:** corrects your questions in the reply language
  ([more](docs/UX.md#language-coach)).
- **aish ssh:** `ssh` with aish on the server: its own, or yours with the laptop's models (API keys
  never leave the laptop) ([more](docs/UX.md#aish-ssh)).
- **Models and profiles:** `aish models`, `aish model`, `aish profile`
  ([more](docs/UX.md#the-aish-command)).

## Update and remove

- Package: `sudo apt update && sudo apt install --only-upgrade aish`. Tarball: `aish update`
  (`--check` only looks).
- `aish init --remove` removes aish from `~/.bashrc` and tmux; then remove the package or
  `~/.local/bin/aish`.

## Development

Building, checks and packaging: [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## License

MIT.
