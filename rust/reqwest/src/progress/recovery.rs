#[path = "../../tests/support/scripted.rs"]
mod scripted;

use super::SendProgress;
use http::Request;
use http_body_util::BodyExt;
use hyper_util::client::legacy::Client;
use scripted::{ManualExecutor, ScriptedConnector, drive};
use std::task::{Context, Waker};

fn request(progress: &SendProgress) -> Request<reqwest::Body> {
    Request::post("http://fixture.invalid/item")
        .body(progress.observe(reqwest::Body::default()))
        .unwrap()
}

#[test]
fn dropping_during_recovery_preserves_evidence_of_any_write() {
    for (retry, partial_write) in [(true, false), (false, false), (true, true)] {
        let mut saw_write = false;
        for steps in 0..8 {
            let executor = ManualExecutor::default();
            let connector = ScriptedConnector::default();
            let client = Client::builder(executor.clone())
                .pool_idle_timeout(None)
                .pool_max_idle_per_host(1)
                .retry_canceled_requests(retry)
                .build(connector.clone());
            let first =
                drive(client.request(request(&SendProgress::default())), &executor).unwrap();
            drive(first.into_body().collect(), &executor).unwrap();
            executor.tick();
            assert_eq!(executor.tasks(), 1);
            let pooled = connector.0.lock().unwrap()[0].clone();

            let mut progress = SendProgress::default();
            let mut send = Box::pin(client.request(request(&progress)));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(send.as_mut().poll(&mut cx).is_pending());
            assert_eq!(connector.0.lock().unwrap().len(), 1);
            if partial_write {
                pooled.lock().unwrap().fail_next_write_after = Some(7);
            } else {
                pooled.lock().unwrap().closed = true;
            }
            // Alternate polls of the connection driver and the caller. Drop
            // before pickup, during recovery, or after the next write.
            for step in 0..steps {
                if step % 2 == 0 {
                    executor.tick();
                } else if send.as_mut().poll(&mut cx).is_ready() {
                    break;
                }
            }
            drop(send);
            let early = progress.may_have_been_sent();
            for _ in 0..10 {
                executor.tick();
            }
            let late = progress.may_have_been_sent();
            let connections = connector.0.lock().unwrap();
            let stale = pooled.lock().unwrap();
            assert_eq!(stale.requests.len(), 1, "only the warm-up finished here");
            let mut written = !stale.request_buffer.is_empty();
            if written {
                assert!(partial_write);
                assert_eq!(stale.request_buffer.len(), 7);
            }
            if let Some(replacement) = connections.get(1) {
                assert!(retry && !partial_write);
                assert_eq!(connections.len(), 2);
                let replacement = replacement.lock().unwrap();
                written =
                    !replacement.requests.is_empty() || !replacement.request_buffer.is_empty();
            }
            assert_eq!(
                late, written,
                "retry={retry} partial={partial_write} steps={steps}"
            );
            assert!(!late || early);
            saw_write |= written;
        }
        // At least one drop point must reach the replacement or partial write.
        assert_eq!(saw_write, retry || partial_write);
    }
}
