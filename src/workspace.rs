//! The `podman run` arguments for the workspace container: the one container
//! the agent runs in, and the only one treated as untrusted.

use std::path::PathBuf;

use crate::broker::{self, AuthMode};
use crate::gitgateway::GitGatewaySession;
use crate::host::HostEnv;
use crate::mounts::Mount;
use crate::podman::IMAGE_CODEWHALE;

pub const CONTAINER_HOME: &str = "/home/codewhale";

/// What the agent process is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// `codewhale ARGS...`
    Codewhale(Vec<String>),
    /// `bash ARGS...` (`--shell`)
    Shell(Vec<String>),
    /// The boundary check, run in place of the agent.
    Verify,
}

#[derive(Clone)]
pub struct WorkspaceSpec<'a> {
    pub name: String,
    pub run_id: String,
    pub role: &'static str,
    pub workdir: PathBuf,
    pub mounts: Vec<Mount>,
    pub codewhale_home: PathBuf,
    pub caged_net: String,
    pub proxy_ip: String,
    pub gitgw_ip: Option<String>,
    pub auth: AuthMode,
    pub broker_ca: Option<PathBuf>,
    pub git_gateway: Option<&'a GitGatewaySession>,
    pub host_gitconfig: Option<PathBuf>,
    pub unrestricted: bool,
    pub memory: String,
    pub cpus: Option<String>,
    pub pids_limit: u32,
    pub tty: bool,
    pub entry: Entry,
}

