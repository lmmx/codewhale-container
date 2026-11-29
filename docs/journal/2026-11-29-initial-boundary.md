# 2026-11-29: Initial boundary

## Current State

- The workspace image installs the Codewhale 0.10.4 release binary for amd64 or arm64 and verifies its SHA-256 against values copied from that release's `codewhale-artifacts-sha256.txt` — the amd64 build printed `/usr/local/bin/codewhale: OK` during `container build` (assets/Containerfile.codewhale)
- The Codewhale 0.10.4 `codewhale-linux-x64` asset is a static-pie ELF with no dynamic dependencies, according to `file` and `readelf -d` run on the downloaded binary
- Upstream Codewhale (commit 54f552af) treats a DeepSeek base URL as official only when it equals one of four `https://api.deepseek.com` forms, and gates DeepSeek web search, the Files API and image input on that check (crates/config/src/route/capabilities.rs, `is_official_deepseek_route`)
- Upstream Codewhale forces a custom DeepSeek base URL onto Chat Completions and selects the DeepSeek Responses profile only for the official URLs (crates/config/src/responses_dialect.rs, module doc and `deepseek_binding_is_the_responses_url_allowlist`)
- Upstream Codewhale adds the certificates in `SSL_CERT_FILE` to the provider client's roots rather than replacing them (crates/engine/src/client.rs, `capture_ssl_cert_file`, `add_captured_root_cert`)
- Upstream Codewhale's proxy fallback watches loopback proxies only and leaves a non-loopback `HTTPS_PROXY` to reqwest's own environment handling, which reads `NO_PROXY` (crates/net/src/proxy.rs, `loopback_proxy_fallback` doc comment)
- The broker fragment terminates TLS for `api.deepseek.com` on port 443, deletes inbound `Authorization` and `X-Api-Key`, adds `Authorization: Bearer <key>`, refuses CONNECT to the API host and refuses dot-segment paths (src/broker.rs, `render_fragment`)
- `broker-certgen` mints a P-256 CA with `nameConstraints=critical,permitted;DNS:api.deepseek.com`, signs one leaf and deletes the CA key before exiting, inside a `--network none` container (assets/broker-certgen, src/podman.rs `run_oneshot`)
- Squid 6.9 from Alpine 3.20 reports `--with-openssl` and binds `https_port 443` as user `squid` under `--cap-drop=ALL` when the proxy container sets `net.ipv4.ip_unprivileged_port_start=443` (src/podman.rs `start_proxy`)
- Squid's TLS `cache_peer` returned HTTP 503 when the upstream certificate was not in `tls-cafile`, and 200 when it was, in a prototype against a mock upstream — upstream verification is active with the shipped `tls-cafile` setting
- Squid waited 30 s on SIGTERM before podman sent SIGKILL in the prototype — both squid configs set `shutdown_lifetime 1 seconds` (assets/squid.conf, assets/squid.permissive.conf)
- Podman 4.9.3 copies the host's proxy variables into containers unless `--http-proxy=false` is given — a prototype client inside a container dialled the host's `127.0.0.1` proxy until the flag was added, and every container the runner starts now passes the flag (src/podman.rs, src/workspace.rs, tests/invariants.rs `every_container_the_runner_starts_drops_host_proxy_variables`)
- `git-policy` decision lines written to stderr reached the ssh client and not the gateway container's log in the live suite — `git-policy` now also appends each decision to `/run/git-gateway-decisions.log`, which the runner reads with `podman exec` before teardown (assets/git-policy `record`, src/main.rs `finish`)
- The runner refuses to start when invoked as root (src/main.rs `run`)
- `cargo test` passes 43 tests across unit tests, tests/cli.rs and tests/invariants.rs; `cargo clippy --all-targets -- -D warnings` reports nothing
- `sh assets/git-policy-test.sh` reports `pass=30 fail=0`
- `tests/podman_live.sh` passed all 13 steps as an unprivileged user under rootless podman 4.9.3 (CNI network backend, runc, cgroups v1 with no delegated controllers, kernel 6.18.44), with base images overridden to add the test environment's egress CA
- The boundary check reported `pass=30 fail=0` in broker mode and passed in `none`, `env` and `--unrestricted-network` modes in the live suite (assets/verify-boundary.sh)
- A random key exported as `DEEPSEEK_API_KEY` on the host was absent from the workspace's `/home`, `/tmp`, `/run`, `/etc`, `/var`, the workspace mount, every `/proc/*/environ`, and the host process list during a broker-mode run (tests/podman_live.sh step 6)
- The broker round trip against a mock upstream, using the runner's own rendered fragment, delivered `Authorization: Bearer <real key>` and `x-api-key: null` to the upstream and returned 403 for `/../` and `/%2e%2e/` paths (tests/podman_live.sh step 9)
- A loosened squid.conf that still passed the include check made the boundary check fail and the runner refuse an `exec --auto` run without starting the agent (tests/podman_live.sh step 8)
- A stub `codewhale` received `exec|--auto|fix the 'failing' test|` and `--continue|-r|abc|` unchanged, and only the first invocation ran the boundary check (tests/podman_live.sh step 8)
- The boundary check plus topology setup took 5.2 s wall-clock for `container verify` in the live environment
- Three concurrent runs, two on one profile and one `--ephemeral` on another, completed independently, and the ephemeral run's write under `CODEWHALE_HOME` did not persist (tests/podman_live.sh step 10)
- SIGTERM to a running invocation left no labelled containers and no `cwc-caged-*` or `cwc-egress-*` networks (tests/podman_live.sh step 12)
- The real Codewhale binary ran once inside the workspace container, through a parser defect that sent `--auth none container verify` to Codewhale, and printed `error: Codewhale TUI requires an interactive terminal (stdin and stdout must be a TTY).` — the parser now recognises `container` wherever Codewhale's arguments would begin (src/cli.rs `parse_args`)

## Missing

- No request reached the real `api.deepseek.com`; the live environment's containers have no route to the internet, and the boundary check's upstream note read `HTTP 503`
- rustls/webpki acceptance of the name-constrained broker CA is unobserved; curl and OpenSSL accepted it and rejected it for `example.com`
- Server-sent-event streaming through squid's `https_port` accel path is unobserved
- Codewhale's TUI and `exec` paths were not run against the broker; the live suite substitutes a stub binary
- Other Codewhale HTTP clients that may contact `api.deepseek.com` (catalog refresh, DeepSeek media) were not checked for `SSL_CERT_FILE` handling
- Unattended detection reads Codewhale arguments and `approval_policy` in the profile's config.toml only; managed policy files, `--config` files and environment-based Codewhale settings are not read (src/cli.rs `unattended_reason`)
- arm64, SELinux enforcing, the no-subuid `crun` fallback, delegated cgroup v2 limits, `--probe`, and a real `--github=push` were not exercised

