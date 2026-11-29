//! Command line: runner options first, Codewhale's own arguments after.
//!
//! The runner reads options only until the first argument it does not own,
//! or `--`. Everything from there on is passed to `codewhale` unchanged, so
//! `codewhale-container exec --auto "fix the test"` is `codewhale exec --auto
//! "fix the test"` inside the boundary. Runner option names are chosen not to
//! collide with Codewhale's (`--profile`, `--workspace`, `--config`,
//! `--sandbox`, `--continue`, ...), and runner-only actions live under a
//! `container` subcommand Codewhale does not have, so `codewhale-container
//! doctor` is still Codewhale's own `doctor`.

use std::path::PathBuf;

use crate::broker::AuthMode;
use crate::gitgateway::GitHubMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    /// Host and image status.
    Doctor,
    /// Prove podman's `--internal` network has no route out.
    Precondition,
    /// Run the in-workspace boundary check in the configured topology.
    Verify,
    /// Build (or rebuild) all images.
    Build,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Run,
    Help,
    Version,
    Container(ContainerAction),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub action: Action,

    pub dir: Option<PathBuf>,
    pub read_only_workspace: bool,
    pub ro_mounts: Vec<PathBuf>,
    pub rw_mounts: Vec<PathBuf>,

    pub allow_groups: Vec<String>,
    pub allow_hosts: Vec<String>,
    pub unrestricted_network: bool,

    pub auth: AuthMode,
    pub key_file: Option<PathBuf>,
    pub state: String,
    pub ephemeral: bool,

    pub git: bool,
    pub github: Option<GitHubMode>,
    pub git_key: Option<PathBuf>,
    pub git_repos: Vec<String>,

    pub memory: String,
    pub cpus: Option<String>,
    pub pids_limit: u32,

    pub build: bool,
    pub no_cache: bool,

    pub shell: bool,
    pub probe: bool,
    pub probe_timeout: u64,

    /// Arguments for `codewhale` (or for bash under `--shell`), verbatim.
    pub passthrough: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            action: Action::Run,
            dir: None,
            read_only_workspace: false,
            ro_mounts: Vec::new(),
            rw_mounts: Vec::new(),
            allow_groups: Vec::new(),
            allow_hosts: Vec::new(),
            unrestricted_network: false,
            auth: AuthMode::Broker,
            key_file: None,
            state: "default".to_string(),
            ephemeral: false,
            git: false,
            github: None,
            git_key: None,
            git_repos: Vec::new(),
            memory: "8g".to_string(),
            cpus: None,
            pids_limit: 4096,
            build: false,
            no_cache: false,
            shell: false,
            probe: false,
            probe_timeout: 0,
            passthrough: Vec::new(),
        }
    }
}

