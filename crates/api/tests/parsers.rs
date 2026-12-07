//! Parser tests against fixtures in `tests/fixtures`.
//!
//! The fixtures are handcrafted to follow the shapes of real InnerTube
//! (WEB_REMIX, hl=tr) responses; see the report / README of the crate.

use serde_json::Value;
use ytm_api::parse::*;
use ytm_core::*;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

#[test]
fn home_feed() {
    let h = home::parse_home(&fixture("home.json"));
    assert_eq!(h.chips.len(), 2, "chip without params is skipped");
    assert_eq!(h.chips[0].title, "Enerji");
    assert_eq!(
        h.continuation.as_deref(),
        Some("4qmFsgKbARIMRkVtdXNpY19ob21l")
    );
    let titles: Vec<&str> = h.shelves.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Hızlı seçimler",
            "Önerilen albümler",
            "Mixed for you",
            "Benzer sanatçılar"
        ]
    );

    let quick = &h.shelves[0];
    assert_eq!(
        quick.subtitle.as_deref(),
        Some("BU ŞARKIYLA RADYO BAŞLATIN")
    );
    assert_eq!(quick.items.len(), 2, "broken row is skipped");
    let ShelfItem::Track(t) = &quick.items[0] else {
        panic!()
    };
    assert_eq!(t.video_id, "vidQP0000001");
    assert_eq!(t.artists[0].id.as_deref(), Some("UCezhel"));
    assert_eq!(
        t.album.as_ref().unwrap().id.as_deref(),
        Some("MPREb_muptezhel")
    );
    assert!(t.explicit && !t.is_video);
    assert_eq!(t.thumbnails.len(), 4);
    let ShelfItem::Track(t2) = &quick.items[1] else {
        panic!()
    };
    assert_eq!(t2.artist_line(), "Ceza, Dj Mic");

    let ShelfItem::Album(a) = &h.shelves[1].items[1] else {
        panic!()
    };
    assert_eq!(
        (a.kind, a.year.as_deref()),
        (AlbumKind::Single, Some("2021"))
    );
    assert_eq!(a.artists[0].name, "Ezhel");

    let mixed = &h.shelves[2];
    assert_eq!(
        mixed.more_browse_id.as_deref(),
        Some("FEmusic_mixed_for_you")
    );
    let ShelfItem::Playlist(mix) = &mixed.items[0] else {
        panic!()
    };
    assert_eq!(mix.id, "RDTMAK5uy_mix1");
    let ShelfItem::Playlist(pl) = &mixed.items[1] else {
        panic!()
    };
    assert_eq!(pl.id, "PLchill");
    let ShelfItem::Track(v) = &mixed.items[2] else {
        panic!()
    };
    assert!(v.is_video);
    assert_eq!(v.artists.len(), 1, "type label 'Şarkı' is not an artist");

    let ShelfItem::Artist(ar) = &h.shelves[3].items[0] else {
        panic!()
    };
    assert_eq!(
        (ar.browse_id.as_str(), ar.subscribers.as_deref()),
        ("UCceza", Some("1,2 Mn abone"))
    );
}

#[test]
fn home_continuation() {
    let h = home::parse_home(&fixture("home_continuation.json"));
    assert!(h.chips.is_empty());
    assert_eq!(h.shelves.len(), 1);
    assert_eq!(h.continuation.as_deref(), Some("NEXT_HOME_2"));
}

