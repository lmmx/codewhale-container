//! Host directories exposed to the workspace container.
//!
//! Every directory is mounted at its own host path, not under a fixed
//! `/workspace`. Codewhale keys `--continue` and its saved sessions on the
//! workspace path, so one profile shared by several projects keeps their
//! sessions apart only if each project keeps a distinct path inside the
//! container. Paths in receipts and tool output then also match the host, and
//! a native flag such as `--add-dir ~/ref` names a path that exists inside.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::host::resolve_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    ReadOnly,
    ReadWrite,
}

impl AccessMode {
    pub fn podman_flag(self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub path: PathBuf,
    pub mode: AccessMode,
}

impl Mount {
    pub fn volume_arg(&self, selinux_suffix: &str) -> String {
        format!(
            "{p}:{p}:{}{selinux_suffix}",
            self.mode.podman_flag(),
            p = self.path.display()
        )
    }
}

/// Container paths a host directory may not be mirrored onto, or beneath.
/// Mounting over any of these replaces part of the image the agent runs on,
/// or the home directory that holds the mounted profile.
const RESERVED_TREES: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/proc",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/home/codewhale",
];

/// Paths that may hold a mirrored directory beneath them but may not be one.
/// `/var/home/alice/project` (Silverblue) and `/tmp/x` are ordinary; `/var`
/// itself is not.
const RESERVED_EXACT: &[&str] = &[
    "/", "/home", "/mnt", "/opt", "/root", "/srv", "/tmp", "/var",
];

pub fn check_mirrorable(path: &Path) -> Result<(), String> {
    let s = path.to_string_lossy();
    if s.contains(':') || s.contains(',') {
        return Err(format!(
            "'{s}' contains ':' or ',', which podman's -v syntax cannot express"
        ));
    }
    if RESERVED_EXACT.iter().any(|r| path == Path::new(r)) {
        return Err(format!("refusing to mount '{s}': too broad to mirror"));
    }
    if let Some(r) = RESERVED_TREES.iter().find(|r| path.starts_with(r)) {
        return Err(format!(
            "refusing to mount '{s}': it would land inside the container's own {r}"
        ));
    }
    Ok(())
}

/// Resolve the workspace and every extra directory, rejecting overlaps.
///
/// Nested mounts are refused because the inner one silently changes the access
/// mode of a subtree of the outer one, which makes `--ro` unreliable to read.
pub fn collect(
    workspace: &Path,
    workspace_mode: AccessMode,
    ro_dirs: &[PathBuf],
    rw_dirs: &[PathBuf],
    home: &Path,
) -> Result<Vec<Mount>, String> {
    let mut mounts = vec![Mount {
        path: workspace.to_path_buf(),
        mode: workspace_mode,
    }];
    let extra = ro_dirs
        .iter()
        .map(|p| (p, AccessMode::ReadOnly))
        .chain(rw_dirs.iter().map(|p| (p, AccessMode::ReadWrite)));
    for (raw, mode) in extra {
        mounts.push(Mount {
            path: resolve_dir(raw, home)?,
            mode,
        });
    }

    let mut seen = BTreeSet::new();
    for m in &mounts {
        check_mirrorable(&m.path)?;
        // Mounting the home directory, or a parent of it, hands the agent
        // ~/.ssh, ~/.config/gh and every other credential this runner keeps
        // out by construction.
        if home.starts_with(&m.path) {
            return Err(format!(
                "refusing to mount '{}': it contains your home directory",
                m.path.display()
            ));
        }
        if !seen.insert(m.path.clone()) {
            return Err(format!("'{}' is mounted twice", m.path.display()));
        }
    }
    for a in &mounts {
        for b in &mounts {
            if a.path != b.path && b.path.starts_with(&a.path) {
                return Err(format!(
                    "'{}' is inside '{}'; nested mounts are refused",
                    b.path.display(),
                    a.path.display()
                ));
            }
        }
    }
    Ok(mounts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_paths_are_refused() {
        for p in [
            "/",
            "/etc",
            "/etc/ssh",
            "/usr/local",
            "/home/codewhale/x",
            "/var",
            "/tmp",
        ] {
            assert!(check_mirrorable(Path::new(p)).is_err(), "{p} accepted");
        }
        for p in [
            "/home/alice/proj",
            "/var/home/alice/proj",
            "/tmp/build",
            "/srv/repo",
        ] {
            assert!(check_mirrorable(Path::new(p)).is_ok(), "{p} refused");
        }
    }

    #[test]
    fn volume_arg_mirrors_path() {
        let m = Mount {
            path: PathBuf::from("/home/a/p"),
            mode: AccessMode::ReadOnly,
        };
        assert_eq!(m.volume_arg(",z"), "/home/a/p:/home/a/p:ro,z");
    }

    #[test]
    fn nested_and_duplicate_mounts_are_refused() {
        let base = std::env::temp_dir().join(format!("cwc-mounts-{}", std::process::id()));
        let ws = base.join("ws");
        let inner = ws.join("inner");
        let other = base.join("other");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let ws = std::fs::canonicalize(&ws).unwrap();

        let err = collect(
            &ws,
            AccessMode::ReadWrite,
            std::slice::from_ref(&inner),
            &[],
            &base,
        )
        .unwrap_err();
        assert!(err.contains("nested"), "{err}");
        let err = collect(
            &ws,
            AccessMode::ReadWrite,
            std::slice::from_ref(&ws),
            &[],
            &base,
        )
        .unwrap_err();
        assert!(err.contains("twice"), "{err}");
        let err = collect(&ws, AccessMode::ReadWrite, &[], &[], &ws.join("inner")).unwrap_err();
        assert!(err.contains("home directory"), "{err}");
        let ok = collect(&ws, AccessMode::ReadWrite, &[other], &[], &base).unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[1].mode, AccessMode::ReadOnly);
        let _ = std::fs::remove_dir_all(&base);
    }
}
