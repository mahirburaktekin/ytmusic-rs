//! Optional anonymous playback smoke test. No system audio or files are produced.
use std::time::{Duration, Instant};
use ytm_api::{Config, YtMusic};
use ytm_player::{NullOut, Player, PlayerCommand, PlayerEvent};

#[test]
#[ignore = "network + yt-dlp, full audio through a silent decoder"]
fn resolve_and_decode_entire_tracks() {
    let api = YtMusic::new(Config { cookie: None, ..Default::default() }).unwrap();
    let prewarm = Instant::now();
    api.prewarm_streams();
    println!("startup prewarm took {:?}", prewarm.elapsed());
    let (player, events) = Player::spawn_with_output(Default::default(), NullOut::factory(0.0)).unwrap();
    let mut load_id = 0;
    let tracks = std::env::var("YTM_TEST_TRACKS")
        .unwrap_or_else(|_| "vkY2yk_uqcQ,fvYERuW9Jdk".to_string());
    assert!(!tracks.trim().is_empty());
    for id in tracks.split(',').map(str::trim) {
        let start = Instant::now();
        let mut info = api.stream_now(id).unwrap();
        let mut refreshed = false;
        loop {
            load_id += 1;
            println!("{id}: resolved in {:?}, refresh={refreshed}", start.elapsed());
            player.send(PlayerCommand::Load {
                url: info.url,
                content_length: info.content_length,
                user_agent: info.user_agent,
                loudness_db: None,
                autoplay: true,
                load_id,
            });
            let mut active = false;
            let mut progressed = false;
            let mut ended = false;
            while !ended {
                let left = Duration::from_secs(90).saturating_sub(start.elapsed());
                assert!(!left.is_zero(), "{id}: timed out");
                match events.recv_timeout(left).unwrap() {
                    PlayerEvent::LoadStarted(n) => active = n == load_id,
                    _ if !active => continue,
                    PlayerEvent::Position { position, .. } if !position.is_zero() && !progressed => {
                        progressed = true;
                        println!("{id}: first positive position after {:?}", start.elapsed());
                    }
                    PlayerEvent::Ended => ended = true,
                    PlayerEvent::Error(e) if !refreshed => {
                        println!("{id}: initial error: {e}");
                        break;
                    }
                    PlayerEvent::Error(e) => panic!("{id}: {e}"),
                    _ => (),
                }
            }
            if ended {
                assert!(progressed);
                println!("{id}: decoded to end in {:?}", start.elapsed());
                break;
            }
            refreshed = true;
            info = api.stream_fresh(id).unwrap();
        }
    }
    player.send(PlayerCommand::Shutdown);
}
