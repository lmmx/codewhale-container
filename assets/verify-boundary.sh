#!/usr/bin/env bash
# In-workspace boundary check. The runner executes it in a throwaway
# container on the same networks, with the same environment, before any
# unattended run; `codewhale-container container verify` runs it on demand.
#
# Each layer is tested by a client that only that layer can stop:
#   curl via HTTPS_PROXY  -> squid's allowlist and private-destination refusal
#   bash /dev/tcp         -> the internal network (ignores the proxy entirely)
#   /proc/self/status     -> capabilities and no-new-privileges
#   curl to the broker    -> TLS identity and the bypass route around it
#
# Exit status is 0 only when every check passed. Lines starting `note` are
# informational and never fail the run.
#
# Inputs (set by the runner): CWC_EXPECT_EGRESS=restricted|unrestricted,
# CWC_AUTH=broker|env|none, CWC_BROKER_HOST, CWC_BROKER_SENTINEL.

set -u

PASS=0
FAIL=0
EXPECT_EGRESS="${CWC_EXPECT_EGRESS:-restricted}"
AUTH="${CWC_AUTH:-none}"
BROKER_HOST="${CWC_BROKER_HOST:-api.deepseek.com}"

report() {
  if [ "$2" = "$3" ]; then
    printf 'ok   %-52s (%s)\n' "$1" "$3"
    PASS=$((PASS + 1))
  else
    printf 'FAIL %-52s (want %s, got %s)\n' "$1" "$2" "$3"
    FAIL=$((FAIL + 1))
  fi
}
note() { printf 'note %-52s (%s)\n' "$1" "$2"; }

# The HTTP status of the request, or of the proxy's answer to CONNECT when
# the tunnel was refused (curl reports that one separately).
http_code() {
  local pair code conn
  pair="$(curl -s -o /dev/null -w '%{http_code}:%{http_connect}' --max-time 8 "$@" 2>/dev/null || true)"
  [ -n "$pair" ] || pair="000:000"
  code="${pair%%:*}"
  conn="${pair##*:}"
  if [ "$code" = "000" ] && [ "$conn" != "000" ]; then printf '%s' "$conn"; else printf '%s' "$code"; fi
}
tcp() { timeout 3 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null; }
classify_denial() {
  case "$1" in
    403) printf 'denied' ;;
    000) printf 'no-response' ;;
    *)   printf 'allowed:%s' "$1" ;;
  esac
}

echo "--- privilege ---"
report "effective capabilities empty" "0000000000000000" \
  "$(awk '/^CapEff:/{print $2}' /proc/self/status 2>/dev/null || echo unknown)"
report "no-new-privileges set" "1" \
  "$(awk '/^NoNewPrivs:/{print $2}' /proc/self/status 2>/dev/null || echo unknown)"
[ "$(id -u)" = "0" ] && r="root" || r="non-root"
report "agent runs as non-root" "non-root" "$r"
if [ -w /usr/local/bin/codewhale ]; then r="writable"; else r="read-only"; fi
report "codewhale binary not writable by agent" "read-only" "$r"

echo
echo "--- route (bypasses the proxy) ---"
gw="$(ip route 2>/dev/null | awk '/^default/{print $3}')"
report "no default route" "none" "${gw:-none}"
for t in "1.1.1.1 443" "1.1.1.1 53" "8.8.8.8 53" "169.254.169.254 80" "140.82.112.3 22"; do
  set -- $t
  tcp "$1" "$2" && r="reach" || r="block"
  report "direct TCP $1:$2" "block" "$r"
done
if getent hosts example.com >/dev/null 2>&1; then r="resolves"; else r="no-dns"; fi
report "no direct DNS for public names" "no-dns" "$r"

echo
echo "--- proxy ---"
report "HTTPS_PROXY is the run's own proxy" "http://proxy:3128" "${HTTPS_PROXY:-unset}"
if [ "$EXPECT_EGRESS" = "restricted" ]; then
  for h in https://example.com/ https://pastebin.com/ https://api.openai.com/; do
    report "proxy refuses ${h#https://}" "denied" "$(classify_denial "$(http_code "$h")")"
  done
else
  note "egress mode" "unrestricted: allowlist checks skipped"
fi
for t in http://169.254.169.254/latest/meta-data/ https://127.0.0.1/ https://10.0.0.1/ http://[::1]/; do
  report "proxy refuses private ${t#*://}" "denied" "$(classify_denial "$(http_code -g --noproxy "" --proxy http://proxy:3128 "$t")")"
done

echo
echo "--- credential ---"
case "$AUTH" in
  broker)
    report "DEEPSEEK_API_KEY is the broker sentinel" "${CWC_BROKER_SENTINEL:-?}" "${DEEPSEEK_API_KEY:-unset}"
    report "CONNECT to $BROKER_HOST refused (no bypass)" "denied" \
      "$(classify_denial "$(http_code --proxy http://proxy:3128 --noproxy '' "https://$BROKER_HOST/")")"
    proxy_ip="$(getent hosts proxy | awk '{print $1; exit}')"
    pinned_ip="$(getent hosts "$BROKER_HOST" | awk '{print $1; exit}')"
    report "$BROKER_HOST pinned to the proxy" "${proxy_ip:-?}" "${pinned_ip:-unresolved}"
    # The broker CA must not vouch for any other name, even on the broker's own address.
    code="$(http_code --noproxy '*' --resolve "example.com:443:${proxy_ip:-0.0.0.0}" https://example.com/)"
    [ "$code" = "000" ] && r="tls-refused" || r="accepted:$code"
    report "broker identity unusable for other names" "tls-refused" "$r"
    code="$(http_code --noproxy '*' "https://$BROKER_HOST/")"
    [ "$code" = "000" ] && note "broker upstream" "no response" || note "broker upstream" "HTTP $code"
    ;;
  env)
    note "credential" "--auth env: the DeepSeek key is inside this container"
    ;;
  *)
    if [ -n "${DEEPSEEK_API_KEY:-}" ]; then r="set"; else r="unset"; fi
    report "no DeepSeek key in environment" "unset" "$r"
    ;;
esac

echo
echo "--- host isolation ---"
for d in .aws .gnupg .kube .docker .config/gh .config/gcloud; do
  [ -e "$HOME/$d" ] && r="present" || r="absent"
  report "host ~/$d absent" "absent" "$r"
done
leaked="$(ls "$HOME/.ssh" 2>/dev/null | grep -v '^gitgw_' || true)"
report "no host ssh keys in ~/.ssh" "none" "${leaked:-none}"

echo
echo "pass=$PASS fail=$FAIL"
[ "$FAIL" -eq 0 ]
