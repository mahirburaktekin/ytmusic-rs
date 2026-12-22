//! Offline mock backend: fake (invented) Turkish catalogue for every
//! [`Request`] and a simulated audio player, so the UI is fully clickable
//! without network. Used until the real `ytm-api` / `ytm-player` are wired in.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use ytm_core::*;

use crate::convert::{cover_index, COVER_PALETTE};
use crate::Backend;

/// Spawn the mock API worker and mock player threads.
pub fn spawn_mock() -> Backend {
    let (req_tx, req_rx) = unbounded::<Envelope<Request>>();
    let (resp_tx, resp_rx) = unbounded::<Envelope<Response>>();
    let (player_tx, cmd_rx) = unbounded::<PlayerCommand>();
    let (ev_tx, player_rx) = unbounded::<PlayerEvent>();

    std::thread::Builder::new()
        .name("mock-api".into())
        .spawn(move || {
            let mut cat = Catalog::new();
            for env in req_rx {
                std::thread::sleep(latency(&env.body));
                let body = cat.answer(&env.body);
                if resp_tx.send(Envelope { id: env.id, body }).is_err() {
                    break;
                }
            }
        })
        .expect("spawn mock-api");

    std::thread::Builder::new()
        .name("mock-player".into())
        .spawn(move || player_loop(cmd_rx, ev_tx))
        .expect("spawn mock-player");

    Backend { req_tx, resp_rx, player_tx, player_rx }
}

fn latency(r: &Request) -> Duration {
    Duration::from_millis(match r {
        Request::SearchSuggestions { .. } => 30,
        Request::CancelSignIn => 10,
        Request::SignInGoogle => 250,
        Request::Stream { .. }
        | Request::StreamNow { .. }
        | Request::StreamRefresh { .. }
        | Request::DownloadStream { .. } => 120,
        Request::Rate { .. } => 40,
        _ => 90,
    })
}

// ------------------------------------------------------------------ catalogue

const ARTISTS: [&str; 12] = [
    "Lumen Kat",
    "Mira Oda",
    "Dalga 93",
    "Aylin Ova",
    "Tuna & Kuzgun",
    "Sessiz Liman",
    "Kumsal FM",
    "Nehir Ses",
    "Gri Fener",
    "Ada Yel",
    "Poyraz Kuşu",
    "Mavi Saat",
];

/// Popular-artists row of the design and its placeholder colours.
const ARTIST_COVERS: [(usize, i32); 5] = [(1, 1), (2, 4), (3, 7), (4, 2), (5, 5)];

const ALBUMS: [(&str, usize, &str, AlbumKind); 12] = [
    ("Sis Perdesi", 0, "2026", AlbumKind::Album),
    ("Uzak Kıyı", 1, "2025", AlbumKind::Album),
    ("Kırk Adım", 2, "2026", AlbumKind::Ep),
    ("Ova", 3, "2024", AlbumKind::Album),
    ("Gece Kuşları", 4, "2025", AlbumKind::Album),
    ("Liman", 5, "2023", AlbumKind::Album),
    ("Frekans", 6, "2026", AlbumKind::Single),
    ("Akıntı", 7, "2025", AlbumKind::Album),
    ("Fener Altı", 8, "2024", AlbumKind::Ep),
    ("Yel Değirmeni", 9, "2026", AlbumKind::Album),
    ("Kuzey", 10, "2025", AlbumKind::Album),
    ("Saat Kulesi", 11, "2026", AlbumKind::Album),
];

/// (title, artist, album, seconds, wanted placeholder colour or -1)
const SONGS: [(&str, usize, usize, u32, i32); 48] = [
    ("Sis Perdesi", 0, 0, 480, 8),
    ("Terapi", 0, 0, 122, 7),
    ("Buraya Bak", 0, 0, 124, 1),
    ("Gece Yürüyüşü", 0, 0, 215, -1),
    ("Uzak Kıyı", 1, 1, 123, 3),
    ("Kağıt Gemiler", 1, 1, 198, -1),
    ("Pencere Önü", 1, 1, 176, -1),
    ("İkinci Bahar", 1, 1, 231, -1),
    ("Kırk Adım", 2, 2, 149, 5),
    ("Kısa Devre", 2, 2, 167, -1),
    ("Mor Saatler", 2, 2, 204, -1),
    ("Sabah Treni", 2, 2, 189, -1),
    ("Ay Işığı Sokağı", 3, 3, 222, -1),
    ("Sessiz Harf", 3, 3, 185, -1),
    ("Turuncu Gökyüzü", 3, 3, 241, -1),
    ("Cam Kenarı", 3, 3, 172, -1),
    ("Kuzgun", 4, 4, 207, -1),
    ("Gölge Oyunu", 4, 4, 193, -1),
    ("Gece Vardiyası", 4, 4, 256, -1),
    ("Siyah Beyaz", 4, 4, 181, -1),
    ("Liman Işıkları", 5, 5, 233, -1),
    ("Son Vapur", 5, 5, 214, -1),
    ("Martı", 5, 5, 166, -1),
    ("Dalgakıran", 5, 5, 247, -1),
    ("Şimdi Tam Zamanı", 6, 6, 201, 4),
    ("Frekans", 6, 6, 188, -1),
    ("Yayın Akışı", 6, 6, 175, -1),
    ("Gece Programı", 6, 6, 229, -1),
    ("Yavaş Dön", 7, 7, 242, 6),
    ("Akıntıya Karşı", 7, 7, 203, -1),
    ("Köprüaltı", 7, 7, 191, -1),
    ("Yağmur Sonrası", 7, 7, 218, -1),
    ("Fener", 8, 8, 196, -1),
    ("Kül Rengi", 8, 8, 207, -1),
    ("Yorgun Şehir", 8, 8, 236, -1),
    ("Eski Plak", 8, 8, 184, -1),
    ("Yel Değirmeni", 9, 9, 213, -1),
    ("Bir Yaz Daha", 9, 9, 198, -1),
    ("Sahil Yolu", 9, 9, 225, -1),
    ("Yarım Kalan", 9, 9, 179, -1),
    ("Kuzey Rüzgârı", 10, 10, 244, -1),
    ("Poyraz", 10, 10, 187, -1),
    ("Kar Tanesi", 10, 10, 202, -1),
    ("Uçurtma", 10, 10, 169, -1),
    ("Saat Kulesi", 11, 11, 230, -1),
    ("Mavi Saat", 11, 11, 195, -1),
    ("Akşamüstü", 11, 11, 208, -1),
    ("Son Durak", 11, 11, 221, -1),
];