#[test]
fn search_all() {
    let r = search::parse_search(&fixture("search_all.json"));
    let Some(ShelfItem::Artist(top)) = &r.top_result else {
        panic!("{:?}", r.top_result)
    };
    assert_eq!(top.browse_id, "UCSJ4gkVC6NrvII8umztf0Ow");
    assert_eq!(top.subscribers.as_deref(), Some("2,1 Mn abone"));

    assert_eq!(r.songs.len(), 3, "card song + 2 shelf songs");
    let s = &r.songs[1];
    assert_eq!(s.video_id, "vidLOFI00002");
    assert_eq!(s.artists.len(), 2);
    assert_eq!(s.album.as_ref().unwrap().name, "Beats");
    assert_eq!(s.duration_secs, Some(165));
    assert!(s.explicit);
    assert_eq!(r.songs[2].artists[0].name, "Bilinmeyen");
    assert_eq!(r.songs[2].duration_secs, Some(3723));

    assert_eq!(r.videos.len(), 1);
    assert_eq!(r.videos[0].duration_secs, Some(3600));
    assert_eq!(r.albums.len(), 1);
    assert_eq!(r.albums[0].kind, AlbumKind::Ep);
    assert_eq!(r.albums[0].year.as_deref(), Some("2020"));
    assert_eq!(r.artists[0].subscribers.as_deref(), Some("52 B abone"));
    assert_eq!(r.playlists[0].id, "PLlofi1");
    assert!(r.playlists[0]
        .subtitle
        .as_deref()
        .unwrap()
        .contains("Lofi Girl"));
}

#[test]
fn search_filtered_and_continuation() {
    let r = search::parse_search(&fixture("search_songs.json"));
    assert_eq!(r.songs.len(), 3);
    assert_eq!(r.songs[0].duration_secs, Some(181));
    assert_eq!(
        r.songs[0].album.as_ref().unwrap().id.as_deref(),
        Some("MPREb_alb")
    );
    assert!(r.continuation.is_some());
    assert!(r.top_result.is_none());

    let c = search::parse_search(&fixture("search_continuation.json"));
    assert_eq!(c.songs.len(), 1);
    assert_eq!(c.continuation.as_deref(), Some("MORE2"));
}

#[test]
fn search_params() {
    assert_eq!(search::filter_params(SearchFilter::All), None);
    assert_eq!(
        search::filter_params(SearchFilter::Songs),
        Some("EgWKAQIIAWoMEA4QChADEAQQCRAF")
    );
    assert!(search::filter_params(SearchFilter::CommunityPlaylists)
        .unwrap()
        .starts_with("EgeKAQQoAEA"));
}

#[test]
fn suggestions() {
    let s = search::parse_suggestions(&fixture("suggestions.json"));
    assert_eq!(s, ["lo-fi", "lofi hip hop", "lofi girl"]);
}

#[test]
fn album_2024_layout() {
    let a = album::parse_album("MPREb_album1", &fixture("album.json")).unwrap();
    assert_eq!(a.title, "Müptezhel");
    assert_eq!(a.audio_playlist_id.as_deref(), Some("OLAK5uy_album1"));
    assert_eq!(a.artists[0].id.as_deref(), Some("UCezhel"));
    assert_eq!(a.year.as_deref(), Some("2017"));
    assert_eq!(a.kind, AlbumKind::Album);
    assert_eq!(a.track_count, Some(12));
    assert_eq!(a.duration_text.as_deref(), Some("41 dakika"));
    assert!(a.description.unwrap().contains("ilk stüdyo"));
    assert_eq!(a.thumbnails.len(), 3);
    assert_eq!(a.tracks.len(), 2, "unavailable track skipped");
    let t = &a.tracks[0];
    assert_eq!(
        (t.video_id.as_str(), t.duration_secs),
        ("vidALB000001", Some(191))
    );
    assert_eq!(t.artists[0].name, "Ezhel", "album artist filled in");
    assert_eq!(
        t.album.as_ref().unwrap().id.as_deref(),
        Some("MPREb_album1")
    );
    assert_eq!(t.thumbnails, a.thumbnails);
    assert_eq!(a.tracks[1].artists.len(), 2);
}

#[test]
fn album_legacy_layout() {
    let a = album::parse_album("MPREb_legacy", &fixture("album_legacy.json")).unwrap();
    assert_eq!(a.title, "Legacy Album");
    assert_eq!(a.kind, AlbumKind::Ep);
    assert_eq!(a.artists[0].name, "Old Artist");
    assert_eq!(a.year.as_deref(), Some("2015"));
    assert_eq!(a.track_count, Some(4));
    assert_eq!(a.audio_playlist_id.as_deref(), Some("OLAK5uy_legacy"));
    assert_eq!(a.tracks.len(), 1);
    assert_eq!(a.thumbnails.len(), 2);
}

