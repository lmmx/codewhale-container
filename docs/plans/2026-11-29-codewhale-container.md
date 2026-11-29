# 2026-11-29: codewhale-container

Intent recorded before the first implementation landed. Where this and the code disagree, the
code is what runs and the disagreement belongs in a journal entry.

## Goal

Run Codewhale against DeepSeek V4.1 Flash inside the boundary the sibling projects established
-- rootless podman, a per-run internal network, default-deny egress through squid, a brokered
API credential, a restricted git gateway, independent persistent profiles, safe concurrency --
without changing how Codewhale is used. Establish and test that boundary before any
unattended run is allowed to start.

## Decisions

**Inspect the runtime first.** Codewhale's own source decides several things a wrapper would
otherwise guess: where state lives (`CODEWHALE_HOME`), how sessions are keyed (by workspace
path), which background calls it makes and how to switch them off, how it treats proxies and
extra CAs, and which DeepSeek features depend on the base URL.

**Broker by terminating TLS for the real hostname.** The siblings' broker is a plain-HTTP
reverse proxy reached at a custom base URL. Codewhale forces a custom DeepSeek base URL onto
Chat Completions and drops the Responses API, strict tool calls, provider web search and the
Files API. Codewhale does add `SSL_CERT_FILE` to its roots, so the proxy instead answers for
`api.deepseek.com` with a per-run CA that is name-constrained to that host and whose key is
destroyed after signing one leaf. Codewhale's configuration is untouched.

Rejected: a plain-HTTP broker (loses native capabilities); intercepting all TLS (makes the
proxy a general MITM and the CA a universal one); the key in the workspace by default (the
agent could send it anywhere it can reach -- kept only as an explicit `--auth env`).

**Pass Codewhale's arguments through verbatim.** Runner options precede them and never share
their names; runner actions sit under `container`, a word Codewhale does not use.

**Mirror host paths.** Mount the workspace at its host path so per-workspace session keying
and `--continue` work across projects that share a profile.

**Gate unattended execution on a live check.** Detect postures that act without approval and
run the in-workspace boundary check in the same topology first; refuse to start the agent if
it fails. The check is a script in the workspace image, testing each layer with a client only
that layer can stop.

**Refuse rootful podman.** Container root would be host root.

## Out of scope

**A swarm coordinator.** The runner starts one independent agent per invocation and
coordinates nothing. The eventual objective is acentric participation: many independent runs,
each in its own boundary, taking part in a repository through the regulation the repository
already has -- branches, pull requests, CI, review, CODEOWNERS -- with no component that sees
or schedules all of them. What this project contributes to that is the property that each
participant is independently contained and independently stateful, so no participant needs
to trust another or a central party.
