//! Smart playlists managed through Navidrome's native API. The music library
//! is mounted read-only, so playlists are upserted over `/api/playlist`
//! instead of written as `.nsp` files.

use plugin_toolkit::prelude::*;
use plugin_toolkit::serde_json;

use crate::api::{NativeSession, Navidrome, Playlist, PlaylistWrite};
use crate::criteria::{Criteria, Field, FieldIs, Rule};

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
pub struct SmartPlaylistSpec {
    pub name: String,
    #[orca(description = "Omitted, an existing comment is kept.")]
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub public: bool,
    pub rules: Criteria,
}

impl SmartPlaylistSpec {
    fn new(name: &str, rules: Criteria) -> Self {
        Self {
            name: name.to_string(),
            comment: None,
            public: false,
            rules,
        }
    }

    fn write(&self) -> PlaylistWrite<'_> {
        PlaylistWrite {
            name: &self.name,
            comment: self.comment.as_deref(),
            public: self.public,
            rules: &self.rules,
        }
    }

    fn matches(&self, current: &Playlist) -> bool {
        current.rules.as_ref() == Some(&self.rules)
            && current.public == self.public
            && self.comment.as_ref().is_none_or(|c| *c == current.comment)
    }
}

pub fn parse_spec(s: &str) -> std::result::Result<SmartPlaylistSpec, String> {
    serde_json::from_str(s.trim()).map_err(|e| format!("playlist {s}: {e}"))
}

#[orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    #[orca(
        description = "Playlists over the bucketed `mood` (happy/sad/relaxed/aggressive/party/acoustic/electronic), `energy` (low/mid/high), and `voice` (instrumental/vocal) tags."
    )]
    Moods,
}

impl Preset {
    pub fn specs(self) -> Vec<SmartPlaylistSpec> {
        match self {
            Self::Moods => mood_playlists(),
        }
    }
}

fn mood_playlists() -> Vec<SmartPlaylistSpec> {
    let mood = |value| Rule::tag_is("mood", value);
    let high_energy = || Rule::tag_is("energy", "high");
    vec![
        SmartPlaylistSpec::new("Chill", Criteria::all(vec![mood("relaxed")])),
        SmartPlaylistSpec::new("Happy", Criteria::all(vec![mood("happy")])),
        SmartPlaylistSpec::new("Melancholy", Criteria::all(vec![mood("sad")])),
        SmartPlaylistSpec::new(
            "Workout",
            Criteria::any(vec![mood("aggressive"), high_energy()]),
        ),
        SmartPlaylistSpec::new("Party", Criteria::all(vec![mood("party")])),
        SmartPlaylistSpec::new(
            "Acoustic Calm",
            Criteria::all(vec![mood("acoustic"), mood("relaxed")]),
        ),
        SmartPlaylistSpec::new(
            "Electronic Energy",
            Criteria::all(vec![mood("electronic"), high_energy()]),
        ),
        SmartPlaylistSpec::new(
            "Focus",
            Criteria::all(vec![mood("relaxed"), Rule::tag_is("voice", "instrumental")]),
        ),
        SmartPlaylistSpec::new(
            "Fresh & Fitting",
            Criteria::all(vec![
                Rule::InTheLast(FieldIs::new(Field::DateAdded, 30)),
                Rule::IsPresent(FieldIs::new(Field::named("mood"), true)),
            ]),
        ),
    ]
}

#[orca_struct]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistAction {
    Create,
    Update,
    Unchanged,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPlaylist {
    pub name: String,
    pub action: PlaylistAction,
    #[orca(description = "Unset for a playlist a dry run would create, or one that failed to.")]
    pub id: Option<String>,
    #[orca(
        description = "Set when this playlist could not be planned or written; the others in the batch are still applied."
    )]
    pub error: Option<String>,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub dry_run: bool,
    pub playlists: Vec<PlannedPlaylist>,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteReport {
    pub name: String,
    pub dry_run: bool,
    pub id: Option<String>,
    pub deleted: bool,
    pub already_gone: bool,
}

