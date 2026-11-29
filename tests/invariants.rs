//! Facts that two files must agree on, each checked by reading both.
//!
//! Every pairing here is between a constant the runner uses and a literal in
//! an asset baked into an image, where a mismatch fails only at run time and
//! often silently (a check that tests nothing, a CA nobody trusts).

use codewhale_container::broker;
use codewhale_container::gitgateway::{DECISION_LOG, GIT_GATEWAY_PORT};

const SRC_PODMAN: &str = include_str!("../src/podman.rs");
const SRC_WORKSPACE: &str = include_str!("../src/workspace.rs");
const ENTRY: &str = include_str!("../assets/codewhale-entry");
const VERIFY: &str = include_str!("../assets/verify-boundary.sh");
const CERTGEN: &str = include_str!("../assets/broker-certgen");
const CF_PROXY: &str = include_str!("../assets/Containerfile.proxy");
const CF_CODEWHALE: &str = include_str!("../assets/Containerfile.codewhale");
const GW_ENTRY: &str = include_str!("../assets/git-gateway-entrypoint");
const GW_POLICY: &str = include_str!("../assets/git-policy");
const SQUID: &str = include_str!("../assets/squid.conf");
const SQUID_PERMISSIVE: &str = include_str!("../assets/squid.permissive.conf");
const SSHD: &str = include_str!("../assets/sshd_gitgateway.conf");

#[test]
fn entrypoint_reads_the_ca_where_the_runner_mounts_it() {
    assert!(ENTRY.contains(&format!("broker_ca={}", broker::WORKSPACE_CA_PATH)));
}

#[test]
fn certgen_writes_the_files_squid_and_the_workspace_read() {
    for f in ["ca.pem", "leaf.pem", "leaf.key"] {
        assert!(CERTGEN.contains(f), "certgen does not write {f}");
    }
    let frag =
        broker::render_fragment(broker::AuthMode::Broker, Some("sk-test0123456789")).unwrap();
    assert!(frag.contains(&format!("tls-cert={}/leaf.pem", broker::PROXY_TLS_DIR)));
    assert!(frag.contains(&format!("tls-key={}/leaf.key", broker::PROXY_TLS_DIR)));
    // The CA key must not survive the script.
    assert!(CERTGEN.contains("rm -f ca.key"));
    assert!(CERTGEN.contains("nameConstraints=critical,permitted;DNS:$host"));
}

#[test]
fn proxy_image_has_the_directories_the_runner_mounts_into() {
    assert!(CF_PROXY.contains(broker::PROXY_TLS_DIR));
    assert!(CF_PROXY.contains("/etc/squid/conf.d"));
    assert!(CF_PROXY.contains("COPY broker-certgen /usr/local/bin/broker-certgen"));
}

#[test]
fn squid_includes_are_the_files_the_runner_mounts() {
    for f in ["allow.conf", "api-broker.conf"] {
        let path = format!("/etc/squid/conf.d/{f}");
        assert!(
            SQUID.contains(&format!("include {path}")),
            "squid.conf lacks {path}"
        );
        assert!(
            SRC_PODMAN.contains(&path),
            "podman.rs does not mount {path}"
        );
    }
    assert!(SQUID_PERMISSIVE.contains("include /etc/squid/conf.d/api-broker.conf"));
}

#[test]
fn boundary_check_reads_the_variables_the_runner_sets() {
    for var in [
        "CWC_EXPECT_EGRESS",
        "CWC_AUTH",
        "CWC_BROKER_HOST",
        "CWC_BROKER_SENTINEL",
    ] {
        assert!(VERIFY.contains(var), "verify-boundary.sh ignores {var}");
        assert!(
            SRC_WORKSPACE.contains(&format!("\"{var}\"")),
            "workspace.rs never sets {var}"
        );
    }
    assert!(VERIFY.contains("http://proxy:3128"));
    assert!(SRC_WORKSPACE.contains("http://proxy:3128"));
}

#[test]
fn boundary_check_is_installed_under_the_name_the_runner_invokes() {
    assert!(CF_CODEWHALE.contains("COPY verify-boundary.sh /usr/local/bin/verify-boundary"));
    assert!(SRC_WORKSPACE.contains("Entry::Verify => a.push(\"verify-boundary\".into())"));
}

#[test]
fn gateway_policy_variables_match_between_runner_entrypoint_and_gate() {
    for var in ["CWC_GITGW_PUSH", "CWC_GITGW_REPOS"] {
        assert!(SRC_PODMAN.contains(var), "podman.rs never sets {var}");
        assert!(GW_ENTRY.contains(var), "entrypoint never writes {var}");
        assert!(GW_POLICY.contains(var), "git-policy never reads {var}");
    }
    assert!(GW_ENTRY.contains("CWC_GITGW_POLICY_OK=1"));
    assert!(GW_POLICY.contains("CWC_GITGW_POLICY_OK"));
    assert!(SSHD.contains(&format!("Port {GIT_GATEWAY_PORT}")));
    let default = format!("CWC_GITGW_DECISION_LOG:-{DECISION_LOG}");
    assert!(GW_POLICY.contains(&default), "git-policy writes elsewhere");
    assert!(GW_ENTRY.contains(&default), "entrypoint creates elsewhere");
}

#[test]
fn every_container_the_runner_starts_drops_host_proxy_variables() {
    // run/create sites in podman.rs: proxy, gateway, precondition, oneshot.
    assert!(SRC_PODMAN.matches("\"--http-proxy=false\"").count() >= 4);
    assert!(SRC_WORKSPACE.contains("\"--http-proxy=false\""));
}