pub fn podman_args(spec: &WorkspaceSpec, host: &HostEnv) -> Vec<String> {
    let se = host.selinux_volume_suffix();
    let mut a: Vec<String> = Vec::new();
    let push = |v: &mut Vec<String>, items: &[&str]| v.extend(items.iter().map(|s| s.to_string()));

    if !host.has_subuid_mapping && host.has_crun {
        push(&mut a, &["--runtime", "crun"]);
    }
    push(
        &mut a,
        &[
            "run",
            "--rm",
            "--http-proxy=false",
            "--name",
            &spec.name,
            "--label",
            &format!("codewhale-container.run={}", spec.run_id),
            "--label",
            &format!("codewhale-container.role={}", spec.role),
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges:true",
            "--workdir",
            &spec.workdir.to_string_lossy(),
        ],
    );
    // stdin stays attached in every mode: `codewhale exec` reads a piped
    // prompt from it, and the TUI needs it with the tty.
    a.push(if spec.tty { "-it" } else { "-i" }.to_string());

    // Map the image's uid 1000 onto the invoking user so files the agent
    // writes in the workspace are the user's own on the host.
    if host.has_subuid_mapping {
        a.push("--userns=keep-id:uid=1000,gid=1000".into());
    } else if host.has_crun {
        push(
            &mut a,
            &[
                "--uidmap",
                "1000:0:1",
                "--gidmap",
                "1000:0:1",
                "--user",
                "1000:1000",
                "--sysctl",
                "net.ipv4.ping_group_range=1000 1000",
            ],
        );
    }

    if host.cgroups.pids {
        a.push(format!("--pids-limit={}", spec.pids_limit));
    } else {
        a.push("--ulimit".into());
        a.push(format!("nproc={0}:{0}", spec.pids_limit));
    }
    if !spec.memory.eq_ignore_ascii_case("none") && host.cgroups.memory {
        a.push(format!("--memory={}", spec.memory));
        a.push(format!("--memory-swap={}", spec.memory));
    }
    if let (Some(c), true) = (&spec.cpus, host.cgroups.cpu) {
        a.push(format!("--cpus={c}"));
    }

    // Only the internal network. Names are pinned in /etc/hosts because the
    // network has no DNS: nothing on it can resolve a name the runner did
    // not write down.
    push(&mut a, &["--network", &spec.caged_net]);
    a.push("--add-host".into());
    a.push(format!("proxy:{}", spec.proxy_ip));
    if let Some(ip) = &spec.gitgw_ip {
        a.push("--add-host".into());
        a.push(format!("git-gateway:{ip}"));
    }
    let mut no_proxy = vec!["localhost", "127.0.0.1", "::1", "proxy", "git-gateway"];
    if spec.auth == AuthMode::Broker {
        // The broker answers for the API host on the proxy's address. The
        // host is also listed in NO_PROXY: a CONNECT for it is refused, so
        // the client must dial the pinned address itself.
        a.push("--add-host".into());
        a.push(format!("{}:{}", broker::BROKER_HOST, spec.proxy_ip));
        no_proxy.push(broker::BROKER_HOST);
    }
    let no_proxy = no_proxy.join(",");

    let mut env: Vec<(String, String)> = vec![
        ("HOME".into(), CONTAINER_HOME.into()),
        (
            "CODEWHALE_HOME".into(),
            format!("{CONTAINER_HOME}/.codewhale"),
        ),
        ("HTTPS_PROXY".into(), "http://proxy:3128".into()),
        ("HTTP_PROXY".into(), "http://proxy:3128".into()),
        ("https_proxy".into(), "http://proxy:3128".into()),
        ("http_proxy".into(), "http://proxy:3128".into()),
        ("NO_PROXY".into(), no_proxy.clone()),
        ("no_proxy".into(), no_proxy),
        // Codewhale's own background calls. Each is refused by the proxy
        // anyway; switching them off keeps them out of the log and out of
        // the agent's error output.
        ("CODEWHALE_TELEMETRY".into(), "0".into()),
        ("CODEWHALE_NO_UPDATE_CHECK".into(), "1".into()),
        ("CODEWHALE_DISABLE_MODELS_DEV_FETCH".into(), "1".into()),
        ("CODEWHALE_DISABLE_CLOUD_FACTS".into(), "1".into()),
        ("CWC_AUTH".into(), spec.auth.as_str().into()),
        ("CWC_BROKER_HOST".into(), broker::BROKER_HOST.into()),
        (
            "CWC_EXPECT_EGRESS".into(),
            if spec.unrestricted {
                "unrestricted"
            } else {
                "restricted"
            }
            .into(),
        ),
    ];
    match spec.auth {
        AuthMode::Broker => {
            env.push(("DEEPSEEK_API_KEY".into(), broker::SENTINEL.into()));
            env.push(("CWC_BROKER_SENTINEL".into(), broker::SENTINEL.into()));
        }
        AuthMode::Env | AuthMode::None => {}
    }
    for var in ["TERM", "COLORTERM", "LANG", "LC_ALL", "NO_COLOR"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() {
                env.push((var.into(), v));
            }
        }
    }
    for (k, v) in &env {
        a.push("-e".into());
        a.push(format!("{k}={v}"));
    }
    if spec.auth == AuthMode::Env {
        // Name only: podman copies the value from its own environment, which
        // the runner sets on the podman process. A value here would sit in
        // the host's process list for the whole run.
        a.push("-e".into());
        a.push("DEEPSEEK_API_KEY".into());
    }

    for m in &spec.mounts {
        a.push("-v".into());
        a.push(m.volume_arg(se));
    }
    a.push("-v".into());
    a.push(format!(
        "{}:{CONTAINER_HOME}/.codewhale:rw{se}",
        spec.codewhale_home.display()
    ));
    if let Some(ca) = &spec.broker_ca {
        a.push("-v".into());
        a.push(format!(
            "{}:{}:ro{se}",
            ca.display(),
            broker::WORKSPACE_CA_PATH
        ));
    }
    if let Some(gc) = &spec.host_gitconfig {
        a.push("-v".into());
        a.push(format!(
            "{}:{CONTAINER_HOME}/.gitconfig:ro{se}",
            gc.display()
        ));
    }
    if let Some(gw) = spec.git_gateway {
        for (src, dst) in [
            (&gw.client_key, "gitgw_key"),
            (&gw.client_known_hosts, "gitgw_known_hosts"),
            (&gw.client_ssh_config, "gitgw_config"),
        ] {
            a.push("-v".into());
            a.push(format!(
                "{}:{CONTAINER_HOME}/.ssh/{dst}:ro{se}",
                src.display()
            ));
        }
        a.push("-v".into());
        a.push(format!(
            "{}:/etc/codewhale-container/gitconfig-gateway:ro{se}",
            gw.client_gitconfig_gateway.display()
        ));
        a.push("-e".into());
        a.push("GIT_CONFIG_SYSTEM=/etc/codewhale-container/gitconfig-gateway".into());
    }

    a.push(IMAGE_CODEWHALE.into());
    match &spec.entry {
        Entry::Codewhale(args) => {
            a.push("codewhale".into());
            a.extend(args.iter().cloned());
        }
        Entry::Shell(args) => {
            a.push("bash".into());
            a.extend(args.iter().cloned());
        }
        Entry::Verify => a.push("verify-boundary".into()),
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::CgroupSupport;
    use crate::mounts::AccessMode;

    fn host() -> HostEnv {
        HostEnv {
            home: "/home/u".into(),
            config_dir: "/c".into(),
            cache_dir: "/k".into(),
            data_dir: "/d".into(),
            state_dir: "/s".into(),
            selinux_enforcing: false,
            cgroups: CgroupSupport {
                memory: true,
                pids: true,
                cpu: true,
            },
            has_subuid_mapping: true,
            has_crun: true,
            rootful: false,
        }
    }

    fn args(auth: AuthMode) -> Vec<String> {
        let mounts = vec![Mount {
            path: PathBuf::from("/home/u/proj"),
            mode: AccessMode::ReadWrite,
        }];
        let spec = WorkspaceSpec {
            name: "cwc-work-x".into(),
            run_id: "cwc-x".into(),
            role: "workspace",
            workdir: "/home/u/proj".into(),
            mounts,
            codewhale_home: "/d/profiles/default/codewhale".into(),
            caged_net: "cwc-caged-x".into(),
            proxy_ip: "10.0.0.2".into(),
            gitgw_ip: None,
            auth,
            broker_ca: Some("/tmp/run/tls/ca.pem".into()),
            git_gateway: None,
            host_gitconfig: None,
            unrestricted: false,
            memory: "8g".into(),
            cpus: None,
            pids_limit: 4096,
            tty: false,
            entry: Entry::Codewhale(vec!["exec".into(), "hi".into()]),
        };
        podman_args(&spec, &host())
    }

    #[test]
    fn broker_mode_never_passes_the_real_key() {
        let a = args(AuthMode::Broker).join(" ");
        assert!(a.contains(&format!("DEEPSEEK_API_KEY={}", broker::SENTINEL)));
        assert!(a.contains("--add-host api.deepseek.com:10.0.0.2"));
        assert!(a.contains("NO_PROXY=localhost,127.0.0.1,::1,proxy,git-gateway,api.deepseek.com"));
    }

    #[test]
    fn env_mode_names_the_key_without_its_value() {
        let v = args(AuthMode::Env);
        let i = v
            .iter()
            .position(|x| x == "DEEPSEEK_API_KEY")
            .expect("key name passed");
        assert_eq!(v[i - 1], "-e");
        let a = v.join(" ");
        assert!(!a.contains("DEEPSEEK_API_KEY="));
        assert!(!a.contains("--add-host api.deepseek.com"));
    }

    #[test]
    fn workspace_is_hardened_and_path_mirrored() {
        let a = args(AuthMode::None);
        let j = a.join(" ");
        for f in [
            "--http-proxy=false",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges:true",
        ] {
            assert!(a.iter().any(|x| x == f), "missing {f}");
        }
        assert!(j.contains("--network cwc-caged-x"));
        assert!(j.contains("-v /home/u/proj:/home/u/proj:rw"));
        assert!(j.contains("--workdir /home/u/proj"));
        assert!(!j.contains("DEEPSEEK_API_KEY"));
        assert_eq!(&a[a.len() - 3..], ["codewhale", "exec", "hi"]);
    }
}