pub fn help_text() -> String {
    format!(
        "\
codewhale-container {version}
Run Codewhale (DeepSeek V4.1 Flash) in rootless Podman behind a default-deny
proxy, with the DeepSeek key brokered by the proxy and kept out of the agent.

USAGE
  codewhale-container [RUNNER OPTIONS] [--] [CODEWHALE ARGS...]
  codewhale-container container <doctor|precondition|verify|build>

Runner options are read until the first argument that is not one; the rest
goes to `codewhale` unchanged. Examples:
  codewhale-container                              interactive TUI in $PWD
  codewhale-container --continue                   (Codewhale's own flag)
  codewhale-container exec --auto \"fix the test\"   unattended; verified first
  codewhale-container --allow crates -- --model deepseek-flash

WORKSPACE
  --dir PATH              Workspace directory (default: current directory)
  --read-only-workspace   Mount the workspace read-only
  --ro PATH, --rw PATH    Extra directories, mounted at their host paths

NETWORK (default: only the DeepSeek broker)
  --allow GROUP           Open a host group: {groups}
  --allow-host HOST       Open one host (or .suffix) for HTTPS
  --unrestricted-network  Any public HTTPS host (logged; private ranges still refused)
  --probe                 Unrestricted and logged, then print destinations seen
  --probe-timeout SECS    Stop a --probe run after SECS

CREDENTIAL
  --auth broker           (default) Real key in the proxy only; agent holds a sentinel
  --auth env              Real key in the agent's environment (key reachable by the agent)
  --auth none             No DeepSeek key; api.deepseek.com unreachable
  --key-file PATH         Read the key from PATH instead of $DEEPSEEK_API_KEY

STATE
  --state NAME            Persistent Codewhale profile (default: default)
  --ephemeral             Private copy of the profile's config, deleted after the run

GIT
  --git                   Mount host ~/.gitconfig read-only (warns on credentials)
  --github[=push]         SSH git gateway holding your key outside the agent; implies --git
  --git-repo OWNER/REPO   Restrict the gateway to these repositories (repeatable)
  --git-key PATH          Key for the gateway (default ~/.ssh/id_ed25519)

RESOURCES
  --memory SIZE           Memory limit (default 8g; `none` to disable)
  --cpus N                CPU limit
  --pids N                Process limit (default 4096)

IMAGES & DEBUG
  --build                 Rebuild images before running
  --no-cache              With --build, rebuild without podman's layer cache
  --shell                 Run bash in the workspace instead of codewhale
  -h, --help              This help (use `-- --help` for Codewhale's)
  --version               Runner version
",
        version = env!("CARGO_PKG_VERSION"),
        groups = crate::allow::known_group_names().join(", ")
    )
}

/// Split `--flag=value` into its parts.
fn split_eq(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

pub fn parse_args(args: Vec<String>) -> Result<Config, String> {
    let mut cfg = Config::default();
    let mut it = args.into_iter().peekable();

    while let Some(arg) = it.next() {
        if arg == "--" {
            cfg.passthrough.extend(it.by_ref());
            break;
        }
        // `container` where Codewhale's arguments would begin selects a
        // runner action, so runner options can precede it
        // (`--auth none container verify`). Codewhale has no such command.
        if arg == "container" {
            let sub = it
                .next()
                .ok_or("`container` needs an action: doctor, precondition, verify or build")?;
            let action = match sub.as_str() {
                "doctor" => ContainerAction::Doctor,
                "precondition" => ContainerAction::Precondition,
                "verify" => ContainerAction::Verify,
                "build" => ContainerAction::Build,
                other => return Err(format!("unknown `container` action '{other}'")),
            };
            if let Some(extra) = it.next() {
                return Err(format!("unexpected argument '{extra}' after `container {sub}`; runner options go before `container`"));
            }
            cfg.action = Action::Container(action);
            break;
        }

        let (key, inline) = split_eq(&arg);
        let mut value = |name: &str| -> Result<String, String> {
            match inline {
                Some(v) => Ok(v.to_string()),
                None => it.next().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match key {
            "-h" | "--help" => cfg.action = Action::Help,
            "--version" => cfg.action = Action::Version,
            "--dir" => cfg.dir = Some(PathBuf::from(value(key)?)),
            "--read-only-workspace" => cfg.read_only_workspace = true,
            "--ro" => cfg.ro_mounts.push(PathBuf::from(value(key)?)),
            "--rw" => cfg.rw_mounts.push(PathBuf::from(value(key)?)),
            "--allow" => {
                for g in value(key)?.split(',').filter(|g| !g.is_empty()) {
                    push_unique(&mut cfg.allow_groups, g);
                }
            }
            "--allow-host" => cfg.allow_hosts.push(value(key)?),
            "--unrestricted-network" => cfg.unrestricted_network = true,
            "--probe" => cfg.probe = true,
            "--probe-timeout" => {
                cfg.probe_timeout = value(key)?
                    .parse()
                    .map_err(|_| "--probe-timeout needs whole seconds".to_string())?
            }
            "--auth" => cfg.auth = AuthMode::parse(&value(key)?)?,
            "--key-file" => cfg.key_file = Some(PathBuf::from(value(key)?)),
            "--state" => cfg.state = value(key)?,
            "--ephemeral" => cfg.ephemeral = true,
            "--git" => cfg.git = true,
            "--github" => {
                cfg.github = Some(match inline {
                    None => GitHubMode::ReadOnly,
                    Some("push") => GitHubMode::Push,
                    Some("read") | Some("read-only") => GitHubMode::ReadOnly,
                    Some(other) => {
                        return Err(format!("invalid --github={other}: expected push or read"))
                    }
                })
            }
            "--git-repo" => cfg.git_repos.push(value(key)?),
            "--git-key" => cfg.git_key = Some(PathBuf::from(value(key)?)),
            "--memory" => cfg.memory = value(key)?,
            "--cpus" => cfg.cpus = Some(value(key)?),
            "--pids" => {
                cfg.pids_limit = value(key)?
                    .parse()
                    .map_err(|_| "--pids needs a whole number".to_string())?
            }
            "--build" => cfg.build = true,
            "--no-cache" => cfg.no_cache = true,
            "--shell" => cfg.shell = true,
            _ => {
                // The first argument the runner does not own starts Codewhale's.
                cfg.passthrough.push(arg);
                cfg.passthrough.extend(it.by_ref());
                break;
            }
        }
    }

    if cfg.github.is_some() {
        cfg.git = true;
        push_unique(&mut cfg.allow_groups, "github");
    }
    if !cfg.git_repos.is_empty() && cfg.github.is_none() {
        return Err("--git-repo needs --github".to_string());
    }
    if cfg.no_cache && !cfg.build {
        return Err("--no-cache needs --build".to_string());
    }
    if cfg.probe_timeout > 0 && !cfg.probe {
        return Err("--probe-timeout needs --probe".to_string());
    }
    Ok(cfg)
}

fn push_unique(list: &mut Vec<String>, item: &str) {
    if !list.iter().any(|x| x == item) {
        list.push(item.to_string());
    }
}

/// Why this run will act without a person approving each step, if it will.
///
/// Such a run is only started after the boundary check passes in its own
/// topology. Detection reads Codewhale's arguments and the profile's
/// config.toml; it is a trigger for the check, not a permission system, so a
/// false positive costs a few seconds and a false negative only skips the
/// check.
pub fn unattended_reason(passthrough: &[String], profile_config: &str) -> Option<String> {
    // Subcommands that run agents or serve an agent API with nobody at the
    // terminal to approve anything.
    if let Some(sub) = passthrough.iter().find(|a| !a.starts_with('-')) {
        if matches!(
            sub.as_str(),
            "fleet" | "workflow" | "lane" | "serve" | "app-server"
        ) {
            return Some(format!("`codewhale {sub}`"));
        }
    }
    let mut it = passthrough.iter().map(String::as_str).peekable();
    while let Some(a) = it.next() {
        let (k, inline) = split_eq(a);
        let next = |it: &mut std::iter::Peekable<_>| -> Option<String> {
            inline
                .map(str::to_string)
                .or_else(|| it.peek().map(|s: &&str| s.to_string()))
        };
        match k {
            "--full-access" | "--yolo" | "--auto" => return Some(format!("{k} requested")),
            "--permission-mode" => {
                if let Some(v) = next(&mut it) {
                    if matches!(v.as_str(), "full-access" | "auto-review" | "yolo") {
                        return Some(format!("--permission-mode {v}"));
                    }
                }
            }
            "--approval-policy" => {
                if next(&mut it).as_deref() == Some("never") {
                    return Some("--approval-policy never".to_string());
                }
            }
            "--set" => {
                if let Some(v) = next(&mut it) {
                    let v = v.replace(' ', "");
                    if v == "approval_policy=never" {
                        return Some("--set approval_policy=never".to_string());
                    }
                }
            }
            _ => {}
        }
    }
    for line in profile_config.lines() {
        let l = line
            .split('#')
            .next()
            .unwrap_or("")
            .replace([' ', '\t'], "");
        if l == "approval_policy=\"never\"" || l == "approval_policy='never'" {
            return Some("profile config.toml sets approval_policy = \"never\"".to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(v: &[&str]) -> Config {
        parse_args(v.iter().map(|s| s.to_string()).collect()).unwrap()
    }

    #[test]
    fn runner_options_stop_at_first_codewhale_argument() {
        let c = parse(&["--allow", "npm", "exec", "--auto", "--allow", "x"]);
        assert_eq!(c.allow_groups, vec!["npm"]);
        assert_eq!(c.passthrough, vec!["exec", "--auto", "--allow", "x"]);
    }

    #[test]
    fn codewhale_flags_pass_through_untouched() {
        let c = parse(&["--continue", "--model", "deepseek-flash"]);
        assert_eq!(
            c.passthrough,
            vec!["--continue", "--model", "deepseek-flash"]
        );
        let c = parse(&["--state=work", "-r", "abc"]);
        assert_eq!(c.state, "work");
        assert_eq!(c.passthrough, vec!["-r", "abc"]);
        let c = parse(&["--", "--help"]);
        assert_eq!(c.action, Action::Run);
        assert_eq!(c.passthrough, vec!["--help"]);
    }

    #[test]
    fn container_actions_follow_runner_options_only() {
        assert_eq!(
            parse(&["container", "verify"]).action,
            Action::Container(ContainerAction::Verify)
        );
        let c = parse(&["--auth", "none", "container", "verify"]);
        assert_eq!(c.action, Action::Container(ContainerAction::Verify));
        assert_eq!(c.auth, AuthMode::None);
        // Codewhale's own `doctor`, and `container` as a Codewhale argument.
        let c = parse(&["doctor"]);
        assert_eq!(c.action, Action::Run);
        assert_eq!(c.passthrough, vec!["doctor"]);
        let c = parse(&["exec", "container", "verify"]);
        assert_eq!(c.action, Action::Run);
        assert_eq!(c.passthrough, vec!["exec", "container", "verify"]);
    }

    #[test]
    fn github_implies_git_and_github_hosts() {
        let c = parse(&["--github=push", "--git-repo", "a/b"]);
        assert_eq!(c.github, Some(GitHubMode::Push));
        assert!(c.git);
        assert!(c.allow_groups.contains(&"github".to_string()));
        assert!(parse_args(vec!["--git-repo".into(), "a/b".into()]).is_err());
    }

    #[test]
    fn unattended_postures_are_detected() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(unattended_reason(&v(&["exec", "--auto", "x"]), "").is_some());
        assert!(unattended_reason(&v(&["--full-access"]), "").is_some());
        assert!(unattended_reason(&v(&["--permission-mode", "auto-review"]), "").is_some());
        assert!(unattended_reason(&v(&["--permission-mode=full-access"]), "").is_some());
        assert!(unattended_reason(&v(&["--set", "approval_policy=never"]), "").is_some());
        assert!(unattended_reason(&v(&[]), "approval_policy = \"never\" # x\n").is_some());
        assert!(unattended_reason(&v(&["fleet", "run", "t.json"]), "").is_some());
        assert!(unattended_reason(&v(&["app-server", "--http"]), "").is_some());
        assert!(unattended_reason(&v(&["exec", "fleet"]), "").is_none());
        assert!(unattended_reason(&v(&["--permission-mode", "plan"]), "").is_none());
        assert!(unattended_reason(&v(&["exec", "explain this"]), "").is_none());
        assert!(unattended_reason(&v(&[]), "# approval_policy = \"never\"\n").is_none());
    }
}
