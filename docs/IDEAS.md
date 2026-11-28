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
