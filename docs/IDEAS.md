# Backlog and ideas

## Ideas

Not planned yet; each needs a design pass before work starts.

## Remote: aish on servers over ssh

On `ssh host`, offer to put aish there (`Enter` this session · `i` install ·
`n` no · `N` never). One ControlMaster connection for auth, the binary from the
GitHub release (checked against SHA256SUMS), model requests tunnelled back to
the laptop's configured models over a forwarded unix socket (keys never leave
the laptop; only configured models, no general proxy). `aish get`/`aish put` for
files and "open this URL on the laptop" over the same channel.

## Skills: tiny notes, loaded on demand

Skills are short notes for a task (how a project's deploy script works, how
this machine's backups run, house style for commit messages). aish has its own
format and folder; other harnesses' skills are not read.

**Format.** `~/.config/aish/skills/<name>.md`, name `[a-z0-9-]`, at most 32
characters. No header: the first non-empty line says when to use the skill (it
is the catalog line), the rest is the body.

```
deploy.md
deploy this site: staging, prod, rollback
./deploy.sh staging, only after the tests pass
prod only from main; ask me first
rollback: ./deploy.sh rollback <tag>
```

**Settings** (`skills: off` turns everything off):

```yaml
skills:
  auto: off     # on: the model sees the catalog and loads skills itself
  desc: 120     # catalog line limit, characters
  body: 2000    # body limit, characters
  pick: 0       # > 0: the catalog shows only the N best matches in full
```

A skill over a limit is never loaded or listed. `aish skills` says which
one and why (`deploy: body 2400/2000`). `@deploy` on such a skill prints the
same line instead of loading it.

**Manual loading (always on).** `? @deploy roll out the release` attaches the
body to the question. The question is kept in the conversation with the body,
so follow-up questions still see it. Works with models without tools.

**Automatic loading (`auto: on`).** The last user message carries the catalog,
one `name: line` per skill, in the dynamic context. The prompt prefix stays
stable for the cache. The model calls `skill(name)` and gets the body. A dim row
`◆ deploy` shows it. A second load in the same conversation answers "already
loaded above". Without skills, there is no catalog and no tool.

**Picking (`pick: N`).** Catalog lines are ranked by word overlap between the
question plus cwd and the skill's name plus line. Words are lowercased and cut
to 5 characters, so Russian word forms match. The N best get full lines; the
rest are listed by name only (`more: backup, vpn`). Vectors over a local
embedding model (`match: <model>`) are a later option, if words pick badly.

**Commands.**

- `aish skills`: one row per skill: name, sizes, a ✗ and the reason when a
  limit is broken, and the catalog size in characters.
- `aish skills <name>`: open the skill in the editor; a missing one starts
  from a stub.

**Writing skills with the model.** `@new-skill` is built in and only loaded by
hand. Its body is the form, the current limits and how to write: imperative,
one fact per line, a catalog line with the words users actually type. It also
gives the model `skill_save(name, text)` for the rest of the conversation.
That call checks the limits and refuses secrets, like `memory`, then writes the
file. The dim row `◆ saved deploy (430 chars)` shows the result.

Not planned: import, project skills, auto-attaching bodies, other harnesses'
folders.
