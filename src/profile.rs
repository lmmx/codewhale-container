//! Codewhale state (`CODEWHALE_HOME`) for one run.
//!
//! A named profile is a directory under the runner's data dir, never the
//! host's `~/.codewhale`. It persists config, sessions, memory and skills
//! across runs. Profiles are independent of each other, so separate agents
//! can keep separate histories and settings.
//!
//! Concurrent runs on one profile share that directory the way two terminals
//! on one host share `~/.codewhale`: Codewhale gives each interactive process
//! its own runtime store under `sessions/<id>/runtime`, and file locks work
//! across containers because the mounts are on one kernel. `--ephemeral`
//! instead gives a run a private copy that is deleted when it ends.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::host::{create_private_temp_dir, TempDirGuard};

/// Written once into a new profile, never over an existing file.
pub const SEED_CONFIG: &str = "\
# Seeded by codewhale-container when this profile was created. It is never
# rewritten; edit it, or change settings with /config inside Codewhale.
#
# deepseek-flash is DeepSeek's unversioned id for its newest Flash model,
# currently DeepSeek-V4.1-Flash. The base URL is left at Codewhale's default
# (https://api.deepseek.com/beta): the runner's broker answers for that host.
provider = \"deepseek\"
default_text_model = \"deepseek-flash\"
";

#[derive(Debug)]
pub struct Profile {
    pub name: String,
    /// Host directory mounted as the container's `CODEWHALE_HOME`.
    pub home_dir: PathBuf,
    pub ephemeral: bool,
    ephemeral_root: Option<PathBuf>,
}

pub fn validate_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid --state '{name}': use 1-64 of [A-Za-z0-9._-], not starting with '.'"
        ))
    }
}

pub fn profile_dir(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("profiles").join(name).join("codewhale")
}

impl Profile {
    pub fn prepare(
        data_dir: &Path,
        name: &str,
        ephemeral: bool,
        run_id: &str,
    ) -> Result<Self, String> {
        validate_name(name)?;
        let persistent = profile_dir(data_dir, name);
        ensure_private_dir(&persistent)?;
        seed(&persistent)?;

        if !ephemeral {
            return Ok(Self {
                name: name.to_string(),
                home_dir: persistent,
                ephemeral: false,
                ephemeral_root: None,
            });
        }

        // An ephemeral run starts from the profile's settings but none of its
        // history: only config.toml is copied, so sessions, memory and
        // secrets written during the run vanish with it.
        let guard = TempDirGuard::new(create_private_temp_dir(&format!(
            "codewhale-container-state-{run_id}"
        ))?);
        let home_dir = guard.path().join("codewhale");
        ensure_private_dir(&home_dir)?;
        let src = persistent.join("config.toml");
        if src.is_file() {
            fs::copy(&src, home_dir.join("config.toml"))
                .map_err(|e| format!("cannot copy profile config: {e}"))?;
        }
        seed(&home_dir)?;
        Ok(Self {
            name: name.to_string(),
            home_dir,
            ephemeral: true,
            ephemeral_root: Some(guard.disarm()),
        })
    }

    pub fn config_text(&self) -> String {
        fs::read_to_string(self.home_dir.join("config.toml")).unwrap_or_default()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(root) = self.ephemeral_root.take() {
            let _ = fs::remove_dir_all(root);
        }
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("cannot chmod '{}': {e}", path.display()))
}

fn seed(dir: &Path) -> Result<(), String> {
    let cfg = dir.join("config.toml");
    if !cfg.exists() {
        fs::write(&cfg, SEED_CONFIG)
            .map_err(|e| format!("cannot write '{}': {e}", cfg.display()))?;
        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot chmod '{}': {e}", cfg.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_the_profiles_dir() {
        for bad in ["", "..", ".hidden", "a/b", "a b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "accepted {bad:?}");
        }
        assert!(validate_name("reviewer-2").is_ok());
    }

    #[test]
    fn seed_never_overwrites_and_ephemeral_is_removed() {
        let data = std::env::temp_dir().join(format!("cwc-profile-{}", std::process::id()));
        let p = Profile::prepare(&data, "t", false, "r1").unwrap();
        assert!(p.config_text().contains("deepseek-flash"));
        fs::write(p.home_dir.join("config.toml"), "provider = \"x\"\n").unwrap();
        fs::write(p.home_dir.join("history"), "h").unwrap();
        drop(p);

        let again = Profile::prepare(&data, "t", false, "r2").unwrap();
        assert_eq!(again.config_text(), "provider = \"x\"\n");

        let eph = Profile::prepare(&data, "t", true, "r3").unwrap();
        let root = eph.home_dir.parent().unwrap().to_path_buf();
        assert_eq!(eph.config_text(), "provider = \"x\"\n");
        assert!(!eph.home_dir.join("history").exists());
        drop(eph);
        assert!(!root.exists());
        let _ = fs::remove_dir_all(&data);
    }
}
