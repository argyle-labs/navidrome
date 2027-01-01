use plugin_toolkit::media::{
    Capability, Collection, CollectionDelete, CollectionQuery, CollectionSet, LibraryState,
    MediaBackend, MediaError, MediaItem, MediaMutation, MediaScanRequest, MediaType, MediaUrl,
    Scope,
};

use crate::api::{Navidrome, SearchResult};
use crate::smart_playlist;

#[derive(Debug, Clone)]
pub struct NavidromeMedia;

pub(crate) fn transport(e: plugin_toolkit::anyhow::Error) -> MediaError {
    MediaError::Transport(format!("{e:#}"))
}

fn connect() -> Result<Navidrome, MediaError> {
    crate::instance::connect()
        .map_err(transport)?
        .ok_or_else(|| MediaError::NotFound("no enabled navidrome instance".into()))
}

#[plugin_toolkit::prelude::orca::seam]
impl MediaBackend for NavidromeMedia {
    fn name(&self) -> &str {
        "navidrome"
    }
    fn media_type(&self) -> MediaType {
        MediaType::Music
    }
    fn capabilities(&self) -> Vec<Capability> {
        vec![
            Capability::ServedBy,
            Capability::Url,
            Capability::List,
            Capability::Search,
            Capability::Scan,
            Capability::LibraryState,
            Capability::Collections,
        ]
    }
    fn endpoint(&self) -> String {
        String::new()
    }

    async fn url(&self) -> Result<MediaUrl, MediaError> {
        Ok(MediaUrl {
            primary: connect()?.base_url().to_string(),
            alternates: Vec::new(),
        })
    }

    async fn list(&self) -> Result<Vec<MediaItem>, MediaError> {
        let artists = connect()?.artists().await.map_err(transport)?;
        Ok(artists.into_iter().map(|a| item(a.id, a.name)).collect())
    }

    async fn search(&self, query: &str) -> Result<Vec<MediaItem>, MediaError> {
        Ok(items(connect()?.search(query).await.map_err(transport)?))
    }

    async fn scan(&self, req: &MediaScanRequest) -> Result<MediaMutation, MediaError> {
        if !matches!(req.scope, Scope::All) {
            return Err(MediaError::Other(
                "navidrome scans only the whole library".into(),
            ));
        }
        if req.dry_run {
            return Ok(MediaMutation {
                ok: true,
                message: Some("would scan the whole library".into()),
            });
        }
        let status = connect()?.start_scan(false).await.map_err(transport)?;
        Ok(MediaMutation {
            ok: true,
            message: Some(format!("scan queued; {} files processed", status.count)),
        })
    }

    async fn library_state(&self, _scope: &Scope) -> Result<LibraryState, MediaError> {
        let status = connect()?.scan_status().await.map_err(transport)?;
        Ok(LibraryState {
            item_count: u64::try_from(status.count).unwrap_or(0),
            items: Vec::new(),
        })
    }

    async fn collection_get(&self, query: &CollectionQuery) -> Result<Vec<Collection>, MediaError> {
        smart_playlist::get(&connect()?, query).await
    }

    async fn collection_set(&self, req: &CollectionSet) -> Result<MediaMutation, MediaError> {
        smart_playlist::set(&connect()?, req).await
    }

    async fn collection_delete(&self, req: &CollectionDelete) -> Result<MediaMutation, MediaError> {
        smart_playlist::delete(&connect()?, req).await
    }
}

fn item(id: String, title: String) -> MediaItem {
    MediaItem {
        id,
        title,
        status: None,
        path: None,
    }
}

fn items(r: SearchResult) -> Vec<MediaItem> {
    let artists = r.artists.into_iter().map(|a| item(a.id, a.name));
    let albums = r.albums.into_iter().map(|a| item(a.id, a.name));
    let songs = r.songs.into_iter().map(|s| item(s.id, s.title));
    artists.chain(albums).chain(songs).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{block, nav, serve_with};
    use plugin_toolkit::prelude::json;

    #[test]
    fn advertises_music_collections() {
        assert_eq!(NavidromeMedia.name(), "navidrome");
        assert_eq!(NavidromeMedia.media_type(), MediaType::Music);
        assert!(NavidromeMedia
            .capabilities()
            .contains(&Capability::Collections));
    }

    #[test]
    fn search_orders_artists_then_albums_then_songs() {
        let body = json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
            "searchResult3": {
                "artist": [{"id": "ar_1", "name": "Burial"}],
                "album": [{"id": "al_1", "name": "Untrue"}],
                "song": [{"id": "tr_1", "title": "Archangel"}]
            }}})
        .to_string();
        serve_with(
            move |_, p| p.starts_with("/rest/search3.view").then(|| (200, body.clone())),
            || {
                let got = items(block(nav().search("burial")).unwrap());
                let ids: Vec<_> = got.iter().map(|i| i.id.as_str()).collect();
                assert_eq!(ids, ["ar_1", "al_1", "tr_1"]);
            },
        );
    }
}
