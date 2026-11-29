use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use codewhale_container::allow;
use codewhale_container::assets::MaterializedAssets;
use codewhale_container::broker::{self, AuthMode};
use codewhale_container::cli::{self, Action, Config, ContainerAction};
use codewhale_container::egress;
use codewhale_container::gitgateway::{self, GitGatewaySession, GitHubMode};
use codewhale_container::host::{self, HostEnv};
use codewhale_container::mounts::{self, AccessMode};
use codewhale_container::podman::{self, RunTopology, IMAGE_CODEWHALE, IMAGE_GITGW, IMAGE_PROXY};
use codewhale_container::profile::{self, Profile};
use codewhale_container::workspace::{self, Entry, WorkspaceSpec};

fn main() -> ExitCode {
    let cfg = match cli::parse_args(std::env::args().skip(1).collect()) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("codewhale-container: error: {msg}");
            return ExitCode::from(2);
        }
    };
    match cfg.action {
        Action::Help => {
            print!("{}", cli::help_text());
            return ExitCode::SUCCESS;
        }
        Action::Version => {
            println!("codewhale-container {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    podman::install_signal_handlers();
    match run(cfg) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("codewhale-container: error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(mut cfg: Config) -> Result<ExitCode, String> {
    let host = HostEnv::resolve()?;
    // Rootful podman maps container root to host root; the boundary assumes
    // the worst a container escape yields is the invoking user.
    if host.rootful {
        return Err("refusing to run as root: codewhale-container requires rootless podman".into());
    }

    match cfg.action {
        Action::Container(ContainerAction::Precondition) => {
            podman::run_precondition_check(&host)?;
            return Ok(ExitCode::SUCCESS);
        }
        Action::Container(ContainerAction::Doctor) => return doctor(&host, &cfg),
        _ => {}
    }

    let assets = MaterializedAssets::prepare(&host.cache_dir, &host.config_dir)?;
    if cfg.action == Action::Container(ContainerAction::Build) {
        podman::ensure_images(&assets, true, true, true, cfg.no_cache)?;
        eprintln!("codewhale-container: images built");
        return Ok(ExitCode::SUCCESS);
    }
    let verify_only = cfg.action == Action::Container(ContainerAction::Verify);

    // Resolve everything that can fail before any container exists.
    let raw_dir = match &cfg.dir {
        Some(p) => p.clone(),
        None => {
            std::env::current_dir().map_err(|e| format!("cannot read current directory: {e}"))?
        }
    };
    let workspace_dir = host::resolve_dir(&raw_dir, &host.home)?;
    let ws_mode = if cfg.read_only_workspace {
        AccessMode::ReadOnly
    } else {
        AccessMode::ReadWrite
    };
    let mount_list = mounts::collect(
        &workspace_dir,
        ws_mode,
        &cfg.ro_mounts,
        &cfg.rw_mounts,
        &host.home,
    )?;

    let key = match cfg.auth {
        AuthMode::Broker | AuthMode::Env => {
            Some(broker::read_key(cfg.key_file.as_deref(), &host.home)?)
        }
        AuthMode::None => None,
    };
    if cfg.auth == AuthMode::Env {
        eprintln!("codewhale-container: warning: --auth env puts the DeepSeek key inside the agent's environment, where the agent can read and send it to any host it can reach");
    }

    if cfg.probe {
        cfg.unrestricted_network = true;
    }
    let allow_fragment = allow::compile_allow_fragment(&cfg.allow_groups, &cfg.allow_hosts)?;
    let squid_conf = if cfg.unrestricted_network {
        assets.path("squid.permissive.conf")
    } else {
        let text = fs::read_to_string(&assets.user_squid_conf)
            .map_err(|e| format!("cannot read '{}': {e}", assets.user_squid_conf.display()))?;
        allow::check_squid_conf_includes(&text)?;
        assets.user_squid_conf.clone()
    };
    let broker_fragment = broker::render_fragment(cfg.auth, key.as_deref())?;

    podman::ensure_images(&assets, true, cfg.github.is_some(), cfg.build, cfg.no_cache)?;

    let run_id = podman::generate_run_id();
    let profile = Profile::prepare(&host.data_dir, &cfg.state, cfg.ephemeral, &run_id)?;

    let unattended = if cfg.shell || verify_only {
        None
    } else {
        cli::unattended_reason(&cfg.passthrough, &profile.config_text())
    };

    let host_gitconfig = if cfg.git {
        host::host_gitconfig(&host.home)
    } else {
        None
    };
    if let Some(p) = &host_gitconfig {
        if let Ok(text) = fs::read_to_string(p) {
            for w in host::gitconfig_warnings(&text) {
                eprintln!(
                    "codewhale-container: gitconfig warning ({}): {w}",
                    p.display()
                );
            }
        }
    }

    let mut topo = RunTopology::new(run_id.clone())?;
    let allow_conf = topo.write_run_file("allow.conf", &allow_fragment, 0o644)?;
    // The only file on disk holding the real key: 0644 so squid's own uid can
    // read it through the mount, inside a 0700 directory no other host user
    // can enter. It is deleted with the run directory at teardown.
    let broker_conf = topo.write_run_file("api-broker.conf", &broker_fragment, 0o644)?;

    let tls_dir = if cfg.auth == AuthMode::Broker {
        let dir = topo.run_temp_dir.join("tls");
        fs::create_dir(&dir).map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
        podman::run_oneshot(
            IMAGE_PROXY,
            "/usr/local/bin/broker-certgen",
            &[broker::BROKER_HOST, "/out"],
            &dir,
            &host,
        )?;
        Some(dir)
    } else {
        None
    };

    let gateway = match cfg.github {
        Some(mode) => GitGatewaySession::prepare(
            &run_id,
            mode,
            cfg.git_key.as_deref(),
            &cfg.git_repos,
            &host.home,
            &|path: &Path, comment: &str| keygen(path, comment, &host),
        )?,
        None => None,
    };

    topo.create_networks()?;
    let proxy_ip = topo.start_proxy(
        &squid_conf,
        &allow_conf,
        &broker_conf,
        tls_dir.as_deref(),
        &host,
    )?;
    let proxy_name = topo.proxy_name.clone().unwrap_or_default();
    if !topo.wait_sidecar_alive(&proxy_name, 400) {
        let (out, err) = topo.container_logs(&proxy_name);
        return Err(format!(
            "proxy exited at startup\n--- stdout ---\n{}\n--- stderr ---\n{}\nhint: check '{}' or retry with --build",
            out.trim(),
            err.trim(),
            squid_conf.display()
        ));
    }
    let gitgw_ip = match &gateway {
        Some(gw) => {
            let ip = topo.start_git_gateway(gw, &host)?;
            let name = topo.gitgw_name.clone().unwrap_or_default();
            if !topo.wait_sidecar_alive(&name, 300) {
                let (out, err) = topo.container_logs(&name);
                return Err(format!(
                    "git gateway exited at startup\n{}\n{}",
                    out.trim(),
                    err.trim()
                ));
            }
            Some(ip)
        }
        None => None,
    };

    let net_label = if cfg.probe {
        "probe (unrestricted, logged)"
    } else if cfg.unrestricted_network {
        "unrestricted (logged; private ranges refused)"
    } else {
        "restricted (default-deny)"
    };
    print_summary(
        &run_id,
        &cfg,
        &mount_list,
        net_label,
        &profile,
        gateway.as_ref(),
        unattended.as_deref(),
    );

    let caged = topo.caged_net.clone().unwrap_or_default();
    let ca_path = tls_dir.as_ref().map(|d| d.join("ca.pem"));
    let tty = !verify_only && podman::stdin_is_tty() && podman::stdout_is_tty();
    let verify_name = topo.verify_name();
    let base_spec = WorkspaceSpec {
        name: verify_name.clone(),
        run_id: run_id.clone(),
        role: "verify",
        workdir: workspace_dir.clone(),
        mounts: mount_list.clone(),
        codewhale_home: profile.home_dir.clone(),
        caged_net: caged,
        proxy_ip: proxy_ip.clone(),
        gitgw_ip: gitgw_ip.clone(),
        auth: cfg.auth,
        broker_ca: ca_path,
        git_gateway: gateway.as_ref(),
        host_gitconfig: host_gitconfig.clone(),
        unrestricted: cfg.unrestricted_network,
        memory: cfg.memory.clone(),
        cpus: cfg.cpus.clone(),
        pids_limit: cfg.pids_limit,
        tty: false,
        entry: Entry::Verify,
    };
    let env_key = if cfg.auth == AuthMode::Env {
        key.as_deref()
    } else {
        None
    };

    // The boundary check runs in the run's own topology, so it tests the
    // configuration the agent is about to get rather than a default one.
    if verify_only || unattended.is_some() {
        let args = workspace::podman_args(&base_spec, &host);
        let mut child = podman::spawn_workspace(&args, env_key)?;
        let status = child
            .wait()
            .map_err(|e| format!("boundary check did not finish: {e}"))?;
        if !status.success() {
            finish(
                &mut topo,
                &host,
                &cfg,
                net_label,
                &workspace_dir,
                false,
                0,
                false,
            );
            if verify_only {
                return Ok(ExitCode::from(1));
            }
            return Err(format!(
                "boundary check failed; refusing to start an unattended run ({})",
                unattended.unwrap_or_default()
            ));
        }
        if verify_only {
            finish(
                &mut topo,
                &host,
                &cfg,
                net_label,
                &workspace_dir,
                false,
                0,
                false,
            );
            return Ok(ExitCode::SUCCESS);
        }
        eprintln!("codewhale-container: boundary verified; starting unattended run");
    }

    let entry = if cfg.shell {
        Entry::Shell(cfg.passthrough.clone())
    } else {
        Entry::Codewhale(cfg.passthrough.clone())
    };
    let spec = WorkspaceSpec {
        name: topo.work_name.clone(),
        role: "workspace",
        tty,
        entry,
        ..base_spec
    };
    let args = workspace::podman_args(&spec, &host);

    let start = Instant::now();
    let mut child = podman::spawn_workspace(&args, env_key)?;
    let timeout =
        (cfg.probe && cfg.probe_timeout > 0).then(|| Duration::from_secs(cfg.probe_timeout));
    let (status, timed_out) = podman::wait_workspace(&mut child, &topo, timeout)?;
    let elapsed = start.elapsed().as_secs();

    finish(
        &mut topo,
        &host,
        &cfg,
        net_label,
        &workspace_dir,
        cfg.probe,
        elapsed,
        timed_out,
    );

    if timed_out {
        return Ok(ExitCode::from(124));
    }
    if podman::sigterm_received() {
        return Ok(ExitCode::from(143));
    }
    Ok(match status.code() {
        Some(c) => ExitCode::from((c & 0xff) as u8),
        None => ExitCode::from(130),
    })
}

/// Collect sidecar logs into the egress log, optionally report a probe, and
/// tear the run down.
#[allow(clippy::too_many_arguments)]
fn finish(
    topo: &mut RunTopology,
    host: &HostEnv,
    cfg: &Config,
    net_label: &str,
    workspace_dir: &Path,
    report_probe: bool,
    elapsed: u64,
    timed_out: bool,
) {
    let proxy_log = topo
        .proxy_name
        .clone()
        .map(|p| topo.container_logs(&p).0)
        .unwrap_or_default();
    let gitgw_log = topo.gitgw_name.clone().map(|g| {
        let (out, err) = topo.container_logs(&g);
        let decisions = podman::run_capture(["exec", &g, "cat", gitgateway::DECISION_LOG])
            .map(|(_, o, _)| o)
            .unwrap_or_default();
        format!("{decisions}{out}{err}")
    });
    if report_probe {
        eprintln!(
            "\ncodewhale-container probe: {elapsed}s{}",
            if timed_out { " (timed out)" } else { "" }
        );
        for (h, verdict, n) in egress::tally_destinations(&proxy_log) {
            eprintln!("  {n:>5}  {verdict:<8} {h}");
        }
    }
    let header = egress::session_header(
        &egress::utc_timestamp_now(),
        &topo.run_id,
        net_label,
        cfg.auth.as_str(),
        workspace_dir,
    );
    if let Err(e) = egress::append_session_log(
        &host.egress_log_path(),
        &header,
        &proxy_log,
        gitgw_log.as_deref(),
    ) {
        eprintln!("codewhale-container: warning: egress log not written: {e}");
    }
    topo.teardown();
}

fn keygen(path: &Path, comment: &str, host: &HostEnv) -> Result<(), String> {
    let dir = path.parent().ok_or("key path has no directory")?;
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or("key path has no file name")?;
    let target = format!("/out/{file}");
    podman::run_oneshot(
        IMAGE_GITGW,
        "ssh-keygen",
        &[
            "-q", "-t", "ed25519", "-N", "", "-C", comment, "-f", &target,
        ],
        dir,
        host,
    )
}

fn print_summary(
    run_id: &str,
    cfg: &Config,
    mount_list: &[mounts::Mount],
    net_label: &str,
    profile: &Profile,
    gateway: Option<&GitGatewaySession>,
    unattended: Option<&str>,
) {
    eprintln!("codewhale-container [{run_id}]");
    for m in mount_list {
        eprintln!(
            "  MOUNT    : {} ({})",
            m.path.display(),
            m.mode.podman_flag()
        );
    }
    eprintln!("  EGRESS   : {net_label}");
    if !cfg.allow_groups.is_empty() || !cfg.allow_hosts.is_empty() {
        let mut items = cfg.allow_groups.clone();
        items.extend(cfg.allow_hosts.iter().cloned());
        eprintln!("  ALLOW    : {}", items.join(", "));
    }
    let auth = match cfg.auth {
        AuthMode::Broker => "broker (key held by proxy; agent has a sentinel)",
        AuthMode::Env => "env (key inside the agent)",
        AuthMode::None => "none",
    };
    eprintln!("  AUTH     : {auth}");
    eprintln!(
        "  STATE    : {}{}",
        profile.name,
        if profile.ephemeral {
            " (ephemeral)"
        } else {
            ""
        }
    );
    if let Some(gw) = gateway {
        let mode = if cfg.github == Some(GitHubMode::Push) {
            "push"
        } else {
            "read-only"
        };
        let repos = if gw.allowed_repos.is_empty() {
            "every repository the key reaches".to_string()
        } else {
            gw.allowed_repos.join(", ")
        };
        eprintln!("  GIT      : {mode} ({repos})");
    }
    if let Some(why) = unattended {
        eprintln!("  POSTURE  : unattended ({why}); boundary check runs first");
    }
}

fn doctor(host: &HostEnv, cfg: &Config) -> Result<ExitCode, String> {
    println!("codewhale-container doctor ({})", env!("CARGO_PKG_VERSION"));
    let (st, ver, err) = podman::run_capture(["--version"])?;
    if !st.success() {
        return Err(format!("podman not usable: {}", err.trim()));
    }
    println!("  podman        : {}", ver.trim());
    println!(
        "  subuid/subgid : {}",
        if host.has_subuid_mapping {
            "configured (keep-id)"
        } else {
            "missing (single-mapping fallback)"
        }
    );
    println!(
        "  cgroup v2     : memory={} pids={} cpu={}",
        host.cgroups.memory, host.cgroups.pids, host.cgroups.cpu
    );
    println!(
        "  SELinux       : {}",
        if host.selinux_enforcing {
            "enforcing (,z)"
        } else {
            "off"
        }
    );
    println!(
        "  images        : codewhale={} proxy={} git-gateway={}",
        podman::image_exists(IMAGE_CODEWHALE),
        podman::image_exists(IMAGE_PROXY),
        podman::image_exists(IMAGE_GITGW)
    );
    let dir: PathBuf = profile::profile_dir(&host.data_dir, &cfg.state);
    println!(
        "  state '{}'    : {}",
        cfg.state,
        if dir.is_dir() {
            dir.display().to_string()
        } else {
            "not created yet".into()
        }
    );
    println!(
        "  DeepSeek key  : {}",
        match broker::read_key(cfg.key_file.as_deref(), &host.home) {
            Ok(_) => "readable on host".to_string(),
            Err(e) => e,
        }
    );
    print!("  internal net  : ");
    podman::run_precondition_check(host)?;
    Ok(ExitCode::SUCCESS)
}