pub async fn list(nav: &Navidrome) -> Result<Vec<Playlist>> {
    let session = nav.login().await?;
    let playlists = session.playlists().await?;
    Ok(playlists
        .into_iter()
        .filter(|p| p.rules.is_some())
        .collect())
}

pub async fn apply(
    nav: &Navidrome,
    specs: &[SmartPlaylistSpec],
    dry_run: bool,
) -> Result<ApplyReport> {
    if specs.is_empty() {
        bail!("nothing to apply: pass a preset or at least one playlist");
    }
    if let Some(dup) = specs
        .iter()
        .enumerate()
        .find(|(i, s)| specs[..*i].iter().any(|p| p.name == s.name))
    {
        bail!("playlist '{}' is listed more than once", dup.1.name);
    }
    for spec in specs {
        spec.rules
            .validate()
            .with_context(|| format!("playlist '{}'", spec.name))?;
    }
    let session = nav.login().await?;
    let existing = session.playlists().await?;
    let mut planned = Vec::with_capacity(specs.len());
    for spec in specs {
        let entry = match plan_one(&existing, &session.user_id, spec) {
            Ok((action, current)) => {
                match apply_one(&session, spec, action, current, dry_run).await {
                    Ok(id) => PlannedPlaylist {
                        name: spec.name.clone(),
                        action,
                        id,
                        error: None,
                    },
                    Err(e) => PlannedPlaylist {
                        name: spec.name.clone(),
                        action,
                        id: current.map(|p| p.id.clone()),
                        error: Some(format!("{e:#}")),
                    },
                }
            }
            Err(e) => PlannedPlaylist {
                name: spec.name.clone(),
                action: PlaylistAction::Unchanged,
                id: None,
                error: Some(format!("{e:#}")),
            },
        };
        planned.push(entry);
    }
    Ok(ApplyReport {
        dry_run,
        playlists: planned,
    })
}

fn plan_one<'a>(
    existing: &'a [Playlist],
    user_id: &str,
    spec: &SmartPlaylistSpec,
) -> Result<(PlaylistAction, Option<&'a Playlist>)> {
    let current = owned_smart_playlist(existing, user_id, &spec.name)?;
    let action = match current {
        None => PlaylistAction::Create,
        Some(p) if spec.matches(p) => PlaylistAction::Unchanged,
        Some(p) if !p.path.is_empty() => bail!(
            "playlist '{}' is imported from {}; Navidrome's scanner would revert an API edit, so change that file instead",
            spec.name,
            p.path
        ),
        Some(_) => PlaylistAction::Update,
    };
    Ok((action, current))
}

async fn apply_one(
    session: &NativeSession<'_>,
    spec: &SmartPlaylistSpec,
    action: PlaylistAction,
    current: Option<&Playlist>,
    dry_run: bool,
) -> Result<Option<String>> {
    match (action, current) {
        (PlaylistAction::Create, _) if !dry_run => {
            Ok(Some(session.create_playlist(&spec.write()).await?))
        }
        (PlaylistAction::Update, Some(p)) if !dry_run => {
            session.update_playlist(&p.id, &spec.write()).await?;
            Ok(Some(p.id.clone()))
        }
        _ => Ok(current.map(|p| p.id.clone())),
    }
}

pub async fn delete(nav: &Navidrome, name: &str, dry_run: bool) -> Result<DeleteReport> {
    let session = nav.login().await?;
    let existing = session.playlists().await?;
    let id = owned_smart_playlist(&existing, &session.user_id, name)?.map(|p| p.id.clone());
    let mut report = DeleteReport {
        name: name.to_string(),
        dry_run,
        id: id.clone(),
        deleted: false,
        already_gone: id.is_none(),
    };
    if let (Some(id), false) = (id, dry_run) {
        report.deleted = session.delete_playlist(&id).await?;
        report.already_gone = !report.deleted;
    }
    Ok(report)
}

