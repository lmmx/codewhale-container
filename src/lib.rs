//! codewhale-container: Codewhale in rootless Podman with a controlled route out.
//!
//! `docs/architecture.md` records what each component is trusted with.

pub mod allow;
pub mod assets;
pub mod broker;
pub mod cli;
pub mod egress;
pub mod gitgateway;
pub mod host;
pub mod mounts;
pub mod podman;
pub mod profile;
pub mod workspace;
