//! Files compiled into the binary and written out for `podman build`.
//!
//! Everything here is baked into an image except `squid.conf`, which is
//! seeded once into the config dir and mounted per run so it can be edited.
//! Editing any other asset in the source tree changes nothing until the
//! binary is rebuilt and the images rebuilt with `--build`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub struct AssetSpec {
    pub name: &'static str,
    pub content: &'static str,
    pub executable: bool,
}

macro_rules! asset {
    ($name:literal, $exec:literal) => {
        AssetSpec {
            name: $name,
            content: include_str!(concat!("../assets/", $name)),
            executable: $exec,
        }
    };
}

pub const ASSETS: &[AssetSpec] = &[
    asset!("Containerfile.codewhale", false),
    asset!("Containerfile.proxy", false),
    asset!("Containerfile.gitgateway", false),
    asset!("codewhale-entry", true),
    asset!("verify-boundary.sh", true),
    asset!("broker-certgen", true),
    asset!("squid.conf", false),
    asset!("squid.permissive.conf", false),
    asset!("sshd_gitgateway.conf", false),
    asset!("git-gateway-entrypoint", true),
    asset!("git-policy", true),
];

pub const DEFAULT_SQUID_CONF: &str = include_str!("../assets/squid.conf");

#[derive(Debug, Clone)]
pub struct MaterializedAssets {
    pub dir: PathBuf,
    pub user_squid_conf: PathBuf,
}

impl MaterializedAssets {
    /// Write the embedded assets to the cache dir, touching only files whose
    /// content changed so podman's layer cache keeps unchanged layers.
    /// `CODEWHALE_CONTAINER_DIR` substitutes a checkout's `assets/` directory.
    pub fn prepare(cache_dir: &Path, config_dir: &Path) -> Result<Self, String> {
        let dir = match std::env::var("CODEWHALE_CONTAINER_DIR") {
            Ok(d) if !d.trim().is_empty() => {
                let p = PathBuf::from(d);
                if !p.is_dir() {
                    return Err(format!(
                        "CODEWHALE_CONTAINER_DIR '{}' is not a directory",
                        p.display()
                    ));
                }
                p
            }
            _ => {
                let target = cache_dir.join("assets");
                fs::create_dir_all(&target)
                    .map_err(|e| format!("cannot create '{}': {e}", target.display()))?;
                for spec in ASSETS {
                    write_if_changed(&target.join(spec.name), spec.content, spec.executable)?;
                }
                target
            }
        };

        fs::create_dir_all(config_dir)
            .map_err(|e| format!("cannot create '{}': {e}", config_dir.display()))?;
        let user_squid_conf = config_dir.join("squid.conf");
        if !user_squid_conf.exists() {
            fs::write(&user_squid_conf, DEFAULT_SQUID_CONF)
                .map_err(|e| format!("cannot seed '{}': {e}", user_squid_conf.display()))?;
        }
        Ok(Self {
            dir,
            user_squid_conf,
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

fn write_if_changed(path: &Path, content: &str, executable: bool) -> Result<(), String> {
    if fs::read_to_string(path).ok().as_deref() != Some(content) {
        fs::write(path, content).map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    }
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("cannot chmod '{}': {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_containerfile_copy_source_is_embedded() {
        let names: Vec<&str> = ASSETS.iter().map(|a| a.name).collect();
        for asset in ASSETS
            .iter()
            .filter(|a| a.name.starts_with("Containerfile."))
        {
            for line in asset.content.lines() {
                if let Some(rest) = line.trim().strip_prefix("COPY ") {
                    if rest.starts_with("--from") {
                        continue;
                    }
                    let src = rest.split_whitespace().next().unwrap_or("");
                    assert!(
                        names.contains(&src),
                        "{}: COPY {src} not embedded",
                        asset.name
                    );
                }
            }
        }
    }

    #[test]
    fn squid_confs_refuse_private_destinations_before_any_allow() {
        for name in ["squid.conf", "squid.permissive.conf"] {
            let c = ASSETS.iter().find(|a| a.name == name).unwrap().content;
            let deny = c.find("http_access deny  private_dst").expect(name);
            // The restricted config allows nothing itself; its allows arrive
            // in the allowlist include, which must then come after the deny.
            let allow = c
                .find("http_access allow")
                .or_else(|| c.find("include /etc/squid/conf.d/allow.conf"))
                .expect(name);
            assert!(deny < allow, "{name}");
        }
    }

    #[test]
    fn squid_confs_include_the_broker_before_every_access_rule() {
        for name in ["squid.conf", "squid.permissive.conf"] {
            let c = ASSETS.iter().find(|a| a.name == name).unwrap().content;
            let inc = c
                .find("include /etc/squid/conf.d/api-broker.conf")
                .expect(name);
            let first = c.find("\nhttp_access").expect(name);
            assert!(inc < first, "{name}");
        }
    }

    #[test]
    fn squid_shutdown_is_short() {
        for name in ["squid.conf", "squid.permissive.conf"] {
            let c = ASSETS.iter().find(|a| a.name == name).unwrap().content;
            assert!(c.contains("shutdown_lifetime 1 seconds"), "{name}");
        }
    }
}
