//! Background worker threads serving [`Request`]s from the UI.

use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};
use ytm_core::{Envelope, Request, Response};

use crate::YtMusic;

/// Spawn `n` (at least 1) worker threads. Each takes an [`Envelope<Request>`]
/// from `rx`, runs it with [`YtMusic::handle`] and sends the response with the
/// same id to `tx`. Workers exit when `rx` is disconnected or `tx` is dropped.
pub fn spawn_workers(
    api: Arc<YtMusic>,
    n: usize,
    rx: Receiver<Envelope<Request>>,
    tx: Sender<Envelope<Response>>,
) -> Vec<JoinHandle<()>> {
    (0..n.max(1))
        .filter_map(|i| {
            let (api, rx, tx) = (api.clone(), rx.clone(), tx.clone());
            std::thread::Builder::new()
                .name(format!("ytm-api-{i}"))
                .stack_size(512 * 1024)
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
                })
                .map_err(|e| log::error!("cannot spawn api worker: {e}"))
                .ok()
        })
        .collect()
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
        assert_eq!(handles.len(), 2);
        // Needs no network: auth check fails immediately.
        qtx.send(Envelope {
            id: 7,
            body: Request::History,
        })
        .unwrap();
        let resp = rrx.recv().unwrap();
        assert_eq!(resp.id, 7);
        assert!(matches!(resp.body, Response::Error { .. }));
        drop(qtx);
        for h in handles {
            h.join().unwrap();
        }
    }
}