const PLAYLISTS: [(&str, &str); 8] = [
    ("Gece Yürüyüşü", "Şehir ışıkları altında yavaş tempolu, sıcak bir seçki. Her parça ayrı bir sokak."),
    ("Sabah Kahvesi", "Güne yumuşak bir başlangıç için akustik ve sakin parçalar."),
    ("Odak Modu", "Çalışırken dikkat dağıtmayan, sözsüz ağırlıklı bir liste."),
    ("Yol Şarkıları", "Uzun yollar ve açık camlar için."),
    ("Yağmurlu Pazar", "Pencere kenarında çay eşliğinde."),
    ("Eski Plaklar", "Tozlu raflardan çıkan sıcak kayıtlar."),
    ("Hafta Sonu Karışımı", "Cumartesi sabahından pazar gecesine."),
    ("Keşif Karışımı", "Daha önce dinlemediğin, sevebileceğin şarkılar."),
];

const LYRIC_POOL: [&str; 16] = [
    "Sokak lambaları bir bir yanarken",
    "Adımlarım yavaşlar, şehir susar",
    "Bir rüzgâr eser kıyıdan içeri",
    "Ve sen hâlâ aklımın ucundasın",
    "Vapur düdüğü uzaklarda kalır",
    "Cebimde eski bir bilet, yarım bir şarkı",
    "Sis perdesi iner yavaşça denize",
    "Bekle beni köşedeki kahvede",
    "Her ışık ayrı bir hikâye anlatır",
    "Saatler durur, biz yürürüz",
    "Kaldırımda yağmurun izi",
    "Bir şarkı gibi geçer bu gece",
    "Uzak kıyılardan sesler gelir",
    "Dönüp bakma, yol uzun",
    "Ayın altında iki gölge",
    "Sabah olmadan eve varırız",
];

fn h64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// An id with the given prefix whose placeholder gradient is `want` (if >= 0),
/// so the mock reproduces the colours of the design.
fn id_with_cover(prefix: &str, want: i32) -> String {
    if want < 0 || want >= COVER_PALETTE as i32 {
        return prefix.to_string();
    }
    (0..10_000)
        .map(|n| format!("{prefix}{n}"))
        .find(|id| cover_index(id) == want)
        .unwrap_or_else(|| prefix.to_string())
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ç' | 'Ç' => 'c',
            'ğ' | 'Ğ' => 'g',
            'ı' | 'I' | 'İ' => 'i',
            'ö' | 'Ö' => 'o',
            'ş' | 'Ş' => 's',
            'ü' | 'Ü' | 'û' => 'u',
            'â' => 'a',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect()
}

fn lower(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'I' => 'ı',
            'İ' => 'i',
            c => c.to_lowercase().next().unwrap_or(c),
        })
        .collect()
}

struct Catalog {
    artists: Vec<ArtistSummary>,
    albums: Vec<AlbumSummary>,
    songs: Vec<Track>,
    playlists: Vec<PlaylistSummary>,
    subscribed: HashSet<String>,
    owned_playlists: HashSet<String>,
    custom_tracks: HashMap<String, Vec<Track>>,
    next_pl_num: usize,
}

