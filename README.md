# codewhale-container

Run [Codewhale](https://github.com/codewhale-hq/Codewhale) on DeepSeek V4.1 Flash in
rootless Podman, behind a default-deny proxy, with the DeepSeek key held by the proxy and
never by the agent.

```sh
export DEEPSEEK_API_KEY=sk-...          # stays on the host
codewhale-container                     # Codewhale's TUI, in $PWD
codewhale-container --continue          # Codewhale's own flags pass straight through
codewhale-container exec --auto "make the failing test pass"   # unattended: verified first
```

It is a sibling of [`agy-container`](https://github.com/lmmx/agy-container) and
[`claude-container`](https://github.com/lmmx/claude-container): the same shape (a per-run
internal network, a squid proxy, an optional SSH git gateway), applied to Codewhale's runtime.
One zero-dependency Rust binary; every Containerfile and script is embedded in it.

## What a run looks like

```
workspace (codewhale, uid 1000, no caps)  ──caged, internal, no DNS──┐
                                                                     ├─ proxy  ── HTTPS allowlist (CONNECT :3128)
                                                                     │          └─ api.deepseek.com broker (:443, holds the key)
                                                                     └─ git-gateway (--github; holds your ssh key)
```

- **Egress is default-deny.** Nothing but the DeepSeek broker is reachable until you add
  `--allow GROUP` or `--allow-host HOST`. Private, loopback and metadata ranges are refused
  even under `--unrestricted-network`. Every decision is appended to
  `~/.local/state/codewhale-container/egress.log`.
- **The key is brokered.** The agent's `DEEPSEEK_API_KEY` is a sentinel. `api.deepseek.com`
  resolves to the proxy, which terminates TLS with a per-run CA (name-constrained to that one
  host, its key deleted after signing), swaps in the real key, and forwards over verified TLS.
  Codewhale keeps its official base URL, so the Responses API, strict tool calls, DeepSeek web
  search and the Files API all keep working. See `docs/architecture.md` for why it is TLS and
  not a plain-HTTP endpoint.
- **Git without a GitHub credential inside.** `--github` (read) or `--github=push` routes git
  over SSH to a sidecar holding your key; `--git-repo OWNER/REPO` narrows it.
- **Unattended runs are gated.** Full Access, `exec --auto`, auto-review,
  `approval_policy = "never"`, and `fleet`/`workflow`/`lane`/`serve`/`app-server` start only after an in-container boundary check passes in that
  run's own topology (about 5 s). `codewhale-container container verify` runs it on demand.

## Native ergonomics

Runner options come first and stop at the first argument they do not own; everything after
goes to `codewhale` unchanged. Runner options never share a name with Codewhale's, and runner
actions live under `container`, so `codewhale-container doctor` is Codewhale's doctor.

Directories are mounted **at their host paths**, so `--continue`, saved sessions, receipts and
`--add-dir ~/ref` behave as they do outside the container.

| Runner option | Meaning |
|---|---|
| `--dir PATH`, `--read-only-workspace`, `--ro PATH`, `--rw PATH` | What is mounted, and how |
| `--allow GROUP`, `--allow-host HOST`, `--unrestricted-network`, `--probe` | What is reachable |
| `--auth broker\|env\|none`, `--key-file PATH` | Where the DeepSeek key lives |
| `--state NAME`, `--ephemeral` | Which Codewhale profile (`CODEWHALE_HOME`) |
| `--git`, `--github[=push]`, `--git-repo`, `--git-key` | Git identity and gateway |
| `--memory`, `--cpus`, `--pids`, `--build`, `--no-cache`, `--shell` | Resources, images, debugging |

Groups: `github`, `npm`, `pypi`, `crates`, `go`, `codewhale-cloud`.
Run `codewhale-container --help` for the full list.

## State and concurrency

Each `--state NAME` is an independent Codewhale profile under
`~/.local/share/codewhale-container/profiles/NAME/`, seeded once with
`provider = "deepseek"` and `default_text_model = "deepseek-flash"` (DeepSeek's id for
V4.1 Flash) and never rewritten. Concurrent runs get separate networks, sidecars and key
material; several runs on one profile share it the way several terminals share
`~/.codewhale`. `--ephemeral` gives a run a private copy of the profile's config only,
deleted afterwards.

This runner coordinates nothing between agents. Independent runs participate through the
repository's own mechanisms -- branches, pull requests, CI, review -- not through a shared
coordinator.

## Requirements

Rootless Podman with subordinate UID/GID ranges (`/etc/subuid`, `/etc/subgid`). Running as
root is refused. `codewhale-container container doctor` reports what it finds;
`container precondition` proves the internal network has no route out.

```sh
cargo install --path .
codewhale-container container build     # once; or let the first run build
```

## Tests

```sh
cargo test                       # unit tests and cross-file invariants
sh assets/git-policy-test.sh     # the git gate, no container needed
bash tests/podman_live.sh        # rootless boundary suite (never contacts DeepSeek)
```

## Scope

Codewhale version pinned in `assets/Containerfile.codewhale` (0.10.4, SHA-256 verified).
Only DeepSeek is brokered; other providers' keys written into a profile are readable by the
agent. `docs/journal/` records what has and has not been observed.
