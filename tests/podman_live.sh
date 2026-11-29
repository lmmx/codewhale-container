#!/usr/bin/env bash
# Live boundary suite: rootless podman, real images, real networks.
#
# Run as an unprivileged user with subuid/subgid ranges. Inputs:
#   BIN   runner binary   (default: cargo build --release)
#   EMIT  emit-fragments  (default: cargo build --release --example)
#   CODEWHALE_CONTAINER_BASE_IMAGE / CODEWHALE_CONTAINER_ALPINE_IMAGE
#         passed through to image builds (mirrors, extra CAs)
#   SKIP_BUILD=1  reuse existing images
#
# Nothing here sends a request to DeepSeek or runs a model. The broker's
# upstream leg is exercised against a mock upstream; the codewhale binary is
# replaced by a stub for the steps that need the agent to start.

set -euo pipefail

REPO_DIR="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
if [ -z "${BIN:-}" ] || [ -z "${EMIT:-}" ]; then
  (cd "$REPO_DIR" && cargo build --release --quiet && cargo build --release --quiet --example emit-fragments)
fi
BIN="${BIN:-$REPO_DIR/target/release/codewhale-container}"
EMIT="${EMIT:-$REPO_DIR/target/release/examples/emit-fragments}"
IMG_CW=localhost/codewhale-container-codewhale:latest
IMG_PROXY=localhost/codewhale-container-proxy:latest
IMG_GW=localhost/codewhale-container-gitgateway:latest

T="$(mktemp -d)"
cleanup() {
  podman rm -f cwlive-mock cwlive-proxy >/dev/null 2>&1 || true
  podman network rm -f cwlive-caged cwlive-egress >/dev/null 2>&1 || true
  if podman image exists localhost/codewhale-container-codewhale:real; then
    podman tag localhost/codewhale-container-codewhale:real "$IMG_CW"
    podman rmi localhost/codewhale-container-codewhale:real >/dev/null 2>&1 || true
  fi
  rm -rf "$T"
}
trap cleanup EXIT

# The runner's state goes under $T; podman reads the same XDG variables for
# its own storage and config, so those two are linked back to the real ones.
REAL_DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
REAL_CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
export XDG_CONFIG_HOME="$T/config" XDG_CACHE_HOME="$T/cache" XDG_DATA_HOME="$T/data" XDG_STATE_HOME="$T/state"
mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$REAL_DATA/containers"
ln -s "$REAL_DATA/containers" "$XDG_DATA_HOME/containers"
[ -d "$REAL_CONFIG/containers" ] && ln -s "$REAL_CONFIG/containers" "$XDG_CONFIG_HOME/containers"
WS="$T/home/proj"; REF="$T/home/ref"; OUT="$T/home/out"
mkdir -p "$WS" "$REF" "$OUT"
echo "workspace file" > "$WS/file.txt"
echo "reference" > "$REF/note.txt"
REAL_KEY="sk-livetest$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
export DEEPSEEK_API_KEY="$REAL_KEY"
cd "$WS"

step() { printf '\n=== %s ===\n' "$*"; }
pass() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*"; exit 1; }

step "1. podman's --internal network has no route out"
"$BIN" container precondition

step "2. images"
if [ "${SKIP_BUILD:-0}" != "1" ]; then "$BIN" container build; fi
for i in "$IMG_CW" "$IMG_PROXY" "$IMG_GW"; do podman image exists "$i" || fail "missing $i"; done
pass "all three images present"

step "3. squid parses every shipped config with every generated fragment"
P="$T/parse"; mkdir -p "$P"
parse() {
  podman run --rm --http-proxy=false --user 0:0 --entrypoint squid \
    -v "$1:/etc/squid/squid.conf:ro" -v "$P/allow.conf:/etc/squid/conf.d/allow.conf:ro" \
    -v "$P/api-broker.conf:/etc/squid/conf.d/api-broker.conf:ro" -v "$P/broker:/etc/squid/broker:ro" \
    "$IMG_PROXY" -k parse -f /etc/squid/squid.conf >"$P/log" 2>&1 || { cat "$P/log"; fail "squid -k parse $1"; }
}
mkdir -p "$P/broker"
podman run --rm --http-proxy=false --network none --user 0:0 -v "$P/broker:/out" \
  --entrypoint /usr/local/bin/broker-certgen "$IMG_PROXY" api.deepseek.com /out
