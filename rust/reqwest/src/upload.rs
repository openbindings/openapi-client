//! Request bodies that a call can take back from its connection.
//!
//! Hyper flushes what it has buffered before it closes a connection, so a peer
//! that stops reading could hold an upload long after its call ended. A request
//! body that fails ends the connection at once, without that flush. An upload
//! therefore reaches hyper in pieces, and fails once its call ends.
//! See qualification/connection-reuse.md.
use bytes::Bytes;
use dynamic_openapi_client::transport::UploadState;
use hyper::body::{Body, Frame, SizeHint};
use std::{
    error::Error,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
};

/// The most of an upload in one frame. A smaller body is sent whole.
const PIECE: usize = 128 * 1024;
/// The most of an upload the connection holds at a time. Hyper keeps asking for
/// the next frame during a blocked write only while less than 417,792 bytes,
/// head included, wait in its buffer.
const HELD: usize = 3 * PIECE;

#[derive(Default)]
struct State {
    /// The call ended, so the connection gets nothing more.
    ended: bool,
    /// How much the connection holds and has not written.
    held: usize,
    /// The connection took the last byte.
    taken: bool,
    /// The connection dropped the body.
    released: bool,
    connection: Option<Waker>,
    caller: Option<Waker>,
    /// The ended call's wait for its response. Hyper starts a flushing close
    /// when that wait is dropped, so it lasts until the body has failed.
    response: Option<Box<dyn Send>>,
}

type Shared = Arc<Mutex<State>>;

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The caller's side of an upload.
pub(super) struct Upload(Shared);

impl Upload {
    /// The request body for these bytes, and control of it when they exceed one
    /// piece. A smaller body leaves the caller's hands in a single write.
    pub fn new(bytes: &Arc<[u8]>) -> (reqwest::Body, Option<Self>) {
        if bytes.len() <= PIECE {
            return (Bytes::from_owner(bytes.clone()).into(), None);
        }
        let state = Shared::default();
        let body = Frames {
            bytes: bytes.clone(),
            next: 0,
            state: state.clone(),
        };
        (reqwest::Body::wrap(body), Some(Self(state)))
    }

    /// Wait until the connection has the whole body or has ended.
    async fn released(&self) {
        std::future::poll_fn(|cx| {
            let mut state = lock(&self.0);
            if state.released {
                return Poll::Ready(());
            }
            state.caller = Some(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }
}

/// One call's hold on its response and upload. Dropping it, however the call
/// ended, withdraws whatever the connection has not taken.
pub(super) struct Call<F: Send + 'static> {
    response: Option<F>,
    upload: Option<Upload>,
}

impl<F: Future + Unpin + Send + 'static> Call<F> {
    pub fn new(response: F, upload: Option<Upload>) -> Self {
        Self {
            response: Some(response),
            upload,
        }
    }

    pub async fn response(&mut self) -> F::Output {
        self.response.as_mut().expect("held until drop").await
    }

    /// Wait for the rest of the upload, if any.
    pub fn uploaded(&self) -> impl Future<Output = ()> {
        let upload = self.upload.as_ref();
        async move {
            if let Some(upload) = upload {
                upload.released().await;
            }
        }
    }

    /// End the call. The upload is known to be incomplete when the connection
    /// never took its last byte. Otherwise its fate is unknown.
    pub fn end(self) -> UploadState {
        if let Some(Upload(shared)) = &self.upload {
            let mut state = lock(shared);
            state.ended = true;
            if !state.taken {
                return UploadState::Incomplete;
            }
        }
        UploadState::Unknown
    }
}

impl<F: Send + 'static> Drop for Call<F> {
    fn drop(&mut self) {
        let Some(Upload(shared)) = &self.upload else {
            return;
        };
        let mut state = lock(shared);
        state.ended = true;
        // Before its first wait on the body, the connection has yet to see the
        // request or is about to ask for a frame. Neither needs the response.
        if let Some(connection) = state.connection.clone() {
            state.response = self.response.take().map(|wait| Box::new(wait) as _);
            drop(state);
            connection.wake();
        }
    }
}

/// The connection's side of an upload.
struct Frames {
    bytes: Arc<[u8]>,
    next: usize,
    state: Shared,
}