#[test]
fn artist_page() {
    let a = artist::parse_artist("UCezhel", &fixture("artist.json")).unwrap();
    assert_eq!(a.name, "Ezhel");
    assert_eq!(a.subscribers.as_deref(), Some("3,1 Mn"));
    assert!(!a.subscribed);
    assert_eq!(a.shuffle_playlist_id.as_deref(), Some("RDAOezhel_shuffle"));
    assert_eq!(a.radio_playlist_id.as_deref(), Some("RDEMezhel_radio"));
    assert_eq!(a.description.as_deref(), Some("Ezhel, Türk rapçi."));
    assert_eq!(a.top_songs.len(), 2);
    assert_eq!(a.top_songs[1].album.as_ref().unwrap().name, "Felaket");
    assert!(a.top_songs[1].explicit);
    assert_eq!(a.albums.len(), 2);
    assert_eq!(a.albums[0].year.as_deref(), Some("2017"));
    assert_eq!(a.singles.len(), 1);
    assert_eq!(a.singles[0].kind, AlbumKind::Single);
    assert_eq!(a.videos.len(), 1);
    assert!(a.videos[0].is_video);
    assert_eq!(a.related.len(), 2);
}

#[test]
fn playlist_page_and_continuation() {
    let p = playlist::parse_playlist("VLPLtest", &fixture("playlist.json"));
    assert_eq!(p.id, "PLtest");
    assert_eq!(p.title, "Chill Türkçe");
    assert_eq!(p.author.as_deref(), Some("Mert"));
    assert_eq!(p.description.as_deref(), Some("Rahat parçalar"));
    assert_eq!(p.track_count, Some(120));
    assert_eq!(p.duration_text.as_deref(), Some("6+ saat"));
    assert!(!p.owned);
    assert_eq!(p.tracks.len(), 2);
    assert_eq!(p.tracks[0].set_video_id.as_deref(), Some("SETVID1"));
    assert_eq!(p.tracks[0].album.as_ref().unwrap().name, "Alb A");
    assert_eq!(p.tracks[1].artists.len(), 2);
    assert_eq!(p.tracks[1].duration_secs, Some(242));
    assert_eq!(p.continuation.as_deref(), Some("4qmFsgJhEhpWTFBM"));

    let c = playlist::parse_playlist("PLtest", &fixture("playlist_continuation.json"));
    assert_eq!(c.tracks.len(), 1);
    assert_eq!(c.tracks[0].set_video_id.as_deref(), Some("SETVID3"));
    assert!(c.continuation.is_none());

    let o = playlist::parse_playlist("PLmine", &fixture("playlist_owned.json"));
    assert!(o.owned);
    assert_eq!(o.title, "Chill Türkçe");
    assert_eq!(o.tracks.len(), 1);
}

#[test]
fn watch_playlist() {
    let w = watch::parse_watch(&fixture("next.json"));
    assert_eq!(w.tracks.len(), 2, "unplayable and automix entries skipped");
    assert_eq!(w.playlist_id.as_deref(), Some("RDAMVMvidW00000001"));
    assert_eq!(w.lyrics_browse_id.as_deref(), Some("MPLYt_lyrics1"));
    assert_eq!(w.related_browse_id.as_deref(), Some("MPTRt_related1"));
    assert_eq!(w.continuation.as_deref(), Some("CBQSRxILdmlkVzAwMDAwMDE"));
    let t = &w.tracks[0];
    assert_eq!(t.duration_secs, Some(201));
    assert_eq!(t.album.as_ref().unwrap().name, "Müptezhel");
    assert_eq!(t.like_status, LikeStatus::Like);
    assert_eq!(t.thumbnails.len(), 4);
    let t2 = &w.tracks[1];
    assert_eq!(
        t2.video_id, "vidW00000002",
        "wrapper uses the primary (audio) renderer"
    );
    assert_eq!(t2.like_status, LikeStatus::Indifferent);
    assert!(t2.album.is_none());
}

