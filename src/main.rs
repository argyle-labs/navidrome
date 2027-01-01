plugin_toolkit::instrument::bootstrap!();
use plugin_toolkit::plugin::PluginServer;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    PluginServer::named("navidrome", plugin_toolkit::plugin_version!())
        .service(navidrome::NavidromeBackend)
        .media(navidrome::media::NavidromeMedia)
        .instance_config::<navidrome::instance::NavidromeInstance>()
        .serve()
}