impl Body for Frames {
    type Data = Bytes;
    type Error = Box<dyn Error + Send + Sync>;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let shared = self.state.clone();
        let mut state = lock(&shared);
        if state.ended {
            return Poll::Ready(Some(Err("the call ended during its upload".into())));
        }
        let start = self.next;
        let left = self.bytes.len() - start;
        // Hyper drops the body once it has the last byte, and then nothing can
        // end a blocked write. So that byte waits until the rest is written,
        // and it is copied so that it cannot keep the whole body.
        let room = if left == 1 { 1 } else { HELD };
        if left > 0 && state.held >= room {
            state.connection = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let frame = match left {
            0 => return Poll::Ready(None),
            1 => {
                state.taken = true;
                self.next += 1;
                Bytes::copy_from_slice(&self.bytes[start..])
            }
            _ => {
                self.next += PIECE.min(left - 1);
                state.held += self.next - start;
                Bytes::from_owner(Piece {
                    bytes: self.bytes.clone(),
                    range: start..self.next,
                    state: shared.clone(),
                })
            }
        };
        Poll::Ready(Some(Ok(Frame::data(frame))))
    }

    fn is_end_stream(&self) -> bool {
        self.next == self.bytes.len()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact((self.bytes.len() - self.next) as u64)
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.released = true;
        if let Some(caller) = state.caller.take() {
            drop(state);
            caller.wake();
        }
    }
}

/// Part of an upload that reports when the connection has written it.
struct Piece {
    bytes: Arc<[u8]>,
    range: std::ops::Range<usize>,
    state: Shared,
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[self.range.clone()]
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.held -= self.range.len();
        // While it holds more, the connection already waits for its socket.
        if state.held == 0
            && let Some(connection) = state.connection.clone()
        {
            drop(state);
            connection.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(length: usize) -> (Frames, Shared) {
        let state = Shared::default();
        let body = Frames {
            bytes: (0..length).map(|n| n as u8).collect(),
            next: 0,
            state: state.clone(),
        };
        (body, state)
    }
    fn poll(body: &mut Frames) -> Poll<Option<Result<Bytes, String>>> {
        Pin::new(body)
            .poll_frame(&mut Context::from_waker(Waker::noop()))
            .map(|frame| {
                frame.map(|frame| {
                    frame
                        .map(|frame| frame.into_data().unwrap())
                        .map_err(|error| error.to_string())
                })
            })
    }

    fn piece(body: &mut Frames) -> Bytes {
        match poll(body) {
            Poll::Ready(Some(Ok(piece))) => piece,
            other => panic!("no piece: {other:?}"),
        }
    }

    #[test]
    fn a_connection_holds_so_much_at_a_time_and_the_last_byte_waits_for_the_rest() {
        let (mut body, state) = frames(HELD + 9);
        let mut held: Vec<_> = (0..HELD / PIECE).map(|_| piece(&mut body)).collect();
        assert!(held.iter().all(|piece| piece.len() == PIECE));
        assert!(poll(&mut body).is_pending());
        held.pop();
        held.push(piece(&mut body));
        assert_eq!(held.last().unwrap().len(), 8);
        while held.pop().is_some() {
            assert!(!lock(&state).taken);
            assert_eq!(poll(&mut body).is_pending(), !held.is_empty());
        }
        assert!(lock(&state).taken);
        assert!(body.is_end_stream());
        // The last byte keeps nothing else of the upload.
        assert_eq!(Arc::strong_count(&body.bytes), 1);
        let call = Call::new(std::future::pending::<()>(), Some(Upload(state)));
        assert_eq!(call.end(), UploadState::Unknown);
    }

    #[test]
    fn an_ended_call_gives_the_connection_an_error_in_place_of_the_rest() {
        for written in [false, true] {
            let (mut body, state) = frames(HELD + PIECE);
            let pieces: Vec<_> = (0..HELD / PIECE).map(|_| piece(&mut body)).collect();
            assert!(poll(&mut body).is_pending());
            // The wait for the response lasts as long as the body.
            let response = Arc::new(());
            let held = Arc::downgrade(&response);
            let wait = Box::pin(async move { drop(response) });
            let call = Call::new(wait, Some(Upload(state)));
            if written {
                drop(pieces);
            }
            assert_eq!(call.end(), UploadState::Incomplete);
            assert!(matches!(poll(&mut body), Poll::Ready(Some(Err(_)))));
            assert_eq!(held.strong_count(), 1);
            drop(body);
            assert_eq!(held.strong_count(), usize::from(!written));
        }
    }
}
