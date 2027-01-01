use plugin_toolkit::prelude::*;

use crate::api::{MusicFolder, Navidrome, NowPlayingEntry};

#[orca::object(args, copy, verbatim)]
pub struct NoArgs {}

fn connect() -> Result<Navidrome> {
    crate::instance::connect()?.ok_or_else(|| anyhow!("no enabled navidrome instance"))
}

#[orca::tool(
    id = "01a267ff-20cd-72aa-95ec-f18ec725ef51",
    domain = "navidrome",
    verb = "libraries",
    role = "read",
    description = "Configured music folders."
)]
async fn navidrome_libraries(_args: NoArgs, _ctx: &ToolCtx) -> Result<Vec<MusicFolder>> {
    connect()?.music_folders().await
}

#[orca::tool(
    id = "01a267ff-20cd-781f-95ee-0f2c862206ae",
    domain = "navidrome",
    verb = "now_playing",
    role = "read",
    description = "Who is streaming what right now."
)]
async fn navidrome_now_playing(_args: NoArgs, _ctx: &ToolCtx) -> Result<Vec<NowPlayingEntry>> {
    connect()?.now_playing().await
}
