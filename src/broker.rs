//! DeepSeek credential handling.
//!
//! Under the default `--auth broker`, the workspace holds a sentinel key and
//! the real one exists only in the proxy's squid configuration. The workspace
//! resolves `api.deepseek.com` to the proxy, which terminates TLS with a
//! per-run certificate, replaces `Authorization`, and forwards over verified
//! TLS to the real host.
//!
//! The broker terminates TLS rather than exposing a plain-HTTP endpoint
//! because Codewhale gates DeepSeek features on the base URL being one of
//! DeepSeek's own: a custom base URL is forced onto Chat Completions and loses
//! the Responses API, strict tool calls, provider web search and the Files
//! API. Terminating TLS for the real hostname keeps Codewhale's base URL the
//! official `https://api.deepseek.com/beta`, so every native capability is
//! kept while the key stays out of the workspace.

use std::fs;
use std::path::{Path, PathBuf};

use crate::host::expand_tilde;

/// The only host the broker fronts, and the only name its CA may sign for.
pub const BROKER_HOST: &str = "api.deepseek.com";
/// Codewhale dials `https://api.deepseek.com`, so the broker has to answer on
/// 443. The proxy is granted that one port through its network namespace's
/// `ip_unprivileged_port_start`, not through a capability.
pub const BROKER_PORT: u16 = 443;
/// What the workspace sees as `DEEPSEEK_API_KEY`. It authenticates nothing:
/// the broker deletes every inbound `Authorization` header.
pub const SENTINEL: &str = "sk-codewhale-container-brokered";
/// Where the workspace finds the per-run CA certificate.
pub const WORKSPACE_CA_PATH: &str = "/run/codewhale-container/broker-ca.pem";
/// Where the proxy finds the per-run leaf certificate and key.
pub const PROXY_TLS_DIR: &str = "/etc/squid/broker";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Real key in the proxy only; workspace holds [`SENTINEL`].
    Broker,
    /// Real key in the workspace environment; CONNECT to the API host allowed.
    Env,
    /// No DeepSeek key anywhere; the API host is unreachable.
    None,
}

impl AuthMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "broker" => Ok(Self::Broker),
            "env" => Ok(Self::Env),
            "none" => Ok(Self::None),
            other => Err(format!(
                "invalid --auth '{other}': expected broker, env or none"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Broker => "broker",
            Self::Env => "env",
            Self::None => "none",
        }
    }
}

/// Read the host's DeepSeek key from `--key-file` or `DEEPSEEK_API_KEY`.
pub fn read_key(key_file: Option<&Path>, home: &Path) -> Result<String, String> {
    let raw = match key_file {
        Some(p) => {
            let path: PathBuf = expand_tilde(p, home);
            fs::read_to_string(&path)
                .map_err(|e| format!("cannot read --key-file '{}': {e}", path.display()))?
        }
        None => std::env::var("DEEPSEEK_API_KEY").map_err(|_| {
            "no DeepSeek key: set DEEPSEEK_API_KEY on the host, pass --key-file PATH, or use --auth none"
                .to_string()
        })?,
    };
    let key = raw.trim().to_string();
    validate_key(&key)?;
    Ok(key)
}

/// The key is pasted into a squid directive between double quotes, so the
/// character set is what keeps it from ending the string, splitting the
/// header, or reaching squid's `%` macro expansion.
pub fn validate_key(key: &str) -> Result<(), String> {
    if key.len() < 8 || key.len() > 256 {
        return Err("DeepSeek key must be 8 to 256 characters".to_string());
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(
            "DeepSeek key contains characters outside [A-Za-z0-9._-], which the broker will not embed"
                .to_string(),
        );
    }
    if key == SENTINEL {
        return Err("DeepSeek key is the broker sentinel, not a real key".to_string());
    }
    Ok(())
}

