//! Evidence from the pinned HTTP writer. See qualification/connection-reuse.md.
use hyper::body::{Body, Bytes, Frame, SizeHint};
use std::{
    fmt,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

/// Evidence retained when a native send future is dropped or completes.
/// Start with `SendProgress::default()` for each independent call. Reuse it
/// across explicit redirect steps to include every request in the chain.
#[derive(Default)]
pub struct SendProgress {
    framing_started: Arc<AtomicBool>,
}

impl fmt::Debug for SendProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendProgress").finish_non_exhaustive()
    }
}

impl SendProgress {
    /// Whether any tracked request could have been written. False means no
    /// HTTP request bytes were sent. DNS, TCP, CONNECT and TLS setup can still
    /// have taken place. True gives no assurance of receipt or completion.
    ///
    /// True can become false if the connection discards a queued request
    /// before writing it. Once false, the answer stays false unless you
    /// start another send with this handle. The mutable borrow ensures that
    /// any send future using the handle has completed or been dropped.
    pub fn may_have_been_sent(&mut self) -> bool {
        // The connection task can still own a queued request when its caller
        // drops the future. Only sole ownership rules out a later write.
        Arc::get_mut(&mut self.framing_started).is_none_or(|started| *started.get_mut())
    }

    pub(super) fn observe(&self, body: reqwest::Body) -> reqwest::Body {
        reqwest::Body::wrap(ObservedBody {
            body,
            framing_started: self.framing_started.clone(),
        })
    }
}

struct ObservedBody {
    body: reqwest::Body,
    framing_started: Arc<AtomicBool>,
}

impl Body for ObservedBody {
    type Data = Bytes;
    type Error = reqwest::Error;

    fn is_end_stream(&self) -> bool {
        // Hyper checks this even for an empty body before writing the head.
        self.framing_started.store(true, Ordering::Relaxed);
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
}

#[cfg(test)]
mod recovery;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_body_can_outlive_the_send_future() {
        let mut progress = SendProgress::default();
        let body = progress.observe(reqwest::Body::default());
        assert_eq!(body.size_hint().exact(), Some(0));
        assert!(progress.may_have_been_sent());
        assert_eq!(format!("{progress:?}"), "SendProgress { .. }");
        drop(body);
        assert!(!progress.may_have_been_sent());

        let body = progress.observe(reqwest::Body::default());
        assert!(body.is_end_stream());
        drop(body);
        assert!(progress.may_have_been_sent());
    }
}
