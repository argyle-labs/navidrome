use plugin_toolkit::media::{
    Collection, CollectionDelete, CollectionKind, CollectionQuery, CollectionSet, MediaError,
    MediaMutation,
};
use plugin_toolkit::prelude::*;
use plugin_toolkit::serde_json;

use crate::api::{Navidrome, Playlist, PlaylistWrite};
use crate::criteria::Criteria;
use crate::media::transport;

pub async fn get(nav: &Navidrome, query: &CollectionQuery) -> Result<Vec<Collection>, MediaError> {
    if query.kind.is_some_and(|k| k != CollectionKind::Playlist) {
        return Ok(Vec::new());
    }
    let session = nav.login().await.map_err(transport)?;
    let playlists = session.playlists().await.map_err(transport)?;
    playlists
        .into_iter()
        .filter(|p| p.rules.is_some())
        .filter(|p| query.id.as_ref().is_none_or(|id| *id == p.id))
        .map(|p| to_collection(&p))
        .collect()
}

fn to_collection(p: &Playlist) -> Result<Collection, MediaError> {
    Ok(Collection {
        id: p.id.clone(),
        name: p.name.clone(),
        kind: CollectionKind::Playlist,
        items: Vec::new(),
        rule: p
            .rules
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| MediaError::Other(e.to_string()))?,
    })
}

fn invalid(msg: impl Into<String>) -> MediaError {
    MediaError::Other(msg.into())
}

fn done(message: String) -> Result<MediaMutation, MediaError> {
    Ok(MediaMutation {
        ok: true,
        message: Some(message),
    })
}

pub async fn set(nav: &Navidrome, req: &CollectionSet) -> Result<MediaMutation, MediaError> {
    let c = &req.collection;
    if c.kind != CollectionKind::Playlist {
        return Err(invalid("navidrome collections are playlists"));
    }
    let rule = c
        .rule
        .as_deref()
        .ok_or_else(|| invalid("navidrome manages smart playlists only; set `rule`"))?;
    let rules: Criteria =
        serde_json::from_str(rule).map_err(|e| invalid(format!("rule: {e}")))?;
    rules
        .validate()
        .map_err(|e| invalid(format!("playlist '{}': {e:#}", c.name)))?;
    let session = nav.login().await.map_err(transport)?;
    let existing = session.playlists().await.map_err(transport)?;
    let current = if c.id.is_empty() {
        owned(&existing, &session.user_id, |p| p.name == c.name)?
    } else {
        owned(&existing, &session.user_id, |p| p.id == c.id)?
    };
    if let Some(p) = current.filter(|p| !p.path.is_empty()) {
        return Err(invalid(format!(
            "playlist '{}' is imported from {}; Navidrome's scanner would revert an API edit, so change that file instead",
            p.name, p.path
        )));
    }
    let write = PlaylistWrite {
        name: &c.name,
        comment: None,
        public: current.is_some_and(|p| p.public),
        rules: &rules,
    };
    match current {
        Some(p) if p.name == c.name && p.rules.as_ref() == Some(&rules) => {
            done(format!("playlist '{}' unchanged", c.name))
        }
        Some(p) if req.dry_run => done(format!("would update playlist '{}' ({})", c.name, p.id)),
        None if req.dry_run => done(format!("would create playlist '{}'", c.name)),
        Some(p) => {
            session
                .update_playlist(&p.id, &write)
                .await
                .map_err(transport)?;
            done(format!("updated playlist '{}' ({})", c.name, p.id))
        }
        None => {
            let id = session.create_playlist(&write).await.map_err(transport)?;
            done(format!("created playlist '{}' ({id})", c.name))
        }
    }
}

pub async fn delete(nav: &Navidrome, req: &CollectionDelete) -> Result<MediaMutation, MediaError> {
    let session = nav.login().await.map_err(transport)?;
    let existing = session.playlists().await.map_err(transport)?;
    let Some(p) = owned(&existing, &session.user_id, |p| p.id == req.id)? else {
        return done(format!("playlist {} already gone", req.id));
    };
    if req.dry_run {
        return done(format!("would delete playlist '{}' ({})", p.name, p.id));
    }
    let deleted = session.delete_playlist(&p.id).await.map_err(transport)?;
    done(if deleted {
        format!("deleted playlist '{}' ({})", p.name, p.id)
    } else {
        format!("playlist {} already gone", p.id)
    })
}

