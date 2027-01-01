use plugin_toolkit::contract::config::OrcaEnv;
use plugin_toolkit::instances::{instances, InstanceConfig, PluginInstance};
use plugin_toolkit::prelude::*;
use plugin_toolkit::secrets::get_required;
use plugin_toolkit::tool_manifest::minimal_ctx;

use crate::api::Navidrome;

#[orca::object]
pub struct NavidromeInstance {
    pub base_url: String,
    pub username: String,
    #[orca(default)]
    pub insecure: bool,
}

impl InstanceConfig for NavidromeInstance {
    const PLUGIN: &'static str = "navidrome";
}

fn first_enabled() -> Result<Option<PluginInstance<NavidromeInstance>>> {
    let mut ctx = minimal_ctx(OrcaEnv::default());
    ctx.set_plugin_principal(NavidromeInstance::PLUGIN);
    Ok(instances::<NavidromeInstance>(&ctx)?
        .into_iter()
        .filter(|i| i.enabled)
        .min_by(|a, b| a.name.cmp(&b.name)))
}

fn connect_to(instance: &PluginInstance<NavidromeInstance>) -> Result<Navidrome> {
    let decl = instance
        .secrets
        .get("password")
        .ok_or_else(|| anyhow!("navidrome instance `{}` has no `password` secret", instance.name))?;
    let password = get_required(&decl.path.to_string())?;
    Navidrome::new(
        &instance.config.base_url,
        &instance.config.username,
        password.expose_secret(),
        instance.config.insecure,
    )
}

pub fn connect() -> Result<Option<Navidrome>> {
    first_enabled()?.as_ref().map(connect_to).transpose()
}