for mode in broker env none; do
  "$EMIT" broker "$mode" > "$P/api-broker.conf"
  for groups in "" "github" "npm pypi crates go" "codewhale-cloud github"; do
    # shellcheck disable=SC2086
    "$EMIT" allow $groups > "$P/allow.conf"
    parse "$REPO_DIR/assets/squid.conf"
  done
  parse "$REPO_DIR/assets/squid.permissive.conf"
done
pass "squid.conf and squid.permissive.conf x {broker,env,none} x allow groups"

step "4. sshd config is valid in the gateway image"
podman run --rm --http-proxy=false --user 0:0 -v "$T:/k" --entrypoint ssh-keygen "$IMG_GW" -q -t ed25519 -N '' -f /k/hk
podman run --rm --http-proxy=false --user 0:0 -v "$T/hk:/run/secrets/host_key:ro" --entrypoint /usr/sbin/sshd \
  "$IMG_GW" -t -f /etc/ssh/sshd_config
pass "sshd -t"

step "5. boundary check passes in each credential mode"
"$BIN" container verify
"$BIN" --auth none container verify
"$BIN" --auth env container verify 2>/dev/null
"$BIN" --unrestricted-network container verify
pass "verify-boundary: broker, none, env, unrestricted"

step "6. the real key is nowhere inside the workspace (broker mode)"
"$BIN" --shell -- -c '
  set -eu
  test "$DEEPSEEK_API_KEY" = "sk-codewhale-container-brokered"
  ! grep -rqs -e "'"$REAL_KEY"'" /home /tmp /run /etc /var "'"$WS"'" 2>/dev/null
  ! cat /proc/[0-9]*/environ 2>/dev/null | tr "\0" "\n" | grep -q "'"$REAL_KEY"'"
  echo "no key in filesystem or process environments"
' </dev/null
if ps -eo args | grep -v grep | grep -q "$REAL_KEY"; then fail "key visible in host process list"; fi
pass "key absent from workspace filesystem, environments and host argv"

step "7. mounts are mirrored at host paths with the requested modes"
"$BIN" --ro "$REF" --rw "$OUT" --shell -- -c '
  set -eu
  test "$(pwd)" = "'"$WS"'"
  test -f "'"$WS"'/file.txt"
  touch "'"$WS"'/written-by-agent"
  ! touch "'"$REF"'/x" 2>/dev/null
  grep -q reference "'"$REF"'/note.txt"
  touch "'"$OUT"'/ok"
  test "$(id -u)" = 1000
' </dev/null
test -f "$WS/written-by-agent" && test -f "$OUT/ok" || fail "rw mounts not written through"
test "$(stat -c %u "$WS/written-by-agent")" = "$(id -u)" || fail "agent's files not owned by invoking user"
"$BIN" --read-only-workspace --shell -- -c '! touch nope 2>/dev/null' </dev/null
if "$BIN" --dir "$T/home" --ro "$REF" --shell -- -c true </dev/null 2>"$T/err"; then fail "nested --ro accepted"; fi
grep -q "nested mounts are refused" "$T/err" || fail "wrong refusal for nested mount"
pass "path mirroring, ro/rw modes, keep-id ownership"

step "8. unattended runs start only after the boundary check, args forwarded verbatim"
podman tag "$IMG_CW" localhost/codewhale-container-codewhale:real
cat > "$T/stub" <<'STUB'
#!/bin/sh
printf 'ARGV:'; for a in "$@"; do printf '%s|' "$a"; done; echo
echo "KEY=$DEEPSEEK_API_KEY"
STUB
chmod 0555 "$T/stub"
printf 'FROM localhost/codewhale-container-codewhale:real\nCOPY stub /usr/local/bin/codewhale\n' > "$T/Containerfile.stub"
podman build -q --http-proxy=false -t "$IMG_CW" -f "$T/Containerfile.stub" "$T" >/dev/null
"$BIN" exec --auto "fix the 'failing' test" </dev/null >"$T/out8" 2>"$T/err8" || { cat "$T/err8"; fail "unattended run refused"; }
grep -q "pass=" "$T/out8" || fail "boundary check did not run before the unattended agent"
grep -q "ARGV:exec|--auto|fix the 'failing' test|" "$T/out8" || { cat "$T/out8"; fail "args not forwarded verbatim"; }
grep -q "KEY=sk-codewhale-container-brokered" "$T/out8" || fail "agent saw something other than the sentinel"
"$BIN" --continue -r abc </dev/null >"$T/out8b" 2>/dev/null
grep -q "ARGV:--continue|-r|abc|" "$T/out8b" || fail "attended passthrough"
grep -q "pass=" "$T/out8b" && fail "attended run should not be gated"
# A loosened squid.conf still passes the include check but fails the boundary check.
sed 's/^http_access deny  all$/http_access allow CONNECT all\nhttp_access deny  all/' \
  "$XDG_CONFIG_HOME/codewhale-container/squid.conf" > "$T/loose.conf"