impl Catalog {
    fn new() -> Self {
        let artists: Vec<ArtistSummary> = ARTISTS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let want = ARTIST_COVERS.iter().find(|(a, _)| *a == i).map_or(-1, |(_, c)| *c);
                ArtistSummary {
                    browse_id: id_with_cover(&format!("UCmock_{}_", slug(name)), want),
                    name: name.to_string(),
                    subscribers: Some(format!("{},{} B", 12 + (h64(name) % 380) / 10, h64(name) % 10)),
                    thumbnails: vec![],
                }
            })
            .collect();
        let aref = |i: usize| ArtistRef { id: Some(artists[i].browse_id.clone()), name: artists[i].name.clone() };
        let albums: Vec<AlbumSummary> = ALBUMS
            .iter()
            .map(|(title, a, year, kind)| AlbumSummary {
                browse_id: format!("MPREb_mock_{}", slug(title)),
                title: title.to_string(),
                artists: vec![aref(*a)],
                year: Some(year.to_string()),
                kind: *kind,
                thumbnails: vec![],
            })
            .collect();
        let songs: Vec<Track> = SONGS
            .iter()
            .map(|(title, a, al, secs, want)| Track {
                video_id: id_with_cover(&format!("v_{}_", slug(title)), *want),
                title: title.to_string(),
                artists: vec![aref(*a)],
                album: Some(AlbumRef { id: Some(albums[*al].browse_id.clone()), name: albums[*al].title.clone() }),
                duration_secs: Some(*secs),
                thumbnails: vec![],
                explicit: false,
                is_video: false,
                like_status: LikeStatus::Indifferent,
                set_video_id: None,
            })
            .collect();
        let playlists = PLAYLISTS
            .iter()
            .enumerate()
            .map(|(i, (title, _))| PlaylistSummary {
                id: format!("PLmock_{}", slug(title)),
                title: title.to_string(),
                subtitle: Some(if i == 0 {
                    "12.480 beğeni".to_string()
                } else {
                    format!("Çalma listesi · {} şarkı", Self::playlist_len(i))
                }),
                thumbnails: vec![],
            })
            .collect();
        Catalog {
            artists,
            albums,
            songs,
            playlists,
            subscribed: HashSet::new(),
            owned_playlists: HashSet::new(),
            custom_tracks: HashMap::new(),
            next_pl_num: 1,
        }
    }

    fn playlist_len(i: usize) -> usize {
        match i {
            0 => 18,
            7 => 60,
            _ => 12 + i * 3,
        }
    }

    fn song(&self, title: &str) -> Track {
        self.songs.iter().find(|s| s.title == title).cloned().unwrap_or_default()
    }

    /// `n` pseudo random songs seeded by `seed`, excluding `skip`.
    fn pick(&self, seed: &str, n: usize, skip: &[&str]) -> Vec<Track> {
        let mut out: Vec<Track> = Vec::new();
        let mut h = h64(seed) | 1;
        let mut guard = 0;
        while out.len() < n.min(self.songs.len() - skip.len()) && guard < 10_000 {
            guard += 1;
            h ^= h << 13;
            h ^= h >> 7;
            h ^= h << 17;
            let s = &self.songs[(h % self.songs.len() as u64) as usize];
            if skip.contains(&s.video_id.as_str()) || out.iter().any(|o| o.video_id == s.video_id) {
                continue;
            }
            out.push(s.clone());
        }
        out
    }

    fn artist_idx(&self, browse_id: &str) -> usize {
        self.artists.iter().position(|a| a.browse_id == browse_id).unwrap_or((h64(browse_id) % 12) as usize)
    }

    fn playlist_tracks(&self, id: &str) -> Vec<Track> {
        if let Some(tracks) = self.custom_tracks.get(id) {
            return tracks.clone();
        }
        let i = self.playlists.iter().position(|p| p.id == id);
        match i {
            Some(0) => {
                // design: 18 songs, 39 min
                let mut v = vec![self.song("Gece Yürüyüşü"), self.song("Sis Perdesi"), self.song("Liman Işıkları")];
                v.extend(self.pick(id, 15, &[&v[0].video_id, &v[1].video_id, &v[2].video_id]));
                v
            }
            Some(i) => {
                let n = Self::playlist_len(i);
                let mut v = Vec::new();
                let mut round = 0;
                while v.len() < n {
                    v.extend(self.pick(&format!("{id}{round}"), (n - v.len()).min(40), &[]));
                    round += 1;
                }
                v
            }
            None => self.pick(id, 20, &[]),
        }
    }

    fn album(&self, browse_id: &str) -> Album {
        let idx = self.albums.iter().position(|a| a.browse_id == browse_id).unwrap_or(0);
        let s = &self.albums[idx];
        let tracks: Vec<Track> = self
            .songs
            .iter()
            .filter(|t| t.album.as_ref().and_then(|a| a.id.as_deref()) == Some(s.browse_id.as_str()))
            .cloned()
            .collect();
        let total: u32 = tracks.iter().filter_map(|t| t.duration_secs).sum();
        Album {
            browse_id: s.browse_id.clone(),
            audio_playlist_id: Some(format!("OLAK5uy_mock_{idx}")),
            title: s.title.clone(),
            artists: s.artists.clone(),
            year: s.year.clone(),
            kind: s.kind,
            description: Some(format!(
                "{}, {} imzalı {} yılı çalışması. Kayıtlar tek bir gecede, canlı alındı.",
                s.title, s.artists[0].name, s.year.as_deref().unwrap_or("")
            )),
            track_count: Some(tracks.len() as u32),
            duration_text: Some(format!("{} dk", total / 60)),
            thumbnails: vec![],
            tracks,
        }
    }

    fn artist(&self, browse_id: &str) -> Artist {
        let i = self.artist_idx(browse_id);
        let a = &self.artists[i];
        let mut top: Vec<Track> = self
            .songs
            .iter()
            .filter(|t| t.artists.first().map(|x| x.name.as_str()) == Some(a.name.as_str()))
            .cloned()
            .collect();
        top.push(self.pick(&a.name, 1, &[]).remove(0));
        let own: Vec<AlbumSummary> =
            self.albums.iter().filter(|al| al.artists[0].name == a.name).cloned().collect();
        let mut singles: Vec<AlbumSummary> = Vec::new();
        for (n, t) in top.iter().take(3).enumerate() {
            singles.push(AlbumSummary {
                browse_id: own.first().map(|x| x.browse_id.clone()).unwrap_or_default(),
                title: t.title.clone(),
                artists: vec![ArtistRef { id: Some(a.browse_id.clone()), name: a.name.clone() }],
                year: Some(format!("{}", 2026 - n)),
                kind: AlbumKind::Single,
                thumbnails: vec![],
            });
        }
        let related = (1..=6).map(|k| self.artists[(i + k * 5) % 12].clone()).collect();
        Artist {
            browse_id: a.browse_id.clone(),
            name: a.name.clone(),
            description: Some(format!("{} şehrin gece seslerinden beslenen bir projedir.", a.name)),
            subscribers: a.subscribers.clone(),
            subscribed: self.subscribed.contains(&a.browse_id),
            thumbnails: vec![],
            shuffle_playlist_id: Some(format!("RDAOmock_{}", slug(&a.name))),
            radio_playlist_id: Some(format!("RDEMmock_{}", slug(&a.name))),
            top_songs: top,
            albums: own,
            singles,
            videos: vec![],
            related,
        }
    }

    fn home(&self, seed: &str, continuation: Option<&str>) -> HomeFeed {
        if continuation.is_some() {
            return HomeFeed {
                chips: vec![],
                shelves: vec![
                    Shelf {
                        title: "Yeniden keşfet".into(),
                        subtitle: None,
                        more_browse_id: None,
                        items: self.pick("more_home", 8, &[]).into_iter().map(ShelfItem::Track).collect(),
                    },
                    Shelf {
                        title: "Sakin seçkiler".into(),
                        subtitle: None,
                        more_browse_id: None,
                        items: self.playlists.iter().rev().take(5).cloned().map(ShelfItem::Playlist).collect(),
                    },
                ],
                continuation: None,
            };
        }
        let chips = ["Enerji", "Rahatla", "Odak", "Antrenman", "Yolculuk", "Parti", "Uyku", "Romantik"]
            .iter()
            .map(|t| MoodChip { title: t.to_string(), params: format!("chip_{}", slug(t)) })
            .collect();
        let mut playlists: Vec<ShelfItem> = self.playlists.iter().take(6).cloned().map(ShelfItem::Playlist).collect();
        let mut quick: Vec<ShelfItem> = vec![ShelfItem::Track(self.song("Sis Perdesi"))];
        quick.extend(self.pick(&format!("quick{seed}"), 9, &[]).into_iter().map(ShelfItem::Track));
        let mut albums: Vec<ShelfItem> = self.albums.iter().cloned().map(ShelfItem::Album).collect();
        if !seed.is_empty() {
            let r = (h64(seed) % 5) as usize + 1;
            playlists[1..].rotate_left(r);
            albums.rotate_left(r);
            quick.rotate_left(r);
        }
        let mut artists: Vec<ShelfItem> =
            ARTIST_COVERS.iter().map(|(a, _)| ShelfItem::Artist(self.artists[*a].clone())).collect();
        artists.extend([8, 9, 10, 11].iter().map(|a| ShelfItem::Artist(self.artists[*a].clone())));
        HomeFeed {
            chips,
            shelves: vec![
                Shelf { title: "Senin için seçilenler".into(), subtitle: None, more_browse_id: None, items: playlists },
                Shelf { title: "Popüler sanatçılar".into(), subtitle: None, more_browse_id: None, items: artists },
                Shelf { title: "Hızlı seçimler".into(), subtitle: None, more_browse_id: None, items: quick },
                Shelf { title: "Önerilen albümler".into(), subtitle: None, more_browse_id: None, items: albums },
                Shelf {
                    title: "Karışımların".into(),
                    subtitle: None,
                    more_browse_id: None,
                    items: self.playlists.iter().skip(6).cloned().map(ShelfItem::Playlist).collect(),
                },
            ],
            continuation: Some("more".into()),
        }
    }

    fn search(&self, query: &str, filter: SearchFilter, continuation: Option<&str>) -> SearchResults {
        let q = lower(query.trim());
        if continuation.is_some() {
            let more_songs = self.pick(&format!("{q}_page2"), 8, &[]);
            return match filter {
                SearchFilter::Songs => SearchResults { songs: more_songs, ..Default::default() },
                SearchFilter::Videos => SearchResults {
                    videos: more_songs
                        .into_iter()
                        .take(4)
                        .map(|t| Track {
                            video_id: format!("{}_mv2", t.video_id),
                            title: format!("{} (Akustik)", t.title),
                            is_video: true,
                            ..t
                        })
                        .collect(),
                    ..Default::default()
                },
                SearchFilter::Albums => {
                    SearchResults { albums: self.albums.iter().rev().take(4).cloned().collect(), ..Default::default() }
                }
                SearchFilter::Artists => SearchResults {
                    artists: self.artists.iter().rev().take(4).cloned().collect(),
                    ..Default::default()
                },
                SearchFilter::Playlists | SearchFilter::CommunityPlaylists | SearchFilter::Podcasts => {
                    SearchResults { playlists: self.playlists.iter().rev().take(4).cloned().collect(), ..Default::default() }
                }
                SearchFilter::All => SearchResults { songs: more_songs, ..Default::default() },
            };
        }
        let hit = |s: &str| lower(s).contains(&q);
        let mut songs: Vec<Track> = self
            .songs
            .iter()
            .filter(|t| hit(&t.title) || hit(&t.artist_line()) || t.album.as_ref().is_some_and(|a| hit(&a.name)))
            .cloned()
            .collect();
        let extra = self.pick(&q, 16, &[]);
        for t in extra {
            if songs.len() >= 20 {
                break;
            }
            if !songs.iter().any(|s| s.video_id == t.video_id) {
                songs.push(t);
            }
        }
        let artists: Vec<ArtistSummary> = {
            let mut v: Vec<_> = self.artists.iter().filter(|a| hit(&a.name)).cloned().collect();
            let rest = (0..12).map(|k| self.artists[(h64(&q) as usize + k * 7) % 12].clone());
            for a in rest {
                if v.len() >= 6 {
                    break;
                }
                if !v.iter().any(|x: &ArtistSummary| x.browse_id == a.browse_id) {
                    v.push(a);
                }
            }
            v
        };
        let albums: Vec<AlbumSummary> = {
            let mut v: Vec<_> =
                self.albums.iter().filter(|a| hit(&a.title) || hit(&a.artists[0].name)).cloned().collect();
            for k in 0..12 {
                if v.len() >= 8 {
                    break;
                }
                let a = &self.albums[(h64(&q) as usize + k * 5) % 12];
                if !v.iter().any(|x| x.browse_id == a.browse_id) {
                    v.push(a.clone());
                }
            }
            v
        };
        let playlists: Vec<PlaylistSummary> = self.playlists.to_vec();
        let videos: Vec<Track> = songs
            .iter()
            .take(6)
            .map(|t| Track {
                video_id: format!("{}_mv", t.video_id),
                title: format!("{} (Canlı)", t.title),
                is_video: true,
                ..t.clone()
            })
            .collect();
        let top_result = artists
            .iter()
            .find(|a| hit(&a.name))
            .cloned()
            .map(ShelfItem::Artist)
            .or_else(|| songs.first().cloned().map(ShelfItem::Track));
        let next_cont = Some("2".to_string());
        let all = SearchResults {
            top_result,
            songs: songs.clone(),
            videos,
            albums,
            artists,
            playlists,
            continuation: next_cont.clone(),
        };
        match filter {
            SearchFilter::All => all,
            SearchFilter::Songs => SearchResults { songs: all.songs, continuation: next_cont, ..Default::default() },
            SearchFilter::Videos => SearchResults { videos: all.videos, continuation: next_cont, ..Default::default() },
            SearchFilter::Albums => SearchResults { albums: all.albums, continuation: next_cont, ..Default::default() },
            SearchFilter::Artists => SearchResults { artists: all.artists, continuation: next_cont, ..Default::default() },
            SearchFilter::Playlists | SearchFilter::CommunityPlaylists | SearchFilter::Podcasts => {
                SearchResults { playlists: all.playlists, continuation: next_cont, ..Default::default() }
            }
        }
    }

    fn suggestions(&self, query: &str) -> Vec<String> {
        let q = lower(query.trim());
        if q.is_empty() {
            return vec![];
        }
        let mut out: Vec<String> = Vec::new();
        let names = self
            .songs
            .iter()
            .map(|t| t.title.as_str())
            .chain(self.artists.iter().map(|a| a.name.as_str()))
            .chain(self.albums.iter().map(|a| a.title.as_str()));
        for n in names {
            if lower(n).starts_with(&q) && !out.iter().any(|o| o == &lower(n)) {
                out.push(lower(n));
            }
        }
        for n in self.songs.iter().map(|t| t.title.as_str()).chain(ARTISTS.iter().copied()) {
            if out.len() >= 7 {
                break;
            }
            if lower(n).contains(&q) && !out.iter().any(|o| o == &lower(n)) {
                out.push(lower(n));
            }
        }
        if out.len() < 3 {
            out.push(format!("{q} şarkıları"));
            out.push(format!("{q} remix"));
        }
        out.truncate(7);
        out
    }

    fn watch(&self, video_id: Option<&str>, playlist_id: Option<&str>) -> WatchPlaylist {
        let tracks = match (video_id, playlist_id) {
            (_, Some(pl)) if pl.starts_with("OLAK5uy_mock_") => {
                let i: usize = pl.trim_start_matches("OLAK5uy_mock_").parse().unwrap_or(0);
                self.album(&self.albums[i.min(11)].browse_id).tracks
            }
            (_, Some(pl)) if pl.starts_with("PLmock_") => self.playlist_tracks(pl),
            (_, Some(pl)) if pl.starts_with("RDAOmock_") || pl.starts_with("RDEMmock_") => {
                let name = &pl[9..];
                let a = self.artists.iter().find(|a| slug(&a.name) == name).map(|a| a.browse_id.clone());
                let mut v = self.artist(&a.unwrap_or_default()).top_songs;
                v.extend(self.pick(pl, 15, &[]));
                v
            }
            (Some(v), _) => {
                let first = self.songs.iter().find(|s| s.video_id == v).cloned();
                let mut out = Vec::new();
                if let Some(f) = &first {
                    out.push(f.clone());
                }
                if first.as_ref().is_some_and(|f| f.title == "Sis Perdesi") {
                    out.extend(["Terapi", "Uzak Kıyı", "Buraya Bak"].iter().map(|t| self.song(t)));
                }
                let skip: Vec<String> = out.iter().map(|t| t.video_id.clone()).collect();
                let skip: Vec<&str> = skip.iter().map(|s| s.as_str()).collect();
                out.extend(self.pick(v, 16 - out.len(), &skip));
                out
            }
            _ => self.pick("radio", 16, &[]),
        };
        let first = video_id.map(str::to_string).or_else(|| tracks.first().map(|t| t.video_id.clone()));
        let lyrics = first.as_ref().filter(|v| !h64(v).is_multiple_of(5)).map(|v| format!("MPLYt_{v}"));
        WatchPlaylist {
            playlist_id: Some(format!("RDAMVM{}", first.clone().unwrap_or_default())),
            lyrics_browse_id: lyrics,
            related_browse_id: first.map(|v| format!("MPTRt_{v}")),
            continuation: None,
            tracks,
        }
    }

    fn lyrics(&self, browse_id: &str) -> Option<Lyrics> {
        let h = h64(browse_id);
        let n = 14 + (h % 10) as usize;
        let lines: Vec<String> = (0..n)
            .map(|i| {
                if i % 5 == 4 {
                    String::new()
                } else {
                    LYRIC_POOL[((h >> (i % 8)) as usize + i * 3) % LYRIC_POOL.len()].to_string()
                }
            })
            .collect();
        let synced = if h.is_multiple_of(2) {
            lines
                .iter()
                .enumerate()
                .filter(|(_, l)| !l.is_empty())
                .map(|(i, l)| LyricLine { start_ms: 3000 + i as u32 * 4500, text: l.clone() })
                .collect()
        } else {
            vec![]
        };
        Some(Lyrics { text: lines.join("\n"), synced, source: Some("Kaynak: Örnek Sözler".into()) })
    }

    fn shelves(&self, kind: &str) -> Vec<Shelf> {
        let tracks = |seed: &str| self.pick(seed, 10, &[]).into_iter().map(ShelfItem::Track).collect();
        match kind {
            "charts" => vec![
                Shelf { title: "En çok dinlenenler".into(), items: tracks("charts"), ..Default::default() },
                Shelf {
                    title: "En iyi sanatçılar".into(),
                    items: self.artists.iter().cloned().map(ShelfItem::Artist).collect(),
                    ..Default::default()
                },
            ],
            "new" => vec![Shelf {
                title: "Yeni albümler ve single'lar".into(),
                items: self
                    .albums
                    .iter()
                    .filter(|a| a.year.as_deref() == Some("2026"))
                    .cloned()
                    .map(ShelfItem::Album)
                    .collect(),
                ..Default::default()
            }],
            _ => vec![
                Shelf { title: "Akışta öne çıkanlar".into(), items: tracks("explore"), ..Default::default() },
                Shelf {
                    title: "Ruh haline göre".into(),
                    items: self.playlists.iter().rev().cloned().map(ShelfItem::Playlist).collect(),
                    ..Default::default()
                },
            ],
        }
    }

    fn answer(&mut self, req: &Request) -> Response {
        match req {
            Request::Home { continuation } => Response::Home(self.home("", continuation.as_deref())),
            Request::HomeChip { params } => Response::Home(self.home(params, None)),
            Request::Search { query, filter, continuation } => {
                Response::Search(self.search(query, *filter, continuation.as_deref()))
            }
            Request::SearchSuggestions { query } => Response::SearchSuggestions(self.suggestions(query)),
            Request::Album { browse_id } => Response::Album(self.album(browse_id)),
            Request::Artist { browse_id } => Response::Artist(self.artist(browse_id)),
            Request::Playlist { id, continuation } => {
                let summary = self.playlists.iter().find(|p| &p.id == id).cloned().unwrap_or_else(|| {
                    PlaylistSummary { id: id.clone(), title: "Çalma listesi".into(), ..Default::default() }
                });
                let desc = PLAYLISTS.iter().find(|(t, _)| *t == summary.title).map(|(_, d)| d.to_string());
                let owned = self.owned_playlists.contains(id);
                let all = self.playlist_tracks(id);
                let total: u32 = all.iter().filter_map(|t| t.duration_secs).sum();
                let start: usize = continuation.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0);
                let end = (start + 25).min(all.len());
                Response::Playlist(Playlist {
                    id: id.clone(),
                    title: summary.title.clone(),
                    author: Some("ytmusic-rs".into()),
                    description: desc,
                    track_count: Some(all.len() as u32),
                    duration_text: Some(if summary.title == "Gece Yürüyüşü" {
                        "39 dk".into()
                    } else {
                        format!("{} dk", total / 60)
                    }),
                    thumbnails: vec![],
                    tracks: all[start.min(end)..end].to_vec(),
                    continuation: (end < all.len()).then(|| end.to_string()),
                    owned,
                })
            }
            Request::WatchPlaylist { video_id, playlist_id, .. } => {
                Response::WatchPlaylist(self.watch(video_id.as_deref(), playlist_id.as_deref()))
            }
            Request::Lyrics { browse_id } => Response::Lyrics(self.lyrics(browse_id)),
            Request::Related { browse_id } => {
                let seed = browse_id.trim_start_matches("MPTRt_");
                Response::Related(vec![
                    Shelf {
                        title: "Benzer şarkılar".into(),
                        items: self.pick(seed, 8, &[seed]).into_iter().map(ShelfItem::Track).collect(),
                        ..Default::default()
                    },
                    Shelf {
                        title: "Benzer sanatçılar".into(),
                        items: (0..4)
                            .map(|k| ShelfItem::Artist(self.artists[(h64(seed) as usize + k * 5) % 12].clone()))
                            .collect(),
                        ..Default::default()
                    },
                ])
            }
            Request::Comments { .. } => Response::Comments(vec![
                Comment {
                    author: "@deniz_kaya".into(),
                    text: "Gece yürüyüşünde kulaklıkla dinleyince bambaşka bir atmosfer yaratıyor.".into(),
                    likes: "1,2 B".into(),
                    published: "2 ay önce".into(),
                },
                Comment {
                    author: "@mert_ses".into(),
                    text: "Nakarat girişindeki bas geçişi gerçekten çok temiz olmuş, her gün dönüp dinliyorum.".into(),
                    likes: "348".into(),
                    published: "3 hafta önce".into(),
                },
                Comment {
                    author: "@selin_o".into(),
                    text: "Bu albümün en gizli hazinesi kesinlikle bu parça.".into(),
                    likes: "89".into(),
                    published: "5 gün önce".into(),
                },
            ]),
            Request::MoodCategories => Response::MoodCategories(vec![
                (
                    "Ruh hali".into(),
                    ["Enerji", "Rahatla", "Odak", "Hüzün", "Mutlu"]
                        .iter()
                        .map(|t| MoodChip { title: t.to_string(), params: format!("mood_{}", slug(t)) })
                        .collect(),
                ),
                (
                    "Türler".into(),
                    ["Pop", "Rock", "Caz", "Elektronik", "Akustik"]
                        .iter()
                        .map(|t| MoodChip { title: t.to_string(), params: format!("genre_{}", slug(t)) })
                        .collect(),
                ),
            ]),
            Request::MoodPlaylists { params } => {
                let mut v = self.playlists.clone();
                if !v.is_empty() {
                    let rot = (h64(params) as usize) % v.len();
                    v.rotate_left(rot);
                }
                Response::Playlists(v)
            }
            Request::Charts { .. } => Response::Shelves(self.shelves("charts")),
            Request::NewReleases => Response::Shelves(self.shelves("new")),
            Request::Explore => Response::Shelves(self.shelves("explore")),
            Request::SignIn { .. } | Request::SignInGoogle => Response::SignedIn {
                account: Some(UserAccount { name: "Deniz".into(), channel_handle: Some("@deniz".into()), thumbnails: vec![] }),
                cookie: "SAPISID=mock".into(),
            },
            Request::CancelSignIn | Request::SignOut => Response::Done { created_id: None },
            Request::Account => Response::Account(Some(UserAccount {
                name: "Deniz".into(),
                channel_handle: Some("@deniz".into()),
                thumbnails: vec![],
            })),
            Request::LibraryPlaylists => Response::Playlists(self.playlists.clone()),
            Request::LibrarySongs => Response::Tracks(self.pick("library", 40, &[])),
            Request::LibraryAlbums => Response::Albums(self.albums.clone()),
            Request::LibraryArtists => Response::Artists(self.artists.clone()),
            Request::LikedSongs => Response::Tracks(self.pick("liked", 24, &[])),
            Request::History => {
                let mut v: Vec<Track> =
                    ["Şimdi Tam Zamanı", "Kırk Adım", "Yavaş Dön"].iter().map(|t| self.song(t)).collect();
                let skip: Vec<String> = v.iter().map(|t| t.video_id.clone()).collect();
                let skip: Vec<&str> = skip.iter().map(|s| s.as_str()).collect();
                v.extend(self.pick("history", 27, &skip));
                Response::Tracks(v)
            }
            Request::Rate { .. } => Response::Done { created_id: None },
            Request::Subscribe { channel_id, subscribe } => {
                if *subscribe {
                    self.subscribed.insert(channel_id.clone());
                } else {
                    self.subscribed.remove(channel_id);
                }
                Response::Done { created_id: None }
            }
            Request::CreatePlaylist { title, description: _, video_ids, privacy: _ } => {
                let id = format!("PLmock_user_{}", self.next_pl_num);
                self.next_pl_num += 1;
                let tracks: Vec<Track> = video_ids
                    .iter()
                    .enumerate()
                    .filter_map(|(i, vid)| {
                        self.songs.iter().find(|s| s.video_id == *vid).cloned().map(|mut t| {
                            t.set_video_id = Some(format!("sv_{id}_{i}"));
                            t
                        })
                    })
                    .collect();
                let summary = PlaylistSummary {
                    id: id.clone(),
                    title: title.clone(),
                    subtitle: Some(format!("Çalma listesi · {} şarkı", tracks.len())),
                    thumbnails: vec![],
                };
                self.playlists.insert(0, summary);
                self.owned_playlists.insert(id.clone());
                self.custom_tracks.insert(id.clone(), tracks);
                Response::Done { created_id: Some(id) }
            }
            Request::DeletePlaylist { playlist_id } => {
                self.playlists.retain(|p| p.id != *playlist_id);
                self.owned_playlists.remove(playlist_id);
                self.custom_tracks.remove(playlist_id);
                Response::Done { created_id: None }
            }
            Request::AddToPlaylist { playlist_id, video_ids } => {
                let existing = self.playlist_tracks(playlist_id);
                let mut tracks = existing;
                for vid in video_ids {
                    if let Some(mut t) = self.songs.iter().find(|s| s.video_id == *vid).cloned() {
                        t.set_video_id = Some(format!("sv_{playlist_id}_{}", tracks.len()));
                        tracks.push(t);
                    }
                }
                let count = tracks.len();
                self.custom_tracks.insert(playlist_id.clone(), tracks);
                if let Some(p) = self.playlists.iter_mut().find(|p| p.id == *playlist_id) {
                    p.subtitle = Some(format!("Çalma listesi · {count} şarkı"));
                }
                Response::Done { created_id: None }
            }
            Request::RemoveFromPlaylist { playlist_id, tracks: to_remove } => {
                let mut tracks = self.playlist_tracks(playlist_id);
                tracks.retain(|t| {
                    !to_remove.iter().any(|r| {
                        (r.set_video_id.is_some() && r.set_video_id == t.set_video_id)
                            || r.video_id == t.video_id
                    })
                });
                let count = tracks.len();
                self.custom_tracks.insert(playlist_id.clone(), tracks);
                if let Some(p) = self.playlists.iter_mut().find(|p| p.id == *playlist_id) {
                    p.subtitle = Some(format!("Çalma listesi · {count} şarkı"));
                }
                Response::Done { created_id: None }
            }
            Request::RenamePlaylist { playlist_id, title } => {
                if let Some(p) = self.playlists.iter_mut().find(|p| p.id == *playlist_id) {
                    p.title = title.clone();
                }
                Response::Done { created_id: None }
            }
            Request::SavePlaylist { .. } => Response::Done { created_id: None },
            Request::SetQuality(_) | Request::ClearStreamCache => Response::Done { created_id: None },
            Request::Stream { video_id }
            | Request::StreamNow { video_id }
            | Request::StreamRefresh { video_id }
            | Request::DownloadStream { video_id } => {
                let secs = self
                    .songs
                    .iter()
                    .find(|s| video_id.starts_with(&s.video_id))
                    .and_then(|s| s.duration_secs)
                    .unwrap_or(200);
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                Response::Stream {
                    video_id: video_id.clone(),
                    info: StreamInfo {
                        url: format!("mock://stream/{video_id}?d={secs}"),
                        mime: "audio/mp4; codecs=\"mp4a.40.2\"".into(),
                        bitrate: 128_000,
                        content_length: Some(secs as u64 * 16_000),
                        expires_at: Some(now + 6 * 3600),
                        loudness_db: Some(-7.5),
                        user_agent: None,
                    },
                }
            }
        }
    }
}