/// Upserts match by name among the logged-in user's playlists only; a plain
/// playlist under that name is refused rather than turned into a smart one.
fn owned_smart_playlist<'a>(
    playlists: &'a [Playlist],
    user_id: &str,
    name: &str,
) -> Result<Option<&'a Playlist>> {
    let mut named = playlists
        .iter()
        .filter(|p| p.owner_id == user_id && p.name == name);
    let found = named.next();
    if named.next().is_some() {
        bail!("more than one playlist named '{name}'; rename or delete the extras in Navidrome");
    }
    match found {
        Some(p) if p.rules.is_none() => {
            bail!("playlist '{name}' exists but is not a smart playlist")
        }
        found => Ok(found),
    }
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

    fn chill() -> SmartPlaylistSpec {
        SmartPlaylistSpec::new(
            "Chill",
            Criteria::all(vec![Rule::tag_is("mood", "relaxed")]),
        )
    }

    #[test]
    fn mood_preset_covers_every_requested_playlist() {
        let names: Vec<String> = Preset::Moods.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "Chill",
                "Happy",
                "Melancholy",
                "Workout",
                "Party",
                "Acoustic Calm",
                "Electronic Energy",
                "Focus",
                "Fresh & Fitting"
            ]
        );
        let workout = &Preset::Moods.specs()[3];
        assert_eq!(
            serde_json::to_value(&workout.rules).unwrap(),
            json!({"any": [{"is": {"mood": "aggressive"}}, {"is": {"energy": "high"}}]})
        );
    }

    #[test]
    fn apply_creates_missing_updates_drifted_and_skips_matching() {
        let existing = json!([
            {"id": "pl1", "name": "Chill", "ownerId": "u1", "public": false,
             "rules": {"all": [{"is": {"mood": "relaxed"}}]}},
            {"id": "pl2", "name": "Happy", "ownerId": "u1", "public": false,
             "rules": {"all": [{"is": {"mood": "sad"}}]}},
            {"id": "pl3", "name": "Party", "ownerId": "someone-else", "public": true,
             "rules": {"all": [{"is": {"mood": "party"}}]}}
        ]);
        let specs: Vec<_> = Preset::Moods
            .specs()
            .into_iter()
            .filter(|s| ["Chill", "Happy", "Party"].contains(&s.name.as_str()))
            .collect();
        let mut report = None;
        let calls = serve_with(playlists(existing), || {
            report = Some(block(apply(&nav(), &specs, false)).unwrap());
        });
        let report = report.unwrap();
        let actions: Vec<_> = report
            .playlists
            .iter()
            .map(|p| (p.name.as_str(), p.action, p.id.as_deref()))
            .collect();
        assert_eq!(
            actions,
            [
                ("Chill", PlaylistAction::Unchanged, Some("pl1")),
                ("Happy", PlaylistAction::Update, Some("pl2")),
                ("Party", PlaylistAction::Create, Some("new1")),
            ]
        );
        let writes: Vec<_> = calls.iter().filter(|(m, _)| m != "GET").collect();
        assert_eq!(
            writes,
            [
                &("POST".to_string(), "/auth/login".to_string()),
                &("PUT".to_string(), "/api/playlist/pl2".to_string()),
                &("POST".to_string(), "/api/playlist".to_string()),
            ]
        );
    }

    #[test]
    fn apply_dry_run_plans_without_writing() {
        let mut report = None;
        let calls = serve_with(playlists(json!([])), || {
            report = Some(block(apply(&nav(), &[chill()], true)).unwrap());
        });
        let report = report.unwrap();
        assert!(report.dry_run);
        assert_eq!(report.playlists[0].action, PlaylistAction::Create);
        assert_eq!(report.playlists[0].id, None);
        assert_eq!(calls.len(), 2, "{calls:?}");
    }

    #[test]
    fn apply_refuses_to_convert_a_plain_playlist() {
        let existing = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1", "rules": null}]);
        serve_with(playlists(existing), || {
            let r = block(apply(&nav(), &[chill()], false)).unwrap();
            let e = r.playlists[0].error.as_deref().unwrap_or_default();
            assert!(e.contains("not a smart playlist"), "{e}");
        });
    }

    #[test]
    fn apply_reports_a_failed_write_and_still_applies_the_rest() {
        let existing = json!([
            {"id": "pl1", "name": "Chill", "ownerId": "u1",
             "rules": {"all": [{"is": {"mood": "sad"}}]}}
        ]);
        let route = move |method: &str, path: &str| match (method, path) {
            ("PUT", _) => Some((500, "boom".to_string())),
            _ => playlists(existing.clone())(method, path),
        };
        let happy =
            SmartPlaylistSpec::new("Happy", Criteria::all(vec![Rule::tag_is("mood", "happy")]));
        serve_with(route, || {
            let r = block(apply(&nav(), &[chill(), happy.clone()], false)).unwrap();
            assert!(
                r.playlists[0]
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("HTTP 500")),
                "{r:?}"
            );
            assert_eq!(r.playlists[1].action, PlaylistAction::Create);
            assert_eq!(r.playlists[1].id.as_deref(), Some("new1"));
            assert_eq!(r.playlists[1].error, None);
        });
    }

    #[test]
    fn apply_refuses_to_edit_a_file_imported_playlist() {
        let existing = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "path": "/music/Chill.nsp", "rules": {"all": [{"is": {"mood": "sad"}}]}}]);
        let calls = serve_with(playlists(existing), || {
            let r = block(apply(&nav(), &[chill()], false)).unwrap();
            let e = r.playlists[0].error.as_deref().unwrap_or_default();
            assert!(e.contains("Chill.nsp"), "{e}");
        });
        assert!(!calls.iter().any(|(m, _)| m == "PUT"), "{calls:?}");
    }

    #[test]
    fn apply_rejects_duplicate_names() {
        let e = block(apply(&nav(), &[chill(), chill()], true))
            .unwrap_err()
            .to_string();
        assert!(e.contains("more than once"), "{e}");
    }

    #[test]
    fn delete_removes_an_owned_smart_playlist_and_dry_run_does_not() {
        let existing = json!([{"id": "pl1", "name": "Chill", "ownerId": "u1",
            "rules": {"all": [{"is": {"mood": "relaxed"}}]}}]);
        let calls = serve_with(playlists(existing.clone()), || {
            let r = block(delete(&nav(), "Chill", true)).unwrap();
            assert!(r.dry_run && !r.deleted && !r.already_gone);
        });
        assert!(!calls.iter().any(|(m, _)| m == "DELETE"), "{calls:?}");
        let calls = serve_with(playlists(existing), || {
            let r = block(delete(&nav(), "Chill", false)).unwrap();
            assert!(r.deleted && r.id.as_deref() == Some("pl1"));
        });
        assert!(calls.contains(&("DELETE".into(), "/api/playlist/pl1".into())));
    }

    #[test]
    fn delete_of_a_missing_playlist_is_a_no_op() {
        serve_with(playlists(json!([])), || {
            let r = block(delete(&nav(), "Chill", false)).unwrap();
            assert!(r.already_gone && !r.deleted);
        });
    }

    #[test]
    fn list_returns_only_smart_playlists() {
        let existing = json!([
            {"id": "pl1", "name": "Chill", "ownerId": "u1",
             "rules": {"all": [{"is": {"mood": "relaxed"}}]}},
            {"id": "pl2", "name": "Mixtape", "ownerId": "u1", "rules": null}
        ]);
        serve_with(playlists(existing), || {
            let got = block(list(&nav())).unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].name, "Chill");
        });
    }
}