#[test]
fn lyrics_plain_and_timed() {
    let l = lyrics::parse_plain(&fixture("lyrics.json")).unwrap();
    assert_eq!(l.text.lines().count(), 3);
    assert_eq!(l.source.as_deref(), Some("Kaynak: LyricFind"));
    assert!(l.synced.is_empty());
    assert!(lyrics::parse_timed(&fixture("lyrics.json")).is_none());

    let t = lyrics::parse_timed(&fixture("lyrics_timed.json")).unwrap();
    assert_eq!(t.synced.len(), 2);
    assert_eq!(t.synced[1].start_ms, 4000);
    assert_eq!(t.text, "Satır bir\nSatır iki");
    assert_eq!(t.source.as_deref(), Some("Kaynak: Musixmatch"));

    assert!(lyrics::parse_plain(&fixture("lyrics_none.json")).is_none());
    assert!(lyrics::parse_timed(&fixture("lyrics_none.json")).is_none());
}

#[test]
fn related_moods_charts() {
    let r = common::browse_shelves(&fixture("related.json"));
    assert_eq!(r.len(), 2);
    assert!(matches!(r[0].items[0], ShelfItem::Track(_)));

    let m = library::parse_mood_categories(&fixture("moods.json"));
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].0, "Ruh halleri ve anlar");
    assert_eq!(m[1].1.len(), 1);
    assert_eq!(m[1].1[0].params, "ggMPOg1uX3Rr");

    let c = common::browse_shelves(&fixture("charts.json"));
    assert_eq!(c.len(), 2);
    assert!(
        matches!(&c[1].items[0], ShelfItem::Artist(a) if a.subscribers.as_deref() == Some("3,1 Mn abone"))
    );
}

#[test]
fn library_and_account() {
    let items = library::library_items(&fixture("library_songs.json"));
    let songs = library::tracks(items);
    assert_eq!(songs.len(), 2, "shuffle-all row skipped");
    assert_eq!(songs[0].duration_secs, Some(180));
    assert_eq!(songs[1].like_status, LikeStatus::Like);

    let more = library::tracks(library::library_continuation_items(&fixture(
        "library_continuation.json",
    )));
    assert_eq!(more[0].video_id, "vidLIB000003");

    let pls = library::playlists(library::library_items(&fixture("library_playlists.json")));
    let ids: Vec<&str> = pls.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["LM", "PLmine"]);

    let acc = library::parse_account(&fixture("account.json")).unwrap();
    assert_eq!(acc.name, "Mert Y");
    assert_eq!(acc.channel_handle.as_deref(), Some("@mert"));
    assert_eq!(acc.thumbnails[0].width, 88);
}

#[test]
fn yt_dlp_output() {
    let s = ytm_api::stream::parse_yt_dlp_json(&fixture("yt_dlp.json")).unwrap();
    assert_eq!(s.mime, "audio/mp4; codecs=\"mp4a.40.2\"");
    assert_eq!(s.bitrate, 129_478);
    assert_eq!(s.content_length, Some(3_273_536));
    assert_eq!(s.expires_at, Some(1_765_056_000));
    assert!(s.url.contains("itag=140"));
}

#[test]
fn garbage_never_panics() {
    for v in [
        serde_json::json!(null),
        serde_json::json!({}),
        serde_json::json!([1, 2]),
        serde_json::json!({"contents": 5}),
    ] {
        let _ = home::parse_home(&v);
        let _ = search::parse_search(&v);
        let _ = search::parse_suggestions(&v);
        assert!(album::parse_album("x", &v).is_none());
        assert!(artist::parse_artist("x", &v).is_none());
        let _ = playlist::parse_playlist("x", &v);
        let _ = watch::parse_watch(&v);
        let _ = lyrics::parse_plain(&v);
        let _ = library::library_items(&v);
        let _ = library::parse_account(&v);
        let _ = common::browse_shelves(&v);
    }
}