fn owned<'a>(
    playlists: &'a [Playlist],
    user_id: &str,
    pick: impl Fn(&Playlist) -> bool,
) -> Result<Option<&'a Playlist>, MediaError> {
    let mut found = playlists.iter().filter(|p| p.owner_id == user_id && pick(p));
    let first = found.next();
    if let Some(p) = first {
        if found.next().is_some() {
            return Err(invalid(format!(
                "more than one playlist named '{}'; rename or delete the extras in Navidrome",
                p.name
            )));
        }
        if p.rules.is_none() {
            return Err(invalid(format!(
                "playlist '{}' exists but is not a smart playlist",
                p.name
            )));
        }
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{block, nav, serve_with};
    use plugin_toolkit::serde_json::Value;

    fn login() -> (u16, String) {
        (
            200,
            json!({"token": "jwt", "id": "u1", "name": "admin"}).to_string(),
        )
    }

    fn playlists(body: Value) -> impl Fn(&str, &str) -> Option<(u16, String)> {
        move |method, path| match (method, path) {
            ("POST", "/auth/login") => Some(login()),
            ("GET", "/api/playlist") => Some((200, body.to_string())),
            ("POST", "/api/playlist") => Some((200, json!({"id": "new1"}).to_string())),
            ("PUT" | "DELETE", p) if p.starts_with("/api/playlist/") => {
                Some((200, json!({"id": "pl1"}).to_string()))
            }
            _ => None,
        }
    }

    fn chill(id: &str, rule: &str, dry_run: bool) -> CollectionSet {
        CollectionSet {
            collection: Collection {
                id: id.into(),
                name: "Chill".into(),
                kind: CollectionKind::Playlist,
                items: Vec::new(),
                rule: Some(rule.into()),
            },
            dry_run,
        }
    }

    const RELAXED: &str = r#"{"all":[{"is":{"mood":"relaxed"}}]}"#;

    fn writes(calls: &[(String, String)]) -> Vec<(String, String)> {
        calls
            .iter()
            .filter(|(m, p)| m != "GET" && p != "/auth/login")
            .cloned()
            .collect()
    }

    #[test]
    fn set_creates_a_missing_playlist() {
        let calls = serve_with(playlists(json!([])), || {
            let m = block(set(&nav(), &chill("", RELAXED, false))).unwrap();
            assert!(m.message.unwrap().contains("new1"));
        });
        assert_eq!(
            writes(&calls),
            [("POST".to_string(), "/api/playlist".to_string())]
        );
    }

    #[test]
    fn set_updates_drift_and_leaves_a_match_alone() {
        let existing = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "rules": {"all": [{"is": {"mood": "sad"}}]}}]);
        let calls = serve_with(playlists(existing), || {
            block(set(&nav(), &chill("", RELAXED, false))).unwrap();
        });
        assert_eq!(
            writes(&calls),
            [("PUT".to_string(), "/api/playlist/pl1".to_string())]
        );
        let same = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "rules": {"all": [{"is": {"mood": "relaxed"}}]}}]);
        let calls = serve_with(playlists(same), || {
            let m = block(set(&nav(), &chill("pl1", RELAXED, false))).unwrap();
            assert!(m.message.unwrap().contains("unchanged"));
        });
        assert!(writes(&calls).is_empty(), "{calls:?}");
    }

    #[test]
    fn set_dry_run_never_writes() {
        let calls = serve_with(playlists(json!([])), || {
            let m = block(set(&nav(), &chill("", RELAXED, true))).unwrap();
            assert!(m.message.unwrap().starts_with("would create"));
        });
        assert!(writes(&calls).is_empty(), "{calls:?}");
    }

    #[test]
    fn set_refuses_plain_and_imported_playlists() {
        let plain = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1", "rules": null}]);
        serve_with(playlists(plain), || {
            let e = block(set(&nav(), &chill("", RELAXED, false))).unwrap_err();
            assert!(e.to_string().contains("not a smart playlist"), "{e}");
        });
        let imported = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "path": "/music/Chill.nsp", "rules": {"all": [{"is": {"mood": "sad"}}]}}]);
        let calls = serve_with(playlists(imported), || {
            let e = block(set(&nav(), &chill("", RELAXED, false))).unwrap_err();
            assert!(e.to_string().contains("Chill.nsp"), "{e}");
        });
        assert!(writes(&calls).is_empty(), "{calls:?}");
    }

    #[test]
    fn set_rejects_an_invalid_rule_before_calling_out() {
        let calls = serve_with(playlists(json!([])), || {
            let e = block(set(&nav(), &chill("", "{", false))).unwrap_err();
            assert!(e.to_string().contains("rule"), "{e}");
        });
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[test]
    fn delete_removes_by_id_and_dry_run_does_not() {
        let existing = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "rules": {"all": [{"is": {"mood": "relaxed"}}]}}]);
        let req = |dry_run| CollectionDelete {
            id: "pl1".into(),
            dry_run,
        };
        let calls = serve_with(playlists(existing.clone()), || {
            block(delete(&nav(), &req(true))).unwrap();
        });
        assert!(writes(&calls).is_empty(), "{calls:?}");
        let calls = serve_with(playlists(existing), || {
            block(delete(&nav(), &req(false))).unwrap();
        });
        assert_eq!(
            writes(&calls),
            [("DELETE".to_string(), "/api/playlist/pl1".to_string())]
        );
    }

    #[test]
    fn get_lists_only_smart_playlists_as_rules() {
        let existing = json!([
            {"id": "pl1", "name": "Chill", "ownerId": "u1",
             "rules": {"all": [{"is": {"mood": "relaxed"}}]}},
            {"id": "pl2", "name": "Mixtape", "ownerId": "u1", "rules": null}
        ]);
        serve_with(playlists(existing), || {
            let got = block(get(&nav(), &CollectionQuery::default())).unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].rule.as_deref(), Some(RELAXED));
        });
    }
}