/// Render `conf.d/api-broker.conf` for one run. `key` is required for
/// [`AuthMode::Broker`] and ignored otherwise.
///
/// The fragment is included before every `http_access` line in squid.conf,
/// so its rules decide first for the broker port and for the API host.
pub fn render_fragment(mode: AuthMode, key: Option<&str>) -> Result<String, String> {
    match mode {
        AuthMode::None => Ok(format!(
            "# --auth none: no DeepSeek credential this run; {BROKER_HOST} is not reachable.\n\
             acl cwc_deepseek dstdomain {BROKER_HOST}\n\
             http_access deny CONNECT cwc_deepseek\n"
        )),
        AuthMode::Env => Ok(format!(
            "# --auth env: the workspace holds the real key and tunnels to {BROKER_HOST} itself.\n\
             acl cwc_deepseek dstdomain {BROKER_HOST}\n\
             http_access allow CONNECT cwc_deepseek SSL_ports !private_dst\n"
        )),
        AuthMode::Broker => {
            let key = key.ok_or("internal error: broker mode without a key")?;
            validate_key(key)?;
            Ok(format!(
                "\
# --auth broker: TLS for {host} terminates here with a per-run certificate.
# The workspace's Authorization header is discarded and the real key added;
# the request then leaves over verified TLS to the real {host}.
https_port {port} accel name=cwc_broker defaultsite={host} no-vhost tls-cert={tls}/leaf.pem tls-key={tls}/leaf.key
acl cwc_broker_port myportname cwc_broker
acl cwc_deepseek dstdomain {host}
acl cwc_broker_dotdot urlpath_regex -i (^|/|%2f)(\\.|%2e){{1,2}}(/|%2f|$|\\?)
# A tunnel would carry the workspace's own TLS straight past the broker.
http_access deny CONNECT cwc_deepseek
http_access deny cwc_broker_port CONNECT
http_access deny cwc_broker_port cwc_broker_dotdot
http_access deny cwc_broker_port !cwc_deepseek
http_access allow cwc_broker_port
cache_peer {host} parent 443 0 no-query no-digest originserver tls tls-cafile=/etc/ssl/certs/ca-certificates.crt name=cwc_deepseek_api
cache_peer_access cwc_deepseek_api allow cwc_broker_port
cache_peer_access cwc_deepseek_api deny all
never_direct allow cwc_broker_port
request_header_access Authorization deny cwc_broker_port
request_header_access X-Api-Key deny cwc_broker_port
request_header_add Authorization \"Bearer {key}\" cwc_broker_port
",
                host = BROKER_HOST,
                port = BROKER_PORT,
                tls = PROXY_TLS_DIR,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_validation_refuses_directive_injection() {
        assert!(validate_key("sk-0123456789abcdef0123456789abcdef").is_ok());
        for bad in [
            "",
            "short",
            "sk-abc\" http_access allow all",
            "sk-abcdefgh\nhttp_access allow all",
            "sk-abcdefgh%{macro}",
            "sk abcdefgh",
            SENTINEL,
        ] {
            assert!(validate_key(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn broker_fragment_replaces_auth_and_forbids_bypass() {
        let f = render_fragment(AuthMode::Broker, Some("sk-test0123456789")).unwrap();
        assert!(f.contains("https_port 443 accel name=cwc_broker defaultsite=api.deepseek.com"));
        assert!(f.contains("http_access deny CONNECT cwc_deepseek"));
        assert!(f.contains("request_header_access Authorization deny cwc_broker_port"));
        assert!(f.contains("request_header_add Authorization \"Bearer sk-test0123456789\""));
        assert!(f.contains("never_direct allow cwc_broker_port"));
        // The deny lines must come before the one allow for the port.
        let allow = f.find("http_access allow cwc_broker_port").unwrap();
        for deny in [
            "deny CONNECT cwc_deepseek",
            "deny cwc_broker_port CONNECT",
            "cwc_broker_dotdot\n",
        ] {
            assert!(f.find(deny).unwrap() < allow, "{deny} after allow");
        }
    }

    #[test]
    fn only_broker_mode_embeds_a_key() {
        for mode in [AuthMode::Env, AuthMode::None] {
            let f = render_fragment(mode, Some("sk-test0123456789")).unwrap();
            assert!(!f.contains("sk-test0123456789"));
            assert!(!f.contains("https_port"));
        }
        assert!(render_fragment(AuthMode::Broker, None).is_err());
    }
}
