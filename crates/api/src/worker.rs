//! Background worker threads serving [`Request`]s from the UI.
//!
//! Requests are routed by a lightweight dispatcher into isolated pools so slow
//! library / explore / interactive sign-in work never starves stream resolution.

use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::{unbounded, Receiver, Sender};
use ytm_core::{Envelope, Request, Response};

use crate::YtMusic;

const WORKER_STACK_BYTES: usize = 1024 * 1024;
/// Workers for background prefetches (`Request::Stream`): one at a time, so
/// prefetches never compete with the track the user is waiting on for
/// bandwidth / CPU (they shared one warm yt_dlp slot anyway).
const STREAM_WORKERS: usize = 1;
/// Workers reserved for the track the user is waiting on
/// (`Request::StreamNow` / `Request::StreamRefresh`), so a Play click never
/// queues behind hover / page / upcoming-track prefetches.
const URGENT_STREAM_WORKERS: usize = 2;

fn spawn_pool(
    prefix: &str,
    count: usize,
    api: &Arc<YtMusic>,
    rx: &Receiver<Envelope<Request>>,
    tx: &Sender<Envelope<Response>>,
    handles: &mut Vec<JoinHandle<()>>,
) {
    for i in 0..count {
        let (api, rx, tx) = (api.clone(), rx.clone(), tx.clone());
        match std::thread::Builder::new()
            .name(format!("{prefix}-{i}"))
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                for Envelope { id, body } in rx.iter() {
                    let body = api.handle(body);
                    if let Response::Error { message } = &body {
                        log::warn!("request {id} failed: {message}");
                    }
                    if tx.send(Envelope { id, body }).is_err() {
                        break;
                    }
                }
            }) {
            Ok(h) => handles.push(h),
            Err(e) => log::error!("cannot spawn {prefix}-{i}: {e}"),
        }
    }
}

/// Spawn worker pools behind a lightweight router thread:
/// - `Request::CancelSignIn`: cancels immediately on the router thread and replies `Done`.
/// - `Request::Stream` (prefetch): 1 stream worker (`ytm-stream-0`).
/// - `Request::StreamNow` / `Request::StreamRefresh` (track the user waits on):
///   2 priority workers (`ytm-stream-now-0..1`).
/// - `Request::SignInGoogle` / `Request::SignIn`: 1 dedicated auth worker (`ytm-auth-0`).
/// - All other requests: `n.max(2)` browse workers (`ytm-api-0..`).
///
/// All threads exit cleanly when `rx` is disconnected or `tx` is dropped.
pub fn spawn_workers(
    api: Arc<YtMusic>,
    n: usize,
    rx: Receiver<Envelope<Request>>,
    tx: Sender<Envelope<Response>>,
) -> Vec<JoinHandle<()>> {
    let browse_count = n.max(2);
    let (browse_tx, browse_rx) = unbounded::<Envelope<Request>>();
    let (stream_tx, stream_rx) = unbounded::<Envelope<Request>>();
    let (urgent_tx, urgent_rx) = unbounded::<Envelope<Request>>();
    let (auth_tx, auth_rx) = unbounded::<Envelope<Request>>();

    let mut handles = Vec::with_capacity(browse_count + STREAM_WORKERS + URGENT_STREAM_WORKERS + 2);
    spawn_pool("ytm-api", browse_count, &api, &browse_rx, &tx, &mut handles);
    spawn_pool("ytm-stream", STREAM_WORKERS, &api, &stream_rx, &tx, &mut handles);
    spawn_pool("ytm-stream-now", URGENT_STREAM_WORKERS, &api, &urgent_rx, &tx, &mut handles);
    spawn_pool("ytm-auth", 1, &api, &auth_rx, &tx, &mut handles);

    // Drop the local receiver copies so workers exit as soon as the router
    // thread exits and drops the sender halves.
    drop(browse_rx);
    drop(stream_rx);
    drop(urgent_rx);
    drop(auth_rx);

    match std::thread::Builder::new()
        .name("ytm-router".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            for env in rx.iter() {
                match &env.body {
                    Request::CancelSignIn => {
                        api.cancel_sign_in();
                        if tx
                            .send(Envelope {
                                id: env.id,
                                body: Response::Done { created_id: None },
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Request::SetQuality(_) | Request::ClearStreamCache => {
                        let body = api.handle(env.body);
                        if tx
                            .send(Envelope {
                                id: env.id,
                                body,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Request::Stream { .. } | Request::DownloadStream { .. } => {
                        if stream_tx.send(env).is_err() {
                            break;
                        }
                    }
                    Request::StreamNow { .. } | Request::StreamRefresh { .. } => {
                        if urgent_tx.send(env).is_err() {
                            break;
                        }
                    }
                    Request::SignInGoogle => {
                        api.cancel_sign_in();
                        if auth_tx.send(env).is_err() {
                            break;
                        }
                    }
                    Request::SignIn { .. } => {
                        if auth_tx.send(env).is_err() {
                            break;
                        }
                    }
                    _ => {
                        if browse_tx.send(env).is_err() {
                            break;
                        }
                    }
                }
            }
        }) {
        Ok(h) => handles.push(h),
        Err(e) => log::error!("cannot spawn ytm-router: {e}"),
    }

    handles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[test]
    fn workers_answer_and_exit() {
        let api = Arc::new(YtMusic::new(Config::default()).unwrap());
        let (qtx, qrx) = crossbeam_channel::unbounded();
        let (rtx, rrx) = crossbeam_channel::unbounded();
        let handles = spawn_workers(api, 2, qrx, rtx);
        // 2 browse + 1 prefetch + 2 urgent stream + 1 auth + 1 router = 7
        assert_eq!(handles.len(), 7);

        // Browse pool: auth check fails immediately with no network.
        qtx.send(Envelope {
            id: 7,
            body: Request::History,
        })
        .unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 7);
        assert!(matches!(resp.body, Response::Error { .. }));

        // CancelSignIn is answered immediately on the router thread.
        qtx.send(Envelope {
            id: 8,
            body: Request::CancelSignIn,
        })
        .unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 8);
        assert_eq!(resp.body, Response::Done { created_id: None });

        // StreamRefresh with invalid video_id routes through stream pool without network.
        qtx.send(Envelope {
            id: 9,
            body: Request::StreamRefresh {
                video_id: "bad id".into(),
            },
        })
        .unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 9);
        assert!(matches!(resp.body, Response::Error { .. }));

        // SetQuality is answered immediately on the router thread.
        qtx.send(Envelope {
            id: 10,
            body: Request::SetQuality(ytm_core::StreamQuality::High),
        })
        .unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 10);
        assert_eq!(resp.body, Response::Done { created_id: None });

        qtx.send(Envelope { id: 11, body: Request::ClearStreamCache }).unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 11);
        assert_eq!(resp.body, Response::Done { created_id: None });

        drop(qtx);
        for h in handles {
            h.join().unwrap();
        }
    }
}
