# Architecture: what is trusted, and what is not

This document records *assumptions*, not implementation. It names components and files but
never line numbers or function signatures -- those go stale, and belong in the code or in a
dated `docs/journal/` entry. The test for whether something belongs here: would it still be
true after a rewrite that kept the same security properties?

## The boundary this program draws

One sentence: **an untrusted workspace running Codewhale is given a route to the network that
it cannot reconfigure, a DeepSeek endpoint that never puts the DeepSeek key inside it, and a
route to GitHub that never puts a GitHub credential inside it.**

```
        trusted                                                  external
   ┌──────────────┐  DeepSeek key, ssh key, the allowlist,  ┌──────────────────┐
   │     host     │  the flags (per run, never baked)        │ api.deepseek.com │
   └──────┬───────┘                                          │ github.com, ...  │
          │                                                  └───▲──────────▲───┘
          ▼                                                      │ TLS,     │ ssh,
   ┌──────────────┐        ┌───────────────────────────┐        │ verified │ pinned
   │  git-gateway │        │ proxy (squid)             │────────┘          │
   │  holds the   │────────│ :3128 allowlist (CONNECT) │                   │
   │  GitHub key  │        │ :443  broker for          │                   │
   └──────▲───────┘        │       api.deepseek.com,   │                   │
          │   egress net   │       holds DeepSeek key  │                   │
          └────────────────┴─────────────▲─────────────┘───────────────────┘
          │                              │
          │   caged (internal: no route out, no DNS)
          │                              │
   ┌──────┴──────────────────────────────┴──┐
   │  workspace: codewhale, uid 1000,        │
   │  no capabilities, no-new-privileges     │
   │                 untrusted               │
   └─────────────────────────────────────────┘
```

The workspace is on `caged` alone. `caged` is internal, so the workspace's only ways out are
through the two containers on both networks, and it can reconfigure neither. Every run gets its
own pair of networks, its own sidecars and its own key material, so concurrent runs share
nothing at the network layer.

## Who is trusted

- **The host is trusted.** Both credentials come from it. Nothing here survives a compromised
  host.
- **The workspace is not trusted.** Assume the agent reads every file it can reach, runs
  arbitrary commands as its own user, and is actively trying to leave or to exfiltrate.
- **The proxy is trusted, and is therefore a target.** It holds the DeepSeek key. Its image,
  its squid configuration and the per-run fragments are security-sensitive.
- **The gateway is trusted, and is therefore a target.** It holds the GitHub key. Its image,
  sshd and `git-policy` are security-sensitive.
- **DeepSeek and GitHub are external.** The proxy verifies DeepSeek's certificate against the
  system roots; the gateway verifies GitHub's pinned host key.

## What the broker guarantees

- The workspace never holds the DeepSeek key. It holds a fixed sentinel string that
  authenticates nothing: the proxy deletes every inbound `Authorization` and `X-Api-Key`
  header on the broker port and adds its own.
- Codewhale's configuration is unchanged: its base URL stays DeepSeek's official one. This is
  why the broker terminates TLS instead of exposing a plain-HTTP endpoint -- Codewhale gates
  the Responses API, strict tool calls, provider web search and the Files API on the base URL
  being one of DeepSeek's own hosts.
- The workspace trusts one extra CA, minted per run, name-constrained to `api.deepseek.com`,
  whose private key is deleted after it signs the one leaf. Trusting it adds trust for that
  name only, and nothing that runs later can use it to sign another.
- There is no tunnel around the broker: a CONNECT to the API host is refused, so the agent
  cannot reach DeepSeek with TLS the proxy does not terminate.

## What it does not guarantee

- It does not limit what the agent can *do* with the key's authority. Anything in the
  workspace can send requests through the broker and spend the account's credit. The broker
  narrows the credential to one host; it does not meter it.
- `--auth env` gives up the broker entirely. The key is then in the agent's environment and
  the agent can send it to any host it can reach.
- It does not cover other providers. Codewhale supports many; only DeepSeek is brokered. A key
  for another provider written into the profile is readable by the agent.
- Codewhale's own permission system (approval policy, file-tool workspace limits) is left as
  Codewhale configures it. Codewhale's OS sandbox (bubblewrap) cannot start inside a container
  with no capabilities and reports itself absent; the container is the sandbox.

## What the gateway guarantees, and does not

As in the sibling projects: the workspace holds a per-run keypair worthless off the internal
network; no session becomes a shell, tunnel, forward or agent socket; requests are validated
and rebuilt, never forwarded as received; authority is narrowed to read or write and
optionally a named set of repositories. It does not narrow what the key can reach without
`--git-repo`, and it does not cover the GitHub HTTPS API, which `--github` opens through the
proxy with no credential attached.

## Unattended execution

A run that will act without a person approving each step -- Full Access, `exec --auto`,
auto-review, an approval policy of `never` in arguments or profile, or a Codewhale subcommand
that runs agents or serves an agent API (`fleet`, `workflow`, `lane`, `serve`, `app-server`) --
starts only after the
boundary check passes in that run's own topology: same networks, same proxy configuration,
same credential mode. The check runs in a throwaway workspace container and tests each layer
with a client only that layer can stop. If it fails, the agent is never started.

Detection is a trigger for the check, not a permission system. A missed detection runs the
agent without the check; it does not run it outside the boundary.

## Structural hazards

**The broker answers on the API host's real name.** The workspace's `/etc/hosts` pins
`api.deepseek.com` to the proxy, and the host is in `NO_PROXY` so clients dial that address
rather than asking the proxy for a tunnel. If a future Codewhale client ignored `NO_PROXY`,
its CONNECT would be refused and it would fail loudly; it would not silently bypass the
broker.

**One file on disk holds the DeepSeek key.** The per-run broker fragment sits in a 0700 run
directory, readable inside it because rootless podman mounts files as the container's root and
squid runs as its own user. The directory is removed at teardown.

**The proxy is still reached with no authentication.** The workspace trusts whatever answers to
`proxy:3128` and to `api.deepseek.com:443` on `caged`. Only the runner's own containers are on
`caged`, which is what makes that acceptable.

**Podman forwards host proxy variables by default.** Every container the runner starts passes
`--http-proxy=false`. A host proxy URL may carry credentials, and a forwarded proxy setting
would also route the workspace somewhere other than its own proxy.

**Path mirroring is load-bearing for state.** The workspace and extra directories are mounted
at their host paths because Codewhale keys `--continue` and saved sessions on the workspace
path. Mounting everything at one fixed path would merge every project's sessions in a shared
profile.

**Files arrive owned by root.** Rootless podman maps the invoking user to root inside a
container, so mounted credential-shaped files are made readable by the account that reads
them, inside a directory no other host user can traverse. The host's own files are never
re-permissioned.

## Where to make a change

- The decision the git gate makes: `assets/git-policy`, with `assets/git-policy-test.sh`.
- What the broker accepts and forwards: `src/broker.rs`; its TLS identity: `assets/broker-certgen`.
- What the workspace may reach over HTTPS: `src/allow.rs` and `assets/squid.conf`.
- What the workspace is, and what it is handed: `src/workspace.rs`, `assets/Containerfile.codewhale`.
- What the boundary check tests: `assets/verify-boundary.sh`.
- Observations about a specific run: a dated entry in `docs/journal/`.
