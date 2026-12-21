//! The public [`YtMusic`] client: one method per page / action.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use ytm_core::*;

use crate::client::{ClientKind, Config, Http};
use crate::error::ApiError;
use crate::nav::{arr, find_all};
use crate::parse::{self, common::*};
use crate::stream::StreamResolver;

/// True when the response says it was served to a signed-out user
/// (`responseContext.serviceTrackingParams[].params[]` has `logged_in = "0"`).
/// Missing data means "unknown", never "signed out".
fn served_signed_out(resp: &Value) -> bool {
    nav!(resp, "responseContext", "serviceTrackingParams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("params").and_then(Value::as_array))
        .flatten()
        .any(|p| {
            p.get("key").and_then(Value::as_str) == Some("logged_in")
                && p.get("value").and_then(Value::as_str) == Some("0")
        })
}

/// Called only after `require_auth`: a cookie was sent, so a signed-out
/// answer means it no longer works. Without this check the library would
/// simply come back empty.
fn check_session(resp: &Value) -> Result<(), ApiError> {
    if served_signed_out(resp) {
        log::warn!("cookie was sent but YouTube answered signed out: session expired");
        Err(ApiError::SessionExpired)
    } else {
        Ok(())
    }
}

/// Maximum number of continuation pages fetched for library lists.
const MAX_LIBRARY_PAGES: usize = 20;

/// Blocking YouTube Music client. `Send + Sync`; share it with `Arc`.
pub struct YtMusic {
    http: Http,
    streams: StreamResolver,
    auth_dir: Option<PathBuf>,
    auth_cancel: Arc<AtomicBool>,
}

impl YtMusic {
    /// Create a client. Fails only if a cookie is given that has no `SAPISID`.
    pub fn new(cfg: Config) -> Result<Self, ApiError> {
        let streams = StreamResolver::new(cfg.yt_dlp_path.clone());
        Ok(YtMusic {
            http: Http::new(cfg)?,
            streams,
            auth_dir: None,
            auth_cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Persist resolved stream urls in `path` between runs.
    pub fn with_stream_cache(mut self, path: PathBuf) -> Self {
        if let Some(dir) = path.parent() {
            crate::player::load_direct_state(dir);
        }
        self.streams = self.streams.with_disk_cache(path);
        self
    }

    /// Atomically persist rotated session cookies back to `path`.
    pub fn with_cookie_file(mut self, path: PathBuf) -> Self {
        self.http = self.http.with_cookie_file(path);
        self
    }

    /// Hand rotated session cookies to `sink` (at most every 30 s) instead
    /// of a plain file, e.g. to keep them in the OS credential store.
    pub fn with_cookie_sink(mut self, sink: crate::CookieSink) -> Self {
        self.http = self.http.with_cookie_sink(sink);
        self
    }

    /// Directory for temporary auth profiles / browser cookie jars.
    pub fn with_auth_dir(mut self, dir: PathBuf) -> Self {
        self.auth_dir = Some(dir);
        self
    }

    /// Cancel any in-progress interactive Google sign-in flow.
    pub fn cancel_sign_in(&self) {
        self.auth_cancel.store(true, Ordering::SeqCst);
    }

    /// Sign in with a raw cookie header (`None` signs out).
    pub fn set_cookie(&self, cookie: Option<&str>) -> Result<(), ApiError> {
        self.http.set_cookie(cookie)
    }

    /// Sign in from a cookie header or a local browser's cookies, then verify
    /// the session by loading the account. Returns the account and the cookie
    /// to persist.
    pub fn sign_in(
        &self,
        browser: Option<&str>,
        cookie: Option<&str>,
    ) -> Result<(Option<UserAccount>, String), ApiError> {
        let cookie = match (cookie.map(str::trim).filter(|c| !c.is_empty()), browser) {
            (Some(c), _) => c.to_string(),
            (None, Some(b)) => crate::auth::cookie_from_browser_in(
                b,
                self.http.cfg.yt_dlp_path.as_deref(),
                self.auth_dir.as_deref(),
            )?,
            (None, None) => {
                return Err(ApiError::InvalidArgument(
                    "no cookie or browser given".into(),
                ))
            }
        };
        self.http.set_cookie(Some(&cookie))?;
        match self.account() {
            Ok(Some(acc)) => {
                let clean = self.http.cookie_header().unwrap_or(cookie);
                Ok((Some(acc), clean))
            }
            Ok(None) => {
                let _ = self.http.set_cookie(None);
                Err(ApiError::Rejected("invalid or expired session".into()))
            }
            Err(e) => {
                let _ = self.http.set_cookie(None);
                Err(e)
            }
        }
    }

    /// Interactive one-click "Sign in with Google" using an isolated Chromium /
    /// Edge / Chrome window over CDP. Verifies the session before returning.
    pub fn sign_in_google(&self) -> Result<(UserAccount, String), ApiError> {
        self.auth_cancel.store(false, Ordering::SeqCst);
        let verified: Mutex<Option<UserAccount>> = Mutex::new(None);
        let cfg_template = self.http.cfg.clone();

        let header = crate::cdp::sign_in_google(
            self.auth_dir.as_deref(),
            &self.http.cfg.language,
            &self.auth_cancel,
            |candidate| {
                let mut cfg = cfg_template.clone();
                cfg.cookie = Some(candidate.to_string());
                let Ok(probe_http) = Http::new(cfg) else {
                    return false;
                };
                match probe_http.post("account/account_menu", json!({}), "") {
                    Ok(resp) => {
                        if let Some(acc) = parse::library::parse_account(&resp) {
                            if let Ok(mut g) = verified.lock() {
                                *g = Some(acc);
                            }
                            true
                        } else {
                            false
                        }
                    }
                    Err(e) => {
                        log::debug!("sign-in verification attempt failed: {e}");
                        false
                    }
                }
            },
        )?;

        self.http.set_cookie(Some(&header))?;
        let clean = self.http.cookie_header().unwrap_or(header);
        let acc = match verified.lock().ok().and_then(|mut g| g.take()) {
            Some(acc) => acc,
            None => match self.account() {
                Ok(Some(acc)) => acc,
                Ok(None) => {
                    let _ = self.http.set_cookie(None);
                    return Err(ApiError::Rejected("invalid or expired session".into()));
                }
                Err(e) => {
                    let _ = self.http.set_cookie(None);
                    return Err(e);
                }
            },
        };
        Ok((acc, clean))
    }

    /// True when a signed-in cookie was configured.
    pub fn is_authenticated(&self) -> bool {
        self.http.is_authenticated()
    }

    fn browse(&self, body: Value) -> Result<Value, ApiError> {
        self.http.post("browse", body, "")
    }

    // ------------------------------------------------------------ browsing

    /// Home feed; pass the previous page's `continuation` to load more shelves.
    pub fn home(&self, continuation: Option<&str>) -> Result<HomeFeed, ApiError> {
        let body = json!({"browseId": "FEmusic_home"});
        let resp = match continuation {
            Some(c) => self.http.post("browse", body, &continuation_query(c))?,
            None => self.browse(body)?,
        };
        let mut feed = parse::home::parse_home(&resp);
        // Signed-out FEmusic_home now often returns only mood chips plus
        // podcast/tastebuilder shelves; fall back to Explore so Home isn't empty.
        if continuation.is_none() && feed.shelves.is_empty() {
            if let Ok(shelves) = self.explore() {
                feed.shelves = shelves;
            }
        }
        Ok(feed)
    }

    /// Home feed filtered by a mood chip (`MoodChip::params`).
    pub fn home_chip(&self, params: &str) -> Result<HomeFeed, ApiError> {
        let resp = self.browse(json!({"browseId": "FEmusic_home", "params": params}))?;
        Ok(parse::home::parse_home(&resp))
    }

    /// Search. `SearchFilter::All` returns the mixed page with a top result.
    /// Pass the previous page's `continuation` to load more results.
    pub fn search(
        &self,
        query: &str,
        filter: SearchFilter,
        continuation: Option<&str>,
    ) -> Result<SearchResults, ApiError> {
        let mut body = json!({"query": query});
        if let Some(p) = parse::search::filter_params(filter) {
            body["params"] = json!(p);
        }
        let resp = match continuation {
            Some(c) => self.http.post("search", body, &continuation_query(c))?,
            None => self.http.post("search", body, "")?,
        };
        Ok(parse::search::parse_search(&resp))
    }

    /// Autocomplete suggestions for a partial query.
    pub fn search_suggestions(&self, query: &str) -> Result<Vec<String>, ApiError> {
        let resp = self
            .http
            .post("music/get_search_suggestions", json!({"input": query}), "")?;
        Ok(parse::search::parse_suggestions(&resp))
    }

    /// Album page (`MPREb_...`).
    pub fn album(&self, browse_id: &str) -> Result<Album, ApiError> {
        let resp = self.browse(json!({"browseId": browse_id}))?;
        parse::album::parse_album(browse_id, &resp)
            .ok_or_else(|| ApiError::Parse("album header not found".into()))
    }

    /// Artist page (`UC...`; an `MPLA` prefix is stripped).
    pub fn artist(&self, browse_id: &str) -> Result<Artist, ApiError> {
        let id = browse_id.strip_prefix("MPLA").unwrap_or(browse_id);
        let resp = self.browse(json!({"browseId": id}))?;
        parse::artist::parse_artist(id, &resp)
            .ok_or_else(|| ApiError::Parse("artist header not found".into()))
    }

    /// Playlist page (id with or without `VL`). With `continuation`, only the
    /// next batch of tracks (and the next token) is returned.
    pub fn playlist(&self, id: &str, continuation: Option<&str>) -> Result<Playlist, ApiError> {
        let id = playlist_id_from_browse(id);
        let resp = match continuation {
            Some(c) => self.browse(json!({"continuation": c}))?,
            None => self.browse(json!({"browseId": format!("VL{id}")}))?,
        };
        Ok(parse::playlist::parse_playlist(&id, &resp))
    }

    /// Up-next queue for a track and/or playlist; `radio` starts a radio station.
    pub fn watch_playlist(
        &self,
        video_id: Option<&str>,
        playlist_id: Option<&str>,
        radio: bool,
    ) -> Result<WatchPlaylist, ApiError> {
        if video_id.is_none() && playlist_id.is_none() {
            return Err(ApiError::InvalidArgument(
                "need a video id or a playlist id".into(),
            ));
        }
        let mut body = json!({
            "enablePersistentPlaylistPanel": true,
            "isAudioOnly": true,
            "tunerSettingValue": "AUTOMIX_SETTING_NORMAL",
        });
        let mut pid = playlist_id.map(playlist_id_from_browse);
        if let Some(v) = video_id {
            body["videoId"] = json!(v);
            if pid.is_none() {
                pid = Some(format!("RDAMVM{v}"));
            }
            if !radio {
                body["watchEndpointMusicSupportedConfigs"] = json!({"watchEndpointMusicConfig": {
                    "hasPersistentPlaylistPanel": true, "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}});
            }
        }
        if let Some(p) = pid {
            body["playlistId"] = json!(p);
        }
        if radio {
            body["params"] = json!("wAEB");
        }
        let resp = self.http.post("next", body, "")?;
        Ok(parse::watch::parse_watch(&resp))
    }

    /// Lyrics for a `MPLYt...` browse id (from [`WatchPlaylist::lyrics_browse_id`]).
    /// Time-synced lines are returned when YouTube has them.
    pub fn lyrics(&self, browse_id: &str) -> Result<Option<Lyrics>, ApiError> {
        let body = json!({"browseId": browse_id});
        match self
            .http
            .post_as(ClientKind::AndroidMusic, "browse", body.clone(), "")
        {
            Ok(resp) => {
                if let Some(l) =
                    parse::lyrics::parse_timed(&resp).or_else(|| parse::lyrics::parse_plain(&resp))
                {
                    return Ok(Some(l));
                }
            }
            Err(e) => log::debug!("timed lyrics unavailable: {e}"),
        }
        let resp = self.browse(body)?;
        Ok(parse::lyrics::parse_plain(&resp))
    }

    /// "Related" tab of a track (`MPTRt...` browse id).
    pub fn related(&self, browse_id: &str) -> Result<Vec<Shelf>, ApiError> {
        Ok(browse_shelves(
            &self.browse(json!({"browseId": browse_id}))?,
        ))
    }

    /// Top comments for a video / track via the main YouTube `WEB` `/next` endpoint.
    /// Returns an empty list gracefully if comments are disabled or unavailable.
    pub fn comments(&self, video_id: &str) -> Result<Vec<Comment>, ApiError> {
        let initial = self
            .http
            .post_as(ClientKind::Web, "next", json!({"videoId": video_id}), "")?;
        let Some(token) = extract_comments_token(&initial) else {
            return Ok(Vec::new());
        };
        let resp = self
            .http
            .post_as(ClientKind::Web, "next", json!({"continuation": token}), "")?;
        Ok(parse_comments(&resp))
    }

    /// Mood & genre categories, grouped by section title.
    pub fn mood_categories(&self) -> Result<Vec<(String, Vec<MoodChip>)>, ApiError> {
        // YouTube Music has removed this page for some sessions (HTTP 404);
        // treat that as "no categories" rather than an error.
        let resp = match self.browse(json!({"browseId": "FEmusic_moods_and_genres"})) {
            Err(ApiError::Status(404)) => return Ok(Vec::new()),
            r => r?,
        };
        Ok(parse::library::parse_mood_categories(&resp))
    }

    /// Playlists of a mood / genre category.
    pub fn mood_playlists(&self, params: &str) -> Result<Vec<Shelf>, ApiError> {
        let resp = self
            .browse(json!({"browseId": "FEmusic_moods_and_genres_category", "params": params}))?;
        Ok(browse_shelves(&resp))
    }

    /// Charts for a country code (`None` = global, "ZZ").
    pub fn charts(&self, country: Option<&str>) -> Result<Vec<Shelf>, ApiError> {
        let country = country.unwrap_or("ZZ");
        let resp = self.browse(
            json!({"browseId": "FEmusic_charts", "formData": {"selectedValues": [country]}}),
        )?;
        Ok(browse_shelves(&resp))
    }

    /// New albums & singles and new music videos.
    pub fn new_releases(&self) -> Result<Vec<Shelf>, ApiError> {
        Ok(browse_shelves(
            &self.browse(json!({"browseId": "FEmusic_new_releases"}))?,
        ))
    }

    /// The "Explore" page.
    pub fn explore(&self) -> Result<Vec<Shelf>, ApiError> {
        Ok(browse_shelves(
            &self.browse(json!({"browseId": "FEmusic_explore"}))?,
        ))
    }

    // ------------------------------------------------------------ signed-in

    /// Signed-in account name and avatar.
    pub fn account(&self) -> Result<Option<UserAccount>, ApiError> {
        self.http.require_auth()?;
        let resp = self.http.post("account/account_menu", json!({}), "")?;
        check_session(&resp)?;
        Ok(parse::library::parse_account(&resp))
    }

    /// Browse a library page and follow its continuations.
    fn library_all(&self, browse_id: &str) -> Result<Vec<ShelfItem>, ApiError> {
        self.http.require_auth()?;
        let body = json!({"browseId": browse_id});
        let resp = self.browse(body.clone())?;
        check_session(&resp)?;
        let mut items = parse::library::library_items(&resp);
        let mut token = first_continuation(&resp);
        let mut pages = 1;
        while let Some(t) = token.take() {
            if pages >= MAX_LIBRARY_PAGES {
                break;
            }
            pages += 1;
            let resp = self
                .http
                .post("browse", body.clone(), &continuation_query(&t))?;
            let more = parse::library::library_continuation_items(&resp);
            if more.is_empty() {
                break;
            }
            items.extend(more);
            token = nav!(&resp, "continuationContents")
                .and_then(|c| c.as_object())
                .and_then(|o| o.values().find_map(next_continuation));
        }
        Ok(items)
    }

    /// Playlists saved in / created by the signed-in user.
    pub fn library_playlists(&self) -> Result<Vec<PlaylistSummary>, ApiError> {
        Ok(parse::library::playlists(
            self.library_all("FEmusic_liked_playlists")?,
        ))
    }

    /// Songs in the library.
    pub fn library_songs(&self) -> Result<Vec<Track>, ApiError> {
        Ok(parse::library::tracks(
            self.library_all("FEmusic_liked_videos")?,
        ))
    }

    /// Albums in the library.
    pub fn library_albums(&self) -> Result<Vec<AlbumSummary>, ApiError> {
        Ok(parse::library::albums(
            self.library_all("FEmusic_liked_albums")?,
        ))
    }

    /// Artists of songs in the library.
    pub fn library_artists(&self) -> Result<Vec<ArtistSummary>, ApiError> {
        Ok(parse::library::artists(
            self.library_all("FEmusic_library_corpus_track_artists")?,
        ))
    }

    /// The "Liked music" playlist (`LM`); load more with [`YtMusic::playlist`]`("LM", token)`.
    pub fn liked_songs(&self) -> Result<Playlist, ApiError> {
        self.http.require_auth()?;
        self.playlist("LM", None)
    }

    /// Recently played tracks.
    pub fn history(&self) -> Result<Vec<Track>, ApiError> {
        self.http.require_auth()?;
        let resp = self.browse(json!({"browseId": "FEmusic_history"}))?;
        check_session(&resp)?;
        Ok(parse::library::tracks(parse::library::library_items(&resp)))
    }

    /// Like / dislike / clear rating of a track.
    pub fn rate(&self, video_id: &str, status: LikeStatus) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let ep = match status {
            LikeStatus::Like => "like/like",
            LikeStatus::Dislike => "like/dislike",
            LikeStatus::Indifferent => "like/removelike",
        };
        self.http
            .post(ep, json!({"target": {"videoId": video_id}}), "")?;
        Ok(())
    }

    /// Create a playlist with the given privacy, optionally with initial tracks. Returns its id.
    pub fn create_playlist(
        &self,
        title: &str,
        description: &str,
        video_ids: &[String],
        privacy: PlaylistPrivacy,
    ) -> Result<String, ApiError> {
        self.http.require_auth()?;
        if title.contains(['<', '>']) {
            return Err(ApiError::InvalidArgument(
                "title must not contain < or >".into(),
            ));
        }
        let mut body = json!({
            "title": title,
            "description": description,
            "privacyStatus": privacy.as_api_str(),
        });
        if !video_ids.is_empty() {
            body["videoIds"] = json!(video_ids);
        }
        let resp = self.http.post("playlist/create", body, "")?;
        nav_str!(&resp, "playlistId").ok_or_else(|| ApiError::Rejected(status_of(&resp)))
    }

    /// Append tracks to a playlist.
    pub fn add_to_playlist(&self, playlist_id: &str, video_ids: &[String]) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let actions: Vec<Value> = video_ids
            .iter()
            .map(|v| json!({"action": "ACTION_ADD_VIDEO", "addedVideoId": v}))
            .collect();
        self.edit_playlist(playlist_id, actions)
    }

    /// Remove tracks (they need `set_video_id`, i.e. come from the playlist itself).
    pub fn remove_from_playlist(
        &self,
        playlist_id: &str,
        tracks: &[Track],
    ) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let actions: Vec<Value> = tracks
            .iter()
            .filter_map(|t| {
                let s = t.set_video_id.as_ref()?;
                Some(json!({"action": "ACTION_REMOVE_VIDEO", "setVideoId": s, "removedVideoId": t.video_id}))
            })
            .collect();
        if actions.is_empty() {
            return Err(ApiError::InvalidArgument(
                "tracks have no set_video_id (not from an owned playlist)".into(),
            ));
        }
        self.edit_playlist(playlist_id, actions)
    }

    fn edit_playlist(&self, playlist_id: &str, actions: Vec<Value>) -> Result<(), ApiError> {
        if actions.is_empty() {
            return Ok(());
        }
        let body = json!({"playlistId": playlist_id_from_browse(playlist_id), "actions": actions});
        let resp = self.http.post("browse/edit_playlist", body, "")?;
        check_status(&resp)
    }

    /// Delete an owned playlist.
    pub fn delete_playlist(&self, playlist_id: &str) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let resp = self.http.post(
            "playlist/delete",
            json!({"playlistId": playlist_id_from_browse(playlist_id)}),
            "",
        )?;
        check_status(&resp)
    }

    /// Rename an owned playlist.
    pub fn rename_playlist(&self, playlist_id: &str, title: &str) -> Result<(), ApiError> {
        self.http.require_auth()?;
        if title.trim().is_empty() || title.contains(['<', '>']) {
            return Err(ApiError::InvalidArgument(
                "title must be non-empty and must not contain < or >".into(),
            ));
        }
        self.edit_playlist(
            playlist_id,
            vec![json!({"action": "ACTION_SET_PLAYLIST_NAME", "playlistName": title})],
        )
    }

    /// Save (like) or remove a playlist or album (by its audio playlist id) in the user's library.
    pub fn save_playlist(&self, playlist_id: &str, save: bool) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let ep = if save {
            "like/like"
        } else {
            "like/removelike"
        };
        self.http.post(
            ep,
            json!({"target": {"playlistId": playlist_id_from_browse(playlist_id)}}),
            "",
        )?;
        Ok(())
    }

    /// Subscribe to (or unsubscribe from) an artist channel.
    pub fn subscribe(&self, channel_id: &str, subscribe: bool) -> Result<(), ApiError> {
        self.http.require_auth()?;
        let ep = if subscribe {
            "subscription/subscribe"
        } else {
            "subscription/unsubscribe"
        };
        self.http
            .post(ep, json!({"channelIds": [channel_id]}), "")?;
        Ok(())
    }

    // ------------------------------------------------------------ playback

    /// Set the preferred audio stream quality and clear cached stream urls.
    pub fn set_quality(&self, q: StreamQuality) {
        if crate::player::current_quality() == q {
            return;
        }
        crate::player::set_quality(q);
        self.streams.clear_cache();
    }

    /// Pre-warm a persistent Python `yt_dlp` worker so the first track starts faster.
    pub fn prewarm_streams(&self) {
        self.streams.prewarm();
    }

    /// Stop warm `yt_dlp` workers that sat idle for a while to free memory;
    /// they are started again on demand. Call it periodically.
    pub fn reap_idle_streams(&self) -> usize {
        self.streams.reap_idle()
    }

    /// Resolve a playable audio url via direct InnerTube `/player` or `yt-dlp`
    /// (cached until shortly before it expires).
    pub fn stream(&self, video_id: &str) -> Result<StreamInfo, ApiError> {
        let lane = crate::stream::Lane::Background;
        let direct = |id: &str| crate::player::resolve_direct(&self.http, id, lane);
        self.streams.resolve(video_id, Some(&direct), lane)
    }

    /// Like [`YtMusic::stream`] for the track the user just asked to play: uses
    /// the warm `yt_dlp` worker reserved for interactive requests.
    pub fn stream_now(&self, video_id: &str) -> Result<StreamInfo, ApiError> {
        let lane = crate::stream::Lane::Urgent;
        let direct = |id: &str| crate::player::resolve_direct(&self.http, id, lane);
        self.streams.resolve(video_id, Some(&direct), lane)
    }

    /// Evict any cached stream url for `video_id` and resolve a fresh, verified one.
    pub fn stream_fresh(&self, video_id: &str) -> Result<StreamInfo, ApiError> {
        self.streams.resolve_fresh(&self.http, video_id)
    }

    /// Resolve the highest quality audio format available for `video_id`
    /// (Premium 256 kbps AAC `itag 141` when the account gets it, else 128 kbps
    /// `itag 140`), independent of the playback quality setting. Used for
    /// offline downloads.
    pub fn stream_for_download(&self, video_id: &str) -> Result<StreamInfo, ApiError> {
        let direct = |id: &str| crate::player::resolve_direct_best(&self.http, id);
        let cookie = self.http.cookie_header();
        let info = self.streams.resolve_best(video_id, &direct, cookie.as_deref())?;
        log::info!(
            "download {video_id}: itag={} {}kbps (signed in: {})",
            crate::stream::url_itag(&info.url).unwrap_or("?"),
            (info.bitrate + 500) / 1000,
            cookie.as_deref().is_some_and(|c| !c.trim().is_empty()),
        );
        Ok(info)
    }

    /// Evict any cached stream url for `video_id` and resolve a fresh, verified one.
    pub fn stream_refresh(&self, video_id: &str) -> Result<StreamInfo, ApiError> {
        self.stream_fresh(video_id)
    }

    // ------------------------------------------------------------ dispatch

    /// Run any core [`Request`]; errors become [`Response::Error`].
    pub fn handle(&self, req: Request) -> Response {
        self.try_handle(req).unwrap_or_else(|e| Response::Error {
            message: e.to_string(),
        })
    }

    fn try_handle(&self, req: Request) -> Result<Response, ApiError> {
        use Request as Q;
        use Response as R;
        let done = |_: ()| R::Done { created_id: None };
        Ok(match req {
            Q::SignIn { browser, cookie } => {
                let (account, cookie) = self.sign_in(browser.as_deref(), cookie.as_deref())?;
                R::SignedIn { account, cookie }
            }
            Q::SignInGoogle => {
                let (account, cookie) = self.sign_in_google()?;
                R::SignedIn {
                    account: Some(account),
                    cookie,
                }
            }
            Q::CancelSignIn => {
                self.cancel_sign_in();
                R::Done { created_id: None }
            }
            Q::SignOut => {
                self.set_cookie(None)?;
                R::Done { created_id: None }
            }
            Q::Home { continuation } => R::Home(self.home(continuation.as_deref())?),
            Q::HomeChip { params } => R::Home(self.home_chip(&params)?),
            Q::Search {
                query,
                filter,
                continuation,
            } => R::Search(self.search(&query, filter, continuation.as_deref())?),
            Q::SearchSuggestions { query } => {
                R::SearchSuggestions(self.search_suggestions(&query)?)
            }
            Q::Album { browse_id } => R::Album(self.album(&browse_id)?),
            Q::Artist { browse_id } => R::Artist(self.artist(&browse_id)?),
            Q::Playlist { id, continuation } => {
                R::Playlist(self.playlist(&id, continuation.as_deref())?)
            }
            Q::WatchPlaylist {
                video_id,
                playlist_id,
                radio,
            } => R::WatchPlaylist(self.watch_playlist(
                video_id.as_deref(),
                playlist_id.as_deref(),
                radio,
            )?),
            Q::Lyrics { browse_id } => R::Lyrics(self.lyrics(&browse_id)?),
            Q::Related { browse_id } => R::Related(self.related(&browse_id)?),
            Q::Comments { video_id } => R::Comments(self.comments(&video_id)?),
            Q::MoodCategories => R::MoodCategories(self.mood_categories()?),
            Q::MoodPlaylists { params } => R::Shelves(self.mood_playlists(&params)?),
            Q::Charts { country } => R::Shelves(self.charts(country.as_deref())?),
            Q::NewReleases => R::Shelves(self.new_releases()?),
            Q::Explore => R::Shelves(self.explore()?),
            Q::Account => R::Account(self.account()?),
            Q::LibraryPlaylists => R::Playlists(self.library_playlists()?),
            Q::LibrarySongs => R::Tracks(self.library_songs()?),
            Q::LibraryAlbums => R::Albums(self.library_albums()?),
            Q::LibraryArtists => R::Artists(self.library_artists()?),
            Q::LikedSongs => R::Playlist(self.liked_songs()?),
            Q::History => R::Tracks(self.history()?),
            Q::Rate { video_id, status } => done(self.rate(&video_id, status)?),
            Q::CreatePlaylist {
                title,
                description,
                video_ids,
                privacy,
            } => R::Done {
                created_id: Some(self.create_playlist(&title, &description, &video_ids, privacy)?),
            },
            Q::AddToPlaylist {
                playlist_id,
                video_ids,
            } => done(self.add_to_playlist(&playlist_id, &video_ids)?),
            Q::RemoveFromPlaylist {
                playlist_id,
                tracks,
            } => done(self.remove_from_playlist(&playlist_id, &tracks)?),
            Q::DeletePlaylist { playlist_id } => done(self.delete_playlist(&playlist_id)?),
            Q::RenamePlaylist { playlist_id, title } => {
                done(self.rename_playlist(&playlist_id, &title)?)
            }
            Q::SavePlaylist { playlist_id, save } => done(self.save_playlist(&playlist_id, save)?),
            Q::Subscribe {
                channel_id,
                subscribe,
            } => done(self.subscribe(&channel_id, subscribe)?),
            Q::Stream { video_id } => {
                let info = self.stream(&video_id)?;
                R::Stream { video_id, info }
            }
            Q::StreamNow { video_id } => {
                let info = self.stream_now(&video_id)?;
                R::Stream { video_id, info }
            }
            Q::StreamRefresh { video_id } => {
                let info = self.stream_fresh(&video_id)?;
                R::Stream { video_id, info }
            }
            Q::DownloadStream { video_id } => {
                let info = self.stream_for_download(&video_id)?;
                R::Stream { video_id, info }
            }
            Q::SetQuality(q) => {
                self.set_quality(q);
                R::Done { created_id: None }
            }
            Q::ClearStreamCache => {
                self.streams.clear_cache();
                crate::player::reset_direct_state();
                R::Done { created_id: None }
            }
        })
    }
}

/// Extract the comments continuation token from a main YouTube `WEB` `/next` response.
pub(crate) fn extract_comments_token(resp: &Value) -> Option<String> {
    for panel in arr(resp.get("engagementPanels")) {
        let Some(renderer) = panel.get("engagementPanelSectionListRenderer") else {
            continue;
        };
        let is_comments_panel = nav_str!(renderer, "panelIdentifier").as_deref()
            == Some("engagement-panel-comments-section")
            || nav_str!(renderer, "targetId").as_deref() == Some("comments-section");

        let sections = arr(nav!(renderer, "content", "sectionListRenderer", "contents"));
        for sec in sections {
            let Some(item_sec) = sec.get("itemSectionRenderer") else {
                continue;
            };
            let is_comments_sec = is_comments_panel
                || nav_str!(item_sec, "targetId").as_deref() == Some("comments-section");
            if !is_comments_sec {
                continue;
            }
            for item in arr(item_sec.get("contents")) {
                if let Some(tok) = nav_str!(
                    item,
                    "continuationItemRenderer",
                    "continuationEndpoint",
                    "continuationCommand",
                    "token"
                ) {
                    if !tok.is_empty() {
                        return Some(tok);
                    }
                }
            }
        }
    }
    None
}

/// Extract up to 25 comments from a YouTube `WEB` `/next` continuation response.
/// Supports both modern 2025/2026 `commentEntityPayload` mutations and legacy
/// `commentRenderer` items as fallback.
pub(crate) fn parse_comments(resp: &Value) -> Vec<Comment> {
    const MAX_COMMENTS: usize = 25;
    let mut out = Vec::new();

    // 1. Modern entityBatchUpdate mutations -> payload.commentEntityPayload
    for m in arr(nav!(resp, "frameworkUpdates", "entityBatchUpdate", "mutations")) {
        let Some(p) = nav!(m, "payload", "commentEntityPayload") else {
            continue;
        };
        let text = nav_str!(p, "properties", "content", "content")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let author = nav_str!(p, "author", "displayName")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let likes = nav_str!(p, "toolbar", "likeCountNotliked")
            .or_else(|| nav_str!(p, "toolbar", "likeCountLiked"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let published = nav_str!(p, "properties", "publishedTime")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        out.push(Comment {
            author,
            text,
            likes,
            published,
        });
        if out.len() >= MAX_COMMENTS {
            return out;
        }
    }

    if !out.is_empty() {
        return out;
    }

    // 2. Legacy commentRenderer fallback
    let mut renderers = Vec::new();
    find_all(resp, "commentRenderer", &mut renderers);
    for r in renderers {
        let text = crate::nav::text(r.get("contentText"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let author = crate::nav::text(r.get("authorText"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let likes = crate::nav::text(r.get("voteCount"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let published = crate::nav::text(r.get("publishedTimeText"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        out.push(Comment {
            author,
            text,
            likes,
            published,
        });
        if out.len() >= MAX_COMMENTS {
            break;
        }
    }
    out
}

/// First old-style continuation token of any grid / shelf in a response.
fn first_continuation(resp: &Value) -> Option<String> {
    let root = resp.get("contents")?;
    ["gridRenderer", "musicShelfRenderer"].iter().find_map(|k| {
        let mut found = Vec::new();
        find_all(root, k, &mut found);
        found.into_iter().find_map(|r| {
            next_continuation(r)
                .or_else(|| item_continuation(arr(r.get("contents").or_else(|| r.get("items")))))
        })
    })
}

fn status_of(resp: &Value) -> String {
    nav_str!(resp, "status").unwrap_or_else(|| "unexpected response".into())
}

fn check_status(resp: &Value) -> Result<(), ApiError> {
    match resp.get("status").and_then(Value::as_str) {
        Some(s) if !s.contains("SUCCEEDED") => Err(ApiError::Rejected(s.to_string())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_signed_out_answers_only_when_explicit() {
        let out = json!({"responseContext": {"serviceTrackingParams": [
            {"service": "CSI", "params": [{"key": "c", "value": "WEB_REMIX"}]},
            {"service": "GFEEDBACK", "params": [{"key": "logged_in", "value": "0"}]}
        ]}});
        let ok = json!({"responseContext": {"serviceTrackingParams": [
            {"service": "GFEEDBACK", "params": [{"key": "logged_in", "value": "1"}]}
        ]}});
        assert!(matches!(check_session(&out), Err(ApiError::SessionExpired)));
        assert!(check_session(&ok).is_ok());
        assert!(check_session(&json!({})).is_ok());
        assert!(check_session(&json!({"responseContext": {}})).is_ok());
    }

    #[test]
    fn auth_methods_need_cookie() {
        let yt = YtMusic::new(Config::default()).unwrap();
        assert!(!yt.is_authenticated());
        assert!(matches!(yt.account(), Err(ApiError::NotAuthenticated)));
        assert!(matches!(
            yt.library_songs(),
            Err(ApiError::NotAuthenticated)
        ));
        assert!(matches!(
            yt.rate("x", LikeStatus::Like),
            Err(ApiError::NotAuthenticated)
        ));
        assert!(matches!(
            yt.rename_playlist("VLPL123", "New Name"),
            Err(ApiError::NotAuthenticated)
        ));
        assert!(matches!(
            yt.save_playlist("VLPL123", true),
            Err(ApiError::NotAuthenticated)
        ));
        assert_eq!(
            yt.handle(Request::SetQuality(StreamQuality::High)),
            Response::Done { created_id: None }
        );
        match yt.handle(Request::LikedSongs) {
            Response::Error { message } => assert!(message.contains("sign")),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            yt.watch_playlist(None, None, false),
            Err(ApiError::InvalidArgument(_))
        ));
    }

    #[test]
    fn edit_status() {
        assert!(check_status(&json!({"status": "STATUS_SUCCEEDED"})).is_ok());
        assert!(check_status(&json!({})).is_ok());
        assert!(matches!(
            check_status(&json!({"status": "STATUS_FAILED"})),
            Err(ApiError::Rejected(_))
        ));
    }

    #[test]
    fn parses_modern_and_legacy_comments_and_token() {
        let initial = json!({
            "engagementPanels": [
                {
                    "engagementPanelSectionListRenderer": {
                        "panelIdentifier": "engagement-panel-comments-section",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "itemSectionRenderer": {
                                            "targetId": "comments-section",
                                            "contents": [
                                                {
                                                    "continuationItemRenderer": {
                                                        "continuationEndpoint": {
                                                            "continuationCommand": {
                                                                "token": "Eg0SC2FiY2RlZmdoaWpr"
                                                            }
                                                        }
                                                    }
                                                }
                                            ]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        });
        assert_eq!(
            extract_comments_token(&initial).as_deref(),
            Some("Eg0SC2FiY2RlZmdoaWpr")
        );
        assert_eq!(extract_comments_token(&json!({})), None);

        let modern = json!({
            "frameworkUpdates": {
                "entityBatchUpdate": {
                    "mutations": [
                        {
                            "payload": {
                                "commentEntityPayload": {
                                    "properties": {
                                        "content": { "content": "Gece yürüyüşünde harika gidiyor!" },
                                        "publishedTime": "2 ay önce"
                                    },
                                    "author": { "displayName": "@deniz_k" },
                                    "toolbar": { "likeCountNotliked": "1,4 B" }
                                }
                            }
                        },
                        {
                            "payload": {
                                "commentEntityPayload": {
                                    "properties": {
                                        "content": { "content": "   " },
                                        "publishedTime": "1 gün önce"
                                    },
                                    "author": { "displayName": "@bos" }
                                }
                            }
                        }
                    ]
                }
            }
        });
        let comments = parse_comments(&modern);
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].author, "@deniz_k");
        assert_eq!(comments[0].text, "Gece yürüyüşünde harika gidiyor!");
        assert_eq!(comments[0].likes, "1,4 B");
        assert_eq!(comments[0].published, "2 ay önce");

        let legacy = json!({
            "onResponseReceivedEndpoints": [{
                "reloadContinuationItemsCommand": {
                    "continuationItems": [{
                        "commentThreadRenderer": {
                            "comment": {
                                "commentRenderer": {
                                    "authorText": { "simpleText": "Mert" },
                                    "contentText": { "runs": [{"text": "Klasik "}, {"text": "parça"}] },
                                    "voteCount": { "simpleText": "42" },
                                    "publishedTimeText": { "runs": [{"text": "1 yıl önce"}] }
                                }
                            }
                        }
                    }]
                }
            }]
        });
        let legacy_comments = parse_comments(&legacy);
        assert_eq!(legacy_comments.len(), 1);
        assert_eq!(legacy_comments[0].author, "Mert");
        assert_eq!(legacy_comments[0].text, "Klasik parça");
        assert_eq!(legacy_comments[0].likes, "42");
        assert_eq!(legacy_comments[0].published, "1 yıl önce");
    }

    #[test]
    fn is_send_sync() {
        fn assert_ss<T: Send + Sync>() {}
        assert_ss::<YtMusic>();
    }
}
