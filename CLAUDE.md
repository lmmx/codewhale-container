# codewhale-container

A Rust runner that starts Codewhale (DeepSeek V4.1 Flash) in a rootless podman container
with a controlled route out: an internal network, a squid proxy holding the allowlist and the
DeepSeek key, and optionally a git sidecar holding a GitHub credential the container cannot
read.

## Reading order

Read the smallest thing that answers the question. These are listed in that order.

1. **The code's own comments.** They explain why a line is the way it is, at the line. A change
   that invalidates a comment must edit it in the same diff.
2. **`docs/architecture.md`** when a change touches a trust boundary -- what the workspace may
   reach, what holds a credential, what a sidecar is permitted to be. It records assumptions
   only, and names no line numbers.
3. **`docs/journal/`** for what was observed on a specific date, including failures and their
   causes. Entries are snapshots and are not edited to stay current; a later entry supersedes
   an earlier one. `docs/JOURNAL.md` is the format they follow, and it is strict.
4. **`docs/plans/`** for intent that predates the implementation. Where a plan and the code
   disagree, the code is what runs and the disagreement belongs in a journal entry.

## Working here

- Assets under `assets/` are baked into images, not mounted, with the proxy's `squid.conf` as
  the exception. Editing one and rerunning without `--build` runs the previous version.
- `assets/git-policy-test.sh` runs under plain `sh` with no container and no network. Run it
  after any change to the gate.
- `tests/podman_live.sh` is the boundary suite. Run it as an unprivileged user with rootless
  podman after any change to a Containerfile, a squid config, the broker or the workspace
  arguments. It never contacts DeepSeek and never runs a model.
- An invariant spanning two files belongs in a test that reads both (`tests/invariants.rs`),
  rather than in prose in either.
- The runner has no crate dependencies. Keep it that way: it holds a credential.
- The workspace is the only untrusted container. Anything that would put the DeepSeek key, a
  GitHub key, or a host proxy setting inside it is a boundary change, not a convenience.

## No AI attribution

No AI attribution goes into this repository's history or PR metadata: no `Co-authored-by` for
an AI, no `Claude-Session:` or session links, no "Generated with/by" footers, and no AI author
or committer identity. Commits are authored and committed as `Louis Maddox
<louismmx@gmail.com>`. The `no AI attribution` check (`.github/workflows/no-ai-attribution.yml`)
fails a PR whose commits, title or body carry any of these, and fails on master if one gets
through.
