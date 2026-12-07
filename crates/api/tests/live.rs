//! Live smoke tests against music.youtube.com. Run manually:
//! `cargo test -p ytm-api --test live -- --ignored --nocapture`
//! (`YTM_COOKIE` enables the signed-in test.)

use ytm_api::{Config, YtMusic};
use ytm_core::*;

fn client() -> YtMusic {
    let cookie = std::env::var("YTM_COOKIE").ok();
    YtMusic::new(Config {
        cookie,
        ..Config::default()
    })
    .unwrap()
}

#[test]
#[ignore = "network"]
fn live_browse_flow() {
    let yt = client();
    let home = yt.home(None).unwrap();
    println!(
        "home: {} shelves, {} chips, cont={}",
        home.shelves.len(),
        home.chips.len(),
        home.continuation.is_some()
    );
    assert!(!home.shelves.is_empty());

    let r = yt.search("lo-fi", SearchFilter::All, None).unwrap();
    println!(
        "search: top={:?} songs={} albums={} artists={}",
        r.top_result.is_some(),
        r.songs.len(),
        r.albums.len(),
        r.artists.len()
    );
    // Signed-out search may return only music videos (and an empty Songs
    // filter), so accept the first playable track of either kind.
    let songs = yt.search("lo-fi", SearchFilter::Songs, None).unwrap().songs;
    let song = songs
        .into_iter()
        .chain(r.songs.into_iter())
        .chain(r.videos.into_iter())
        .next()
        .expect("a song or video");

    let w = yt
        .watch_playlist(Some(&song.video_id), None, false)
        .unwrap();
    println!(
        "next: {} tracks, lyrics={:?}",
        w.tracks.len(),
        w.lyrics_browse_id
    );
    if let Some(l) = &w.lyrics_browse_id {
        println!(
            "lyrics: {:?}",
            yt.lyrics(l)
                .unwrap()
                .map(|l| (l.text.len(), l.synced.len()))
        );
    }
    if let Some(album) = song.album.as_ref().and_then(|a| a.id.clone()) {
        let a = yt.album(&album).unwrap();
        println!(
            "album {}: {} tracks, playlist={:?}",
            a.title,
            a.tracks.len(),
            a.audio_playlist_id
        );
        assert!(!a.tracks.is_empty());
    }
    if let Some(artist) = song.artists.iter().find_map(|a| a.id.clone()) {
        let a = yt.artist(&artist).unwrap();
        println!(
            "artist {}: {} top songs, {} albums, {} singles",
            a.name,
            a.top_songs.len(),
            a.albums.len(),
            a.singles.len()
        );
    }
    let p = yt
        .playlist("RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs", None)
        .unwrap();
    println!(
        "playlist {}: {} tracks, cont={}",
        p.title,
        p.tracks.len(),
        p.continuation.is_some()
    );
    println!("suggestions: {:?}", yt.search_suggestions("lo").unwrap());
    println!("moods: {}", yt.mood_categories().unwrap().len());
    println!("charts: {}", yt.charts(Some("TR")).unwrap().len());
}

#[test]
#[ignore = "network + yt-dlp"]
fn live_stream() {
    let s = client().stream("dQw4w9WgXcQ").unwrap();
    println!("{} {} bps, expires {:?}", s.mime, s.bitrate, s.expires_at);
    assert!(s.url.starts_with("https://"));
}

#[test]
#[ignore = "network + YTM_COOKIE"]
fn live_signed_in() {
    let yt = client();
    if !yt.is_authenticated() {
        return;
    }
    println!("account: {:?}", yt.account().unwrap());
    println!(
        "library playlists: {}",
        yt.library_playlists().unwrap().len()
    );
    println!("liked: {}", yt.liked_songs().unwrap().tracks.len());
}
