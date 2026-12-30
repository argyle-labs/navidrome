//! navidrome service backend — Music streaming (Subsonic API).
//!
//! Implements `ServiceBackend` so the generic `service.*` tools
//! (deploy/backup/restore/configure/status/connect/sync) drive navidrome.
//! Modeled on the nfs StorageBackend. See orca/docs/PLUGIN-PROGRAM.md.
//!
//! Also registers `NavidromeMedia` (`src/tools.rs`) as a `media` `served_by`
//! backend for `Music` (list, search, scan). The plugin registers no tools of
//! its own; the Subsonic client (`src/api.rs`) and smart-playlist engine
//! (`src/smart_playlist.rs`) are library code behind those seams.

use plugin_toolkit::service::{Runtime, ServiceBackend, ServiceCapability};

pub mod api;
pub mod criteria;
mod md5;
pub mod smart_playlist;
pub mod tools;

/// navidrome backend. Holds only the provider name; the instance id and its
/// `Routes` come from the generic `service.*` tools on each op.
#[derive(Debug, Clone)]
pub struct NavidromeBackend {
    provider: &'static str,
}

impl NavidromeBackend {
    pub fn new(provider: &'static str) -> Self {
        Self { provider }
    }
}

impl ServiceBackend for NavidromeBackend {
    fn provider(&self) -> &str {
        self.provider
    }

    /// Runtimes navidrome can be placed on. `service.deploy` hands the
    /// `workload_spec` to a matching deploy target — this backend never
    /// drives pct/docker itself (that mechanic lives in the deploy-target domain).
    fn runtimes(&self) -> Vec<Runtime> {
        vec![Runtime::Docker, Runtime::Podman, Runtime::Lxc, Runtime::Vm]
    }

    fn capabilities(&self) -> Vec<ServiceCapability> {
        vec![
            ServiceCapability::Deploy,
            ServiceCapability::Backup,
            ServiceCapability::Restore,
            ServiceCapability::Configure,
            ServiceCapability::Status,
        ]
    }

    fn default_port(&self) -> u16 {
        4533
    }

    /// In-workload paths holding config/data. This is ALL navidrome declares for
    /// backup — the generic pluggable backup (tar for containers/LXC, PBS for
    /// Proxmox guests when available) snapshots these. No backup/restore code
    /// here; those are inherited from ServiceBackend's defaults.
    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_provider() {
        let b = NavidromeBackend::new("navidrome");
        assert_eq!(b.provider(), "navidrome");
    }
}
