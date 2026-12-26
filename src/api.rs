//! Navidrome's Subsonic REST API (`/rest/*.view`), authenticated with
//! Subsonic's legacy token scheme (`u`/`t`/`s`: `t = md5(password + salt)`,
//! a fresh random `s` per request) and `f=json` for a JSON (not XML) body.
//! The plaintext password never goes on the wire for Subsonic calls.
//!
//! Smart playlists live only on Navidrome's native API (`/api/*`), reached
//! with a JWT from `POST /auth/login` (the one request that carries the
//! password) sent as `x-nd-authorization: Bearer <token>`.
//!
//! Requests ride orca's `http.request` capability (`delegated-http`).

use crate::criteria::Criteria;
use crate::md5;
use plugin_toolkit::api_client::ApiClientBuilder;
use plugin_toolkit::prelude::*;
use plugin_toolkit::progenitor_client::QueryParam;
use plugin_toolkit::reqwest::header::HeaderValue;
use plugin_toolkit::reqwest::{Client as HttpClient, RequestBuilder};
use plugin_toolkit::serde::de::DeserializeOwned;
use plugin_toolkit::serde_json::{self, Value};

/// Subsonic protocol version this client speaks. Navidrome accepts older
/// clients too, but pinning one keeps responses predictable.
const API_VERSION: &str = "1.16.1";
const CLIENT_NAME: &str = "orca-navidrome";

pub struct Navidrome {
    base_url: String,
    username: String,
    password: String,
    http: HttpClient,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
pub struct ServerInfo {
    #[orca(description = "Subsonic protocol version the server reports.")]
    pub version: String,
    #[orca(description = "Server implementation, e.g. \"navidrome\".")]
    pub server_type: String,
    #[orca(description = "Navidrome's own version string.")]
    pub server_version: String,
    pub open_subsonic: bool,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicFolder {
    pub id: String,
    pub name: String,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanStatus {
    pub scanning: bool,
    #[orca(description = "Files processed so far in the current (or last) scan.")]
    pub count: i64,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlayingEntry {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub username: String,
    pub minutes_ago: i64,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistEntry {
    pub id: String,
    pub name: String,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumEntry {
    pub id: String,
    pub name: String,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongEntry {
    pub id: String,
    pub title: String,
}

#[orca_struct]
#[orca(description = "`search3.view` results, grouped the way Subsonic returns them.")]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    pub artists: Vec<ArtistEntry>,
    pub albums: Vec<AlbumEntry>,
    pub songs: Vec<SongEntry>,
}

#[orca_struct]
#[orca(
    description = "A playlist as Navidrome's native API (`/api/playlist`) returns it; `rules` is set only on smart playlists."
)]
#[derive(Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub owner_name: String,
    #[serde(default)]
    pub song_count: i64,
    #[orca(description = "Set when the playlist was imported from a file in the library.")]
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub rules: Option<Criteria>,
}

/// The fields Navidrome lets a client set on a playlist. A field left out of
/// a `PUT` is untouched.
#[derive(Debug, Clone, Serialize)]
#[serde(crate = "plugin_toolkit::serde")]
pub struct PlaylistWrite<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<&'a str>,
    pub public: bool,
    pub rules: &'a Criteria,
}

#[derive(Serialize)]
#[serde(crate = "plugin_toolkit::serde")]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
#[serde(crate = "plugin_toolkit::serde")]
struct LoginResponse {
    token: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(crate = "plugin_toolkit::serde")]
struct Created {
    id: String,
}

/// A JWT session on Navidrome's native API (`/api/*`), which the Subsonic
/// token scheme does not reach.
pub struct NativeSession<'a> {
    nav: &'a Navidrome,
    authorization: HeaderValue,
    pub user_id: String,
}

impl Navidrome {
    pub fn new(base_url: &str, username: &str, password: &str, insecure: bool) -> Result<Self> {
        let http = ApiClientBuilder::new().insecure(insecure).build()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            username: username.to_string(),
            password: password.to_string(),
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, endpoint: &str) -> String {
        format!("{}/rest/{endpoint}", self.base_url)
    }

    /// Builds auth params per Subsonic's legacy token scheme: a fresh random
    /// `s`(alt) each call, and `t` = `md5(password + salt)` in place of a
    /// plaintext password.
    fn base_params(&self) -> Vec<(&'static str, String)> {
        let salt = plugin_toolkit::mint_uuidv7();
        let token = md5::hex(&format!("{}{salt}", self.password));
        vec![
            ("u", self.username.clone()),
            ("t", token),
            ("s", salt),
            ("v", API_VERSION.to_string()),
            ("c", CLIENT_NAME.to_string()),
            ("f", "json".to_string()),
        ]
    }

