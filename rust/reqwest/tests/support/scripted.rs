//! A manually polled HTTP/1.1 connection for deterministic recovery tests.
use http::Uri;
use hyper::rt::{Executor, Read, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::{Connected, Connection};
use std::{
    future::{Future, Ready, ready},
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};
use tower::Service;

type Task = Pin<Box<dyn Future<Output = ()> + Send>>;
#[derive(Clone, Default)]
pub(super) struct ManualExecutor(Arc<Mutex<Vec<Task>>>);
impl<F: Future<Output = ()> + Send + 'static> Executor<F> for ManualExecutor {
    fn execute(&self, future: F) {
        self.0.lock().unwrap().push(Box::pin(future));
    }
}
impl ManualExecutor {
    pub(super) fn tick(&self) {
        let tasks = std::mem::take(&mut *self.0.lock().unwrap());
        let mut pending = Vec::new();
        let mut cx = Context::from_waker(Waker::noop());
        for mut task in tasks {
            if task.as_mut().poll(&mut cx).is_pending() {
                pending.push(task);
            }
        }
        self.0.lock().unwrap().extend(pending);
    }
    pub(super) fn tasks(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}
pub(super) fn drive<F: Future>(future: F, executor: &ManualExecutor) -> F::Output {
    let mut future = Box::pin(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        executor.tick();
    }
    panic!("scripted future did not complete after 100 deterministic polls");
}

#[derive(Default)]
pub(super) struct IoState {
    pub(super) closed: bool,
    pub(super) fail_next_write_after: Option<usize>,
    pub(super) request_buffer: Vec<u8>,
    pub(super) requests: Vec<Vec<u8>>,
    responses: Vec<u8>,
}
pub(super) struct ScriptedIo(Arc<Mutex<IoState>>);
impl Connection for ScriptedIo {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}
impl Read for ScriptedIo {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return Poll::Ready(Ok(()));
        }
        if state.responses.is_empty() {
            return Poll::Pending;
        }
        let count = buf.remaining().min(state.responses.len());
        buf.put_slice(&state.responses[..count]);
        state.responses.drain(..count);
        Poll::Ready(Ok(()))
    }
}
impl Write for ScriptedIo {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "scripted stale connection",
            )));
        }
        if let Some(limit) = state.fail_next_write_after.take() {
            let count = bytes.len().min(limit);
            state.request_buffer.extend_from_slice(&bytes[..count]);
            state.closed = true;
            return Poll::Ready(Ok(count));
        }
        state.request_buffer.extend_from_slice(bytes);
        while let Some(end) = state
            .request_buffer
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
        {
            let request: Vec<_> = state.request_buffer.drain(..end + 4).collect();
            state.requests.push(request);
            state
                .responses
                .extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
#[derive(Clone, Default)]
pub(super) struct ScriptedConnector(pub(super) Arc<Mutex<Vec<Arc<Mutex<IoState>>>>>);
impl Service<Uri> for ScriptedConnector {
    type Response = ScriptedIo;
    type Error = io::Error;
    type Future = Ready<Result<ScriptedIo, io::Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, _: Uri) -> Self::Future {
        let state = Arc::new(Mutex::new(IoState::default()));
        self.0.lock().unwrap().push(state.clone());
        ready(Ok(ScriptedIo(state)))
    }
}