// ------------------------------------------------------------------ player

fn player_loop(cmd_rx: Receiver<PlayerCommand>, ev_tx: Sender<PlayerEvent>) {
    let speed: f64 = std::env::var("YTM_MOCK_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let mut duration = Duration::ZERO;
    let mut pos = Duration::ZERO;
    let mut playing = false;
    let mut loaded = false;
    let mut last = Instant::now();
    let tick = Duration::from_millis(250);
    let send = |e: PlayerEvent| ev_tx.send(e).is_ok();
    loop {
        let cmd = cmd_rx.recv_timeout(if playing { tick } else { Duration::from_secs(3600) });
        if playing {
            pos += last.elapsed().mul_f64(speed);
        }
        last = Instant::now();
        match cmd {
            Ok(PlayerCommand::Load { url, autoplay, load_id, .. }) => {
                let secs: u64 = url.rsplit("d=").next().and_then(|s| s.parse().ok()).unwrap_or(200);
                duration = Duration::from_secs(secs);
                pos = Duration::ZERO;
                loaded = true;
                send(PlayerEvent::LoadStarted(load_id));
                send(PlayerEvent::State(PlaybackState::Loading));
                send(PlayerEvent::Waveform(waveform(&url)));
                send(PlayerEvent::Buffered(1.0));
                playing = autoplay;
                send(PlayerEvent::State(if playing { PlaybackState::Playing } else { PlaybackState::Paused }));
                send(PlayerEvent::Position { position: pos, duration: Some(duration) });
            }
            Ok(PlayerCommand::Preload { url, .. }) => log::debug!("mock preload {url}"),
            Ok(PlayerCommand::Play) if loaded => {
                playing = true;
                send(PlayerEvent::State(PlaybackState::Playing));
            }
            Ok(PlayerCommand::Pause) if loaded => {
                playing = false;
                send(PlayerEvent::State(PlaybackState::Paused));
            }
            Ok(PlayerCommand::TogglePause) if loaded => {
                playing = !playing;
                send(PlayerEvent::State(if playing { PlaybackState::Playing } else { PlaybackState::Paused }));
            }
            Ok(PlayerCommand::Stop) => {
                playing = false;
                loaded = false;
                pos = Duration::ZERO;
                send(PlayerEvent::State(PlaybackState::Stopped));
            }
            Ok(PlayerCommand::Unload) => {
                playing = false;
                loaded = false;
                pos = Duration::ZERO;
            }
            Ok(PlayerCommand::Seek(to)) if loaded => {
                pos = to.min(duration);
                send(PlayerEvent::Position { position: pos, duration: Some(duration) });
            }
            Ok(PlayerCommand::SetVolume(v)) => log::debug!("mock volume {v}"),
            Ok(PlayerCommand::SetLoudnessNorm(on)) => log::debug!("mock loudness_norm {on}"),
            Ok(PlayerCommand::SetEq { enabled, bands_db }) => {
                log::debug!("mock eq enabled={enabled} bands={bands_db:?}")
            }
            Ok(PlayerCommand::SetCrossfade(secs)) => log::debug!("mock crossfade {secs}s"),
            Ok(PlayerCommand::SetPlaybackRate { speed, pitch_semitones }) => {
                log::debug!("mock playback_rate speed={speed} pitch_semitones={pitch_semitones}")
            }
            Ok(PlayerCommand::SetReverb(wet)) => log::debug!("mock reverb wet={wet}"),
            Ok(PlayerCommand::SetSkipSilence(on)) => log::debug!("mock skip_silence={on}"),
            Ok(PlayerCommand::SetAbLoop { start, end }) => {
                log::debug!("mock ab_loop start={start:?} end={end:?}")
            }
            Ok(PlayerCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
        if playing {
            if pos >= duration {
                playing = false;
                loaded = false;
                send(PlayerEvent::Position { position: duration, duration: Some(duration) });
                send(PlayerEvent::State(PlaybackState::Stopped));
                if !send(PlayerEvent::Ended) {
                    break;
                }
            } else if !send(PlayerEvent::Position { position: pos, duration: Some(duration) }) {
                break;
            }
        }
    }
}

/// Fake peak levels (design formula, phase-shifted per track).
fn waveform(url: &str) -> Vec<f32> {
    let phase = (h64(url) % 100) as f32 / 10.0;
    (0..56)
        .map(|i| {
            let x = i as f32 + phase;
            let h = 22.0 + ((x * 1.7).sin() * 48.0 + (x * 0.45).sin() * 26.0).abs();
            h.min(100.0) / 100.0
        })
        .collect()
}