    /// `GET` a `.view` endpoint, unwrap the `subsonic-response` envelope, and
    /// return its body on `status: "ok"`.
    async fn call(&self, endpoint: &str, extra: &[(&str, String)]) -> Result<Value> {
        let mut params = self.base_params();
        params.extend(extra.iter().cloned());
        let req = params
            .iter()
            .fold(self.http.get(self.url(endpoint)), |r, (k, v)| {
                r.query(&QueryParam::new(k, v))
            });
        let resp = req.send().await.map_err(|e| anyhow!("{endpoint}: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.map_err(|e| anyhow!("{endpoint}: {e}"))?;
        if !status.is_success() {
            bail!(
                "{endpoint}: HTTP {} {}",
                status.as_u16(),
                error_excerpt(&body)
            );
        }
        let v: Value =
            serde_json::from_str(&body).map_err(|e| anyhow!("{endpoint}: decode: {e}"))?;
        let root = &v["subsonic-response"];
        match root["status"].as_str() {
            Some("ok") => Ok(root.clone()),
            Some("failed") => bail!(
                "{endpoint}: subsonic error {}: {}",
                root["error"]["code"].as_i64().unwrap_or(0),
                root["error"]["message"].as_str().unwrap_or("unknown"),
            ),
            _ => bail!("{endpoint}: unexpected response: {}", error_excerpt(&body)),
        }
    }

    pub async fn server_info(&self) -> Result<ServerInfo> {
        let v = self.call("ping.view", &[]).await?;
        Ok(ServerInfo {
            version: str_of(&v["version"]),
            server_type: str_of(&v["type"]),
            server_version: str_of(&v["serverVersion"]),
            open_subsonic: v["openSubsonic"].as_bool().unwrap_or(false),
        })
    }

    pub async fn music_folders(&self) -> Result<Vec<MusicFolder>> {
        let v = self.call("getMusicFolders.view", &[]).await?;
        arr(&v["musicFolders"]["musicFolder"])
            .iter()
            .map(parse_music_folder)
            .collect()
    }

    /// Queue a library scan. `full_scan` reprocesses every file instead of
    /// only changed ones.
    pub async fn start_scan(&self, full_scan: bool) -> Result<ScanStatus> {
        let extra = [("fullScan", full_scan.to_string())];
        let v = self.call("startScan.view", &extra).await?;
        parse_scan_status(&v["scanStatus"])
    }

    pub async fn scan_status(&self) -> Result<ScanStatus> {
        let v = self.call("getScanStatus.view", &[]).await?;
        parse_scan_status(&v["scanStatus"])
    }

    pub async fn now_playing(&self) -> Result<Vec<NowPlayingEntry>> {
        let v = self.call("getNowPlaying.view", &[]).await?;
        Ok(arr(&v["nowPlaying"]["entry"])
            .iter()
            .map(parse_now_playing_entry)
            .collect())
    }

    /// Every artist in the library (`getArtists.view`). Unlike album/song
    /// listings, Subsonic returns the whole artist tree in one call — there is
    /// no `size`/`offset` paging parameter for this endpoint.
    pub async fn artists(&self) -> Result<Vec<ArtistEntry>> {
        let v = self.call("getArtists.view", &[]).await?;
        let mut out = Vec::new();
        for idx in arr(&v["artists"]["index"]) {
            for a in arr(&idx["artist"]) {
                out.push(ArtistEntry {
                    id: id_of(&a["id"])?,
                    name: str_of(&a["name"]),
                });
            }
        }
        Ok(out)
    }

    /// Free-text search across artists/albums/songs (`search3.view`).
    pub async fn search(&self, query: &str) -> Result<SearchResult> {
        let extra = [("query", query.to_string())];
        let v = self.call("search3.view", &extra).await?;
        let r = &v["searchResult3"];
        Ok(SearchResult {
            artists: arr(&r["artist"])
                .iter()
                .map(|a| {
                    Ok(ArtistEntry {
                        id: id_of(&a["id"])?,
                        name: str_of(&a["name"]),
                    })
                })
                .collect::<Result<_>>()?,
            albums: arr(&r["album"])
                .iter()
                .map(|a| {
                    Ok(AlbumEntry {
                        id: id_of(&a["id"])?,
                        name: str_of(&a["name"]),
                    })
                })
                .collect::<Result<_>>()?,
            songs: arr(&r["song"])
                .iter()
                .map(|s| {
                    Ok(SongEntry {
                        id: id_of(&s["id"])?,
                        title: str_of(&s["title"]),
                    })
                })
                .collect::<Result<_>>()?,
        })
    }

    /// `POST /auth/login`: trades the endpoint's username/password for a JWT.
    pub async fn login(&self) -> Result<NativeSession<'_>> {
        let credentials = Credentials {
            username: &self.username,
            password: &self.password,
        };
        let req = self
            .http
            .post(format!("{}/auth/login", self.base_url))
            .json(&credentials);
        let login: LoginResponse = decode(
            "POST /auth/login",
            &self.exchange_ok("POST /auth/login", req).await?,
        )?;
        let mut authorization = format!("Bearer {}", login.token)
            .parse::<HeaderValue>()
            .map_err(|_| anyhow!("POST /auth/login: token is not a valid header value"))?;
        authorization.set_sensitive(true);
        Ok(NativeSession {
            nav: self,
            authorization,
            user_id: login.id,
        })
    }

    async fn exchange(&self, label: &str, req: RequestBuilder) -> Result<(u16, String)> {
        let resp = req.send().await.map_err(|e| anyhow!("{label}: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp.text().await.map_err(|e| anyhow!("{label}: {e}"))?;
        Ok((status, body))
    }

    async fn exchange_ok(&self, label: &str, req: RequestBuilder) -> Result<String> {
        let (status, body) = self.exchange(label, req).await?;
        if !(200..300).contains(&status) {
            bail!("{label}: HTTP {status} {}", error_excerpt(&body));
        }
        Ok(body)
    }
}

impl NativeSession<'_> {
    fn request(&self, req: RequestBuilder) -> RequestBuilder {
        req.header("x-nd-authorization", self.authorization.clone())
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api{path}", self.nav.base_url)
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        let label = "GET /api/playlist";
        let req = self.request(self.nav.http.get(self.url("/playlist")));
        decode(label, &self.nav.exchange_ok(label, req).await?)
    }

    /// Returns the new playlist's id.
    pub async fn create_playlist(&self, playlist: &PlaylistWrite<'_>) -> Result<String> {
        let label = "POST /api/playlist";
        let req = self.request(self.nav.http.post(self.url("/playlist")).json(playlist));
        let created: Created = decode(label, &self.nav.exchange_ok(label, req).await?)?;
        Ok(created.id)
    }

    pub async fn update_playlist(&self, id: &str, playlist: &PlaylistWrite<'_>) -> Result<()> {
        check_id(id)?;
        let label = format!("PUT /api/playlist/{id}");
        let req = self.request(
            self.nav
                .http
                .put(self.url(&format!("/playlist/{id}")))
                .json(playlist),
        );
        self.nav.exchange_ok(&label, req).await.map(|_| ())
    }

    /// Returns `false` when the playlist was already gone.
    pub async fn delete_playlist(&self, id: &str) -> Result<bool> {
        check_id(id)?;
        let label = format!("DELETE /api/playlist/{id}");
        let req = self.request(self.nav.http.delete(self.url(&format!("/playlist/{id}"))));
        match self.nav.exchange(&label, req).await? {
            (404, _) => Ok(false),
            (status, _) if (200..300).contains(&status) => Ok(true),
            (status, body) => bail!("{label}: HTTP {status} {}", error_excerpt(&body)),
        }
    }
}

fn decode<T: DeserializeOwned>(label: &str, body: &str) -> Result<T> {
    serde_json::from_str(body).map_err(|e| anyhow!("{label}: decode: {e}"))
}

/// Ids go into the request path, so anything beyond Navidrome's own id
/// alphabet is refused rather than escaped.
fn check_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("invalid playlist id {id:?}");
    }
    Ok(())
}

/// Subsonic ids are a string on the wire for most endpoints but plain
/// integers for music folders — accept either, but a response with neither
/// shape is a decode error, not an empty id.
fn id_of(v: &Value) -> Result<String> {
    match v {
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.clone()),
        _ => bail!("expected an id (string or number), got {v}"),
    }
}