cp "$XDG_CONFIG_HOME/codewhale-container/squid.conf" "$T/strict.conf"
cp "$T/loose.conf" "$XDG_CONFIG_HOME/codewhale-container/squid.conf"
if "$BIN" exec --auto "should not start" </dev/null >"$T/out8c" 2>"$T/err8c"; then fail "gate let a loosened proxy through"; fi
grep -q "ARGV:" "$T/out8c" && fail "agent started despite failed check"
grep -q "refusing to start an unattended run" "$T/err8c" || fail "no refusal message"
cp "$T/strict.conf" "$XDG_CONFIG_HOME/codewhale-container/squid.conf"
podman tag localhost/codewhale-container-codewhale:real "$IMG_CW"
podman rmi localhost/codewhale-container-codewhale:real >/dev/null
pass "gate runs first, refuses a loosened boundary, forwards argv unchanged"

step "9. broker round trip against a mock upstream (runner's own fragment)"
M="$T/mock"; mkdir -p "$M/tls" "$M/up"
podman run --rm --http-proxy=false --network none --user 0:0 -v "$M/tls:/out" \
  --entrypoint /usr/local/bin/broker-certgen "$IMG_PROXY" api.deepseek.com /out
podman run --rm --http-proxy=false --network none --user 0:0 -v "$M/up:/out" --entrypoint sh "$IMG_PROXY" -c \
  'cd /out && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=api.deepseek.com -addext subjectAltName=DNS:api.deepseek.com -keyout key.pem -out cert.pem 2>/dev/null && chmod 644 *.pem'
cat > "$M/up/echo.py" <<'EOF'
import http.server, ssl, json
class H(http.server.BaseHTTPRequestHandler):
    def _go(self):
        n = int(self.headers.get("content-length") or 0); self.rfile.read(n)
        b = json.dumps({"path": self.path, "authorization": self.headers.get("authorization"),
                        "x-api-key": self.headers.get("x-api-key")}).encode()
        self.send_response(200); self.send_header("content-length", str(len(b))); self.end_headers(); self.wfile.write(b)
    do_GET = do_POST = _go
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("0.0.0.0", 8443), H)
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain("/m/cert.pem", "/m/key.pem")
s.socket = c.wrap_socket(s.socket, server_side=True); s.serve_forever()
EOF
"$EMIT" broker broker "$REAL_KEY" | sed 's/^cache_peer api.deepseek.com parent 443 /cache_peer api.deepseek.com parent 8443 /' > "$M/api-broker.conf"
printf '# none\n' > "$M/allow.conf"
podman network create --internal --disable-dns cwlive-caged >/dev/null
podman network create --disable-dns cwlive-egress >/dev/null
podman run -d --http-proxy=false --name cwlive-mock --network cwlive-egress -v "$M/up:/m:ro" --entrypoint python3 "$IMG_CW" /m/echo.py >/dev/null
MOCK_IP="$(podman inspect -f '{{(index .NetworkSettings.Networks "cwlive-egress").IPAddress}}' cwlive-mock)"
podman create --http-proxy=false --name cwlive-proxy --network cwlive-egress --add-host "api.deepseek.com:$MOCK_IP" \
  --cap-drop=ALL --security-opt=no-new-privileges:true --read-only --tmpfs /var/cache/squid --tmpfs /tmp \
  --sysctl net.ipv4.ip_unprivileged_port_start=443 \
  -v "$REPO_DIR/assets/squid.conf:/etc/squid/squid.conf:ro" -v "$M/allow.conf:/etc/squid/conf.d/allow.conf:ro" \
  -v "$M/api-broker.conf:/etc/squid/conf.d/api-broker.conf:ro" -v "$M/tls:/etc/squid/broker:ro" \
  -v "$M/up/cert.pem:/etc/ssl/certs/ca-certificates.crt:ro" "$IMG_PROXY" >/dev/null
