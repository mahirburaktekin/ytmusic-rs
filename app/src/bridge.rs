//! Bridge thread: waits on the API responses and player events and forwards
//! them to the UI thread with `invoke_from_event_loop`. `Position` events are
//! coalesced so the UI is woken at most ~10 times per second for them.

use std::time::{Duration, Instant};

use crossbeam_channel::{never, select, Receiver};
use ytm_core::{Envelope, PlayerEvent, Response};

use crate::controller;

const POSITION_INTERVAL: Duration = Duration::from_millis(100);

pub fn spawn(resp_rx: Receiver<Envelope<Response>>, player_rx: Receiver<PlayerEvent>) {
    std::thread::Builder::new()
        .name("ui-bridge".into())
        .stack_size(256 * 1024)
        .spawn(move || run(resp_rx, player_rx))
        .expect("spawn ui-bridge");
}

fn post_event(ev: PlayerEvent) -> bool {
    slint::invoke_from_event_loop(move || controller::dispatch(move |c| c.on_player_event(ev))).is_ok()
}

fn run(resp_rx: Receiver<Envelope<Response>>, player_rx: Receiver<PlayerEvent>) {
    let mut resp_rx = Some(resp_rx);
    let mut player_rx = Some(player_rx);
    let mut pending_pos: Option<PlayerEvent> = None;
    let mut last_flush = Instant::now().checked_sub(POSITION_INTERVAL).unwrap_or_else(Instant::now);
    let never_resp = never::<Envelope<Response>>();
    let never_ev = never::<PlayerEvent>();

    while resp_rx.is_some() || player_rx.is_some() {
        let r = resp_rx.as_ref().unwrap_or(&never_resp);
        let p = player_rx.as_ref().unwrap_or(&never_ev);
        // with a pending position, wake up when it is due
        let timeout = match pending_pos {
            Some(_) => POSITION_INTERVAL.saturating_sub(last_flush.elapsed()),
            None => Duration::from_secs(3600),
        };
        let mut alive = true;
        select! {
            recv(r) -> msg => match msg {
                Ok(env) => {
                    alive = slint::invoke_from_event_loop(move || {
                        controller::dispatch(move |c| c.on_response(env))
                    })
                    .is_ok();
                }
                Err(_) => resp_rx = None,
            },
            recv(p) -> msg => match msg {
                Ok(ev @ PlayerEvent::Position { .. }) => pending_pos = Some(ev),
                Ok(ev) => {
                    // keep ordering: flush the latest position first
                    if let Some(pos) = pending_pos.take() {
                        alive &= post_event(pos);
                        last_flush = Instant::now();
                    }
                    alive &= post_event(ev);
                }
                Err(_) => player_rx = None,
            },
            default(timeout) => {}
        }
        if pending_pos.is_some() && last_flush.elapsed() >= POSITION_INTERVAL {
            if let Some(pos) = pending_pos.take() {
                alive &= post_event(pos);
            }
            last_flush = Instant::now();
        }
        if !alive {
            break; // event loop is gone
        }
    }
}
