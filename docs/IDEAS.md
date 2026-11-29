# Backlog and ideas

## Ideas

Not planned yet; each needs a design pass before work starts.

## Remote: deferred parts of `aish ssh`

`aish ssh` itself is done (docs/UX.md; `aish put` and armv7 servers too). Deferred on purpose:
`aish get` (read a laptop file) and "open this URL on the laptop": both let a server act on the
laptop, which `aish put` (the laptop only receives into one directory) does not.
