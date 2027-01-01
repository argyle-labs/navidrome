use plugin_toolkit::service::{Runtime, ServiceBackend, ServiceCapability};

pub mod api;
pub mod criteria;
pub mod instance;
mod md5;
pub mod media;
pub mod smart_playlist;
pub mod tools;

#[derive(Debug, Clone)]
pub struct NavidromeBackend;

impl ServiceBackend for NavidromeBackend {
    fn provider(&self) -> &str {
        "navidrome"
    }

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

    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_provider() {
        assert_eq!(NavidromeBackend.provider(), "navidrome");
    }
}