fn parse_music_folder(v: &Value) -> Result<MusicFolder> {
    Ok(MusicFolder {
        id: id_of(&v["id"])?,
        name: str_of(&v["name"]),
    })
}

fn parse_scan_status(v: &Value) -> Result<ScanStatus> {
    Ok(ScanStatus {
        scanning: v["scanning"]
            .as_bool()
            .ok_or_else(|| anyhow!("scanStatus: missing or non-bool `scanning`"))?,
        count: v["count"]
            .as_i64()
            .ok_or_else(|| anyhow!("scanStatus: missing or non-integer `count`"))?,
    })
}

fn parse_now_playing_entry(v: &Value) -> NowPlayingEntry {
    NowPlayingEntry {
        id: str_of(&v["id"]),
        title: str_of(&v["title"]),
        artist: str_of(&v["artist"]),
        username: str_of(&v["username"]),
        minutes_ago: v["minutesAgo"].as_i64().unwrap_or(0),
    }
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

const ERROR_EXCERPT: usize = 256;

fn error_excerpt(body: &str) -> String {
    let body = plugin_toolkit::logging::scrub(body.trim());
    body.char_indices()
        .nth(ERROR_EXCERPT)
        .map_or(&*body, |(i, _)| &body[..i])
        .to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn error_excerpt_scrubs_a_secret_straddling_the_cut() {
        let secret = "A1b2C3d4".repeat(5);
        let body = format!(
            "{} {{\"api_key\": \"{secret}\"}}",
            "é".repeat(ERROR_EXCERPT - 20)
        );
        let out = error_excerpt(&body);
        assert!(out.chars().count() <= ERROR_EXCERPT, "{out}");
        for w in secret.as_bytes().windows(4) {
            let w = std::str::from_utf8(w).unwrap();
            assert!(!out.contains(w), "fragment {w} leaked: {out}");
        }
    }
    use std::sync::{Arc, Mutex};

    type Call = (String, String);

    pub(crate) fn serve_with<F>(
        route: impl Fn(&str, &str) -> Option<(u16, String)> + 'static,
        body: F,
    ) -> Vec<Call>
    where
        F: FnOnce(),
    {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        plugin_toolkit::capsink::with_cap_sink(
            Box::new(move |cap: &str, req: &str| {
                assert_eq!(cap, "http.request");
                let req: Value = serde_json::from_str(req).unwrap();
                let url = req["url"].as_str().unwrap().to_string();
                let method = req["method"].as_str().unwrap().to_string();
                let path = url.trim_start_matches("http://nav.test").to_string();
                log.lock().unwrap().push((method.clone(), path.clone()));
                let (status, body) = route(&method, &path).unwrap_or((404, "Not Found".into()));
                Ok(
                    plugin_toolkit::serde_json::to_string(&plugin_toolkit::abi::HttpResponse {
                        status,
                        headers: vec![],
                        body: body.into_bytes(),
                    })
                    .unwrap(),
                )
            }),
            body,
        );
        let out = seen.lock().unwrap().clone();
        out
    }

    fn serve<F>(path: &'static str, body: Value, f: F) -> Vec<Call>
    where
        F: FnOnce(),
    {
        serve_with(
            move |_, p| p.starts_with(path).then(|| (200, body.to_string())),
            f,
        )
    }

    pub(crate) fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    pub(crate) fn nav() -> Navidrome {
        Navidrome::new("http://nav.test/", "admin", "s3cret", false).unwrap()
    }

    /// Pulls a query param's value out of a captured wire path.
    fn param<'a>(path: &'a str, name: &str) -> Option<&'a str> {
        let query = path.split('?').nth(1)?;
        query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == name).then_some(v)
        })
    }

    #[test]
    fn create_playlist_sends_a_json_content_type() {
        let headers = Arc::new(Mutex::new(Vec::new()));
        let log = headers.clone();
        plugin_toolkit::capsink::with_cap_sink(
            Box::new(move |_: &str, req: &str| {
                let req: Value = serde_json::from_str(req).unwrap();
                let body = if req["url"].as_str().unwrap().ends_with("/auth/login") {
                    json!({"token": "jwt", "id": "u1"})
                } else {
                    log.lock().unwrap().push(req["headers"].clone());
                    json!({"id": "new1"})
                };
                Ok(
                    plugin_toolkit::serde_json::to_string(&plugin_toolkit::abi::HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: body.to_string().into_bytes(),
                    })
                    .unwrap(),
                )
            }),
            || {
                let rules = crate::criteria::Criteria::all(vec![crate::criteria::Rule::tag_is(
                    "mood", "happy",
                )]);
                let write = PlaylistWrite {
                    name: "Happy",
                    comment: None,
                    public: false,
                    rules: &rules,
                };
                let n = nav();
                let id = block(async { n.login().await?.create_playlist(&write).await }).unwrap();
                assert_eq!(id, "new1");
            },
        );
        let headers = headers.lock().unwrap();
        let content_types: Vec<&Value> = arr(&headers[0])
            .iter()
            .filter(|h| {
                h[0].as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case("content-type"))
            })
            .map(|h| &h[1])
            .collect();
        assert_eq!(content_types, [&json!("application/json")]);
    }

    #[test]
    fn server_info_parses_ping_response() {
        let calls = serve(
            "/rest/ping.view",
            json!({"subsonic-response": {
                "status": "ok", "version": "1.16.1", "type": "navidrome",
                "serverVersion": "0.52.0", "openSubsonic": true
            }}),
            || {
                let info = block(nav().server_info()).unwrap();
                assert_eq!(info.server_type, "navidrome");
                assert_eq!(info.server_version, "0.52.0");
                assert!(info.open_subsonic);
            },
        );
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1.contains("u=admin"), "{calls:?}");
        assert!(!calls[0].1.contains("p=s3cret"), "{calls:?}");
        assert!(!calls[0].1.contains("s3cret"), "{calls:?}");
        assert!(calls[0].1.contains("f=json"), "{calls:?}");

        let salt = param(&calls[0].1, "s").expect("s present");
        let token = param(&calls[0].1, "t").expect("t present");
        assert_eq!(token, md5::hex(&format!("s3cret{salt}")));
    }

    #[test]
    fn consecutive_calls_use_different_salts() {
        let calls = serve(
            "/rest/ping.view",
            json!({"subsonic-response": {
                "status": "ok", "version": "1.16.1", "type": "navidrome",
                "serverVersion": "0.52.0", "openSubsonic": true
            }}),
            || {
                let n = nav();
                block(n.server_info()).unwrap();
                block(n.server_info()).unwrap();
            },
        );
        assert_eq!(calls.len(), 2);
        let salt_a = param(&calls[0].1, "s").expect("s present");
        let salt_b = param(&calls[1].1, "s").expect("s present");
        assert_ne!(salt_a, salt_b, "{calls:?}");
    }

    #[test]
    fn music_folders_parses_the_list() {
        serve(
            "/rest/getMusicFolders.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "musicFolders": {"musicFolder": [
                    {"id": 0, "name": "Music"},
                    {"id": 1, "name": "Podcasts"}
                ]}
            }}),
            || {
                let folders = block(nav().music_folders()).unwrap();
                assert_eq!(
                    folders,
                    vec![
                        MusicFolder {
                            id: "0".into(),
                            name: "Music".into()
                        },
                        MusicFolder {
                            id: "1".into(),
                            name: "Podcasts".into()
                        },
                    ]
                );
            },
        );
    }

    #[test]
    fn start_scan_sends_full_scan_flag_and_parses_status() {
        let calls = serve(
            "/rest/startScan.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "scanStatus": {"scanning": true, "count": 0}
            }}),
            || {
                let status = block(nav().start_scan(true)).unwrap();
                assert!(status.scanning);
                assert_eq!(status.count, 0);
            },
        );
        assert!(calls[0].1.contains("fullScan=true"), "{calls:?}");
    }

    #[test]
    fn scan_status_parses_in_progress_counts() {
        serve(
            "/rest/getScanStatus.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "scanStatus": {"scanning": true, "count": 4821}
            }}),
            || {
                let status = block(nav().scan_status()).unwrap();
                assert!(status.scanning);
                assert_eq!(status.count, 4821);
            },
        );
    }

    #[test]
    fn now_playing_parses_entries() {
        serve(
            "/rest/getNowPlaying.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "nowPlaying": {"entry": [{
                    "id": "tr_1", "title": "Song", "artist": "Band",
                    "username": "alice", "minutesAgo": 2
                }]}
            }}),
            || {
                let entries = block(nav().now_playing()).unwrap();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].username, "alice");
                assert_eq!(entries[0].minutes_ago, 2);
            },
        );
    }

    #[test]
    fn now_playing_is_empty_when_nothing_is_playing() {
        serve(
            "/rest/getNowPlaying.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1"}}),
            || assert!(block(nav().now_playing()).unwrap().is_empty()),
        );
    }

    #[test]
    fn artists_flattens_the_index_tree() {
        serve(
            "/rest/getArtists.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "artists": {"index": [
                    {"name": "A", "artist": [{"id": "ar_1", "name": "Aphex Twin"}]},
                    {"name": "B", "artist": [
                        {"id": "ar_2", "name": "Boards of Canada"},
                        {"id": "ar_3", "name": "Burial"}
                    ]}
                ]}
            }}),
            || {
                let artists = block(nav().artists()).unwrap();
                assert_eq!(
                    artists,
                    vec![
                        ArtistEntry {
                            id: "ar_1".into(),
                            name: "Aphex Twin".into()
                        },
                        ArtistEntry {
                            id: "ar_2".into(),
                            name: "Boards of Canada".into()
                        },
                        ArtistEntry {
                            id: "ar_3".into(),
                            name: "Burial".into()
                        },
                    ]
                );
            },
        );
    }

    #[test]
    fn artists_is_empty_for_an_empty_library() {
        serve(
            "/rest/getArtists.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "artists": {"index": []}
            }}),
            || assert!(block(nav().artists()).unwrap().is_empty()),
        );
    }

    #[test]
    fn search_parses_artists_albums_and_songs() {
        let calls = serve(
            "/rest/search3.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "searchResult3": {
                    "artist": [{"id": "ar_1", "name": "Burial"}],
                    "album": [{"id": "al_1", "name": "Untrue"}],
                    "song": [{"id": "tr_1", "title": "Archangel"}]
                }
            }}),
            || {
                let r = block(nav().search("burial")).unwrap();
                assert_eq!(
                    r.artists,
                    vec![ArtistEntry {
                        id: "ar_1".into(),
                        name: "Burial".into()
                    }]
                );
                assert_eq!(
                    r.albums,
                    vec![AlbumEntry {
                        id: "al_1".into(),
                        name: "Untrue".into()
                    }]
                );
                assert_eq!(
                    r.songs,
                    vec![SongEntry {
                        id: "tr_1".into(),
                        title: "Archangel".into()
                    }]
                );
            },
        );
        assert!(calls[0].1.contains("query=burial"), "{calls:?}");
    }

    #[test]
    fn search_is_empty_when_nothing_matches() {
        serve(
            "/rest/search3.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "searchResult3": {}
            }}),
            || {
                let r = block(nav().search("nothing")).unwrap();
                assert!(r.artists.is_empty());
                assert!(r.albums.is_empty());
                assert!(r.songs.is_empty());
            },
        );
    }

    #[test]
    fn scan_status_errors_when_scanning_field_is_missing() {
        serve(
            "/rest/getScanStatus.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "scanStatus": {"count": 4821}
            }}),
            || {
                let e = block(nav().scan_status()).unwrap_err().to_string();
                assert!(e.contains("scanning"), "{e}");
            },
        );
    }

    #[test]
    fn music_folders_errors_when_id_is_the_wrong_shape() {
        serve(
            "/rest/getMusicFolders.view",
            json!({"subsonic-response": {"status": "ok", "version": "1.16.1",
                "musicFolders": {"musicFolder": [
                    {"id": true, "name": "Music"}
                ]}
            }}),
            || {
                let e = block(nav().music_folders()).unwrap_err().to_string();
                assert!(e.contains("id"), "{e}");
            },
        );
    }

    #[test]
    fn subsonic_failure_status_surfaces_the_message() {
        serve(
            "/rest/ping.view",
            json!({"subsonic-response": {"status": "failed", "version": "1.16.1",
                "error": {"code": 40, "message": "Wrong username or password"}
            }}),
            || {
                let e = block(nav().server_info()).unwrap_err().to_string();
                assert!(e.contains("Wrong username or password"), "{e}");
            },
        );
    }

    #[test]
    fn http_errors_surface_with_status() {
        serve_with(
            |_, _| None,
            || {
                let e = block(nav().server_info()).unwrap_err().to_string();
                assert!(e.contains("HTTP 404"), "{e}");
            },
        );
    }

    #[test]
    fn error_bodies_are_truncated_and_scrubbed() {
        serve_with(
            |_, _| {
                Some((
                    500,
                    format!(
                        r#"{{"apiKey":"supersecretvalue123","pad":"{}"}}"#,
                        "x".repeat(2000)
                    ),
                ))
            },
            || {
                let e = block(nav().server_info()).unwrap_err().to_string();
                assert!(e.len() < 400, "{}", e.len());
                assert!(!e.contains("supersecretvalue123"), "{e}");
            },
        );
    }
}