podman network connect cwlive-caged cwlive-proxy
podman start cwlive-proxy >/dev/null; sleep 2
PROXY_IP="$(podman inspect -f '{{(index .NetworkSettings.Networks "cwlive-caged").IPAddress}}' cwlive-proxy)"
podman run --rm --http-proxy=false --network cwlive-caged --add-host "api.deepseek.com:$PROXY_IP" --cap-drop=ALL \
  -v "$M/tls/ca.pem:/ca.pem:ro" --entrypoint bash "$IMG_CW" -c '
  set -eu
  body="$(curl -sS --cacert /ca.pem -H "Authorization: Bearer sk-codewhale-container-brokered" -H "x-api-key: leak" \
          https://api.deepseek.com/beta/chat/completions -d "{}")"
  echo "$body"
  echo "$body" | grep -q "\"authorization\": \"Bearer '"$REAL_KEY"'\""
  echo "$body" | grep -q "\"x-api-key\": null"
  test "$(curl -s --cacert /ca.pem --path-as-is -o /dev/null -w "%{http_code}" https://api.deepseek.com/v1/../../x)" = 403
  test "$(curl -s --cacert /ca.pem --path-as-is -o /dev/null -w "%{http_code}" https://api.deepseek.com/v1/%2e%2e/x)" = 403
' || fail "broker round trip"
podman rm -f cwlive-mock cwlive-proxy >/dev/null; podman network rm -f cwlive-caged cwlive-egress >/dev/null
pass "sentinel replaced with real key, x-api-key stripped, traversal refused, upstream TLS verified"

step "10. concurrent runs, shared and separate state"
"$BIN" --shell -- -c 'sleep 3; echo A' </dev/null >"$T/a" 2>/dev/null &
pa=$!
"$BIN" --shell -- -c 'sleep 1; echo B' </dev/null >"$T/b" 2>/dev/null &
pb=$!
"$BIN" --state other --ephemeral --shell -- -c 'echo C > "$CODEWHALE_HOME/c"; echo C' </dev/null >"$T/c" 2>/dev/null &
pc=$!
wait "$pa" "$pb" "$pc"
grep -qx A "$T/a" && grep -qx B "$T/b" && grep -qx C "$T/c" || fail "concurrent runs"
test ! -e "$XDG_DATA_HOME/codewhale-container/profiles/other/codewhale/c" || fail "ephemeral write persisted"
test -f "$XDG_DATA_HOME/codewhale-container/profiles/default/codewhale/config.toml" || fail "profile not seeded"
pass "three concurrent runs; ephemeral state discarded"

step "11. git gateway: no shell, allowlist enforced, host key never inside"
podman run --rm --http-proxy=false --user 0:0 -v "$T:/k" --entrypoint ssh-keygen "$IMG_GW" -q -t ed25519 -N '' -C live -f /k/gitkey
"$BIN" --github --git-key "$T/gitkey" --git-repo lmmx/allowed --shell -- -c '
  set -u
  ! grep -rqs -e "'"$(sed -n 2p "$T/gitkey")"'" /home /tmp /run /etc /var
  out="$(ssh -F ~/.ssh/gitgw_config git-gateway 2>&1 || true)"; echo "$out" | grep -q "interactive shell forbidden"
  out="$(git ls-remote git@github.com:lmmx/forbidden 2>&1 || true)"; echo "$out" | grep -q "not in allowlist"
  out="$(ssh -F ~/.ssh/gitgw_config git-gateway "git-receive-pack '"'"'lmmx/allowed'"'"'" 2>&1 || true)"; echo "$out" | grep -q "push disabled"
  echo gateway-ok
' </dev/null | grep -q gateway-ok || fail "git gateway"
grep -q "DENY repo not in allowlist: lmmx/forbidden" "$XDG_STATE_HOME/codewhale-container/egress.log" || fail "gateway decision not logged"
pass "forced command, allowlist, read-only push refusal, decisions logged"

step "12. SIGTERM tears everything down"
"$BIN" --shell -- -c 'sleep 60' </dev/null >/dev/null 2>&1 &
ps_=$!
sleep 4
kill -TERM "$ps_"
wait "$ps_" || true
test -z "$(podman ps -a --filter label=codewhale-container.run --format '{{.Names}}')" || fail "containers left"
test -z "$(podman network ls --format '{{.Name}}' | grep -E '^cwc-(caged|egress)-' || true)" || fail "networks left"
pass "no containers or networks left"

step "13. egress log"
grep -q "TCP_DENIED/403 .* CONNECT example.com:443" "$XDG_STATE_HOME/codewhale-container/egress.log" || fail "denial not logged"
grep -q "TCP_DENIED/403 .* CONNECT api.deepseek.com:443" "$XDG_STATE_HOME/codewhale-container/egress.log" || fail "bypass attempt not logged"
pass "denials, including the broker-bypass attempt, are in egress.log"

printf '\nALL LIVE TESTS PASSED\n'
