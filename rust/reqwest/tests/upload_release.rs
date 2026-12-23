//! What an upload leaves behind when its call ends, over loopback. The peer
//! decides how much it reads, and a stalled peer reads nothing until the client
//! has let go of the upload. Waits are bounded only so that a failure ends.
#[allow(dead_code)]
mod support;
use dynamic_openapi_client::transport::{BodyState, PreparedRequest, UploadState};
use dynamic_openapi_client::{Cancellation, Document, Header, Limits, Outcome};
use dynamic_openapi_client_reqwest::{Client, SendProgress, advanced, tls::Certificate};
use std::{
    net::SocketAddr,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use support::{PoolEvents, Socket, bounded, tls_config};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{Semaphore, mpsc},
    task::{AbortHandle, JoinHandle},
};
use tokio_rustls::TlsAcceptor;

/// More than loopback sockets buffer, so a stalled peer blocks the client.
const LENGTH: usize = 16 * 1024 * 1024;
/// What a peer reads before it stalls or answers.
const READ: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_secs(120);
const PARTIAL: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial";
const EARLY: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nearly";

fn byte(position: usize) -> u8 {
    (position % 251) as u8
}

struct Peer {
    listener: TcpListener,
    tls: bool,
    /// Send TLS session tickets, as servers do. A client that closes before it
    /// reads them resets the connection, and on macOS a stalled peer can miss a
    /// reset, so a test that waits for its peer to see the close sends none.
    tickets: bool,
}
impl Peer {
    fn listen(tls: bool) -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(8192).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(64).unwrap();
        Self {
            listener,
            tls,
            tickets: false,
        }
    }
    fn request(&self, length: usize) -> (PreparedRequest, Weak<[u8]>) {
        let scheme = if self.tls { "https" } else { "http" };
        let origin = format!("{scheme}://{}", self.listener.local_addr().unwrap());
        let source = serde_json::json!({
            "openapi": "3.1.0", "info": {"title": "uploads", "version": "1"},
            "servers": [{"url": origin}],
            "paths": {"/": {"post": {"operationId": "upload",
                "requestBody": {"content": {"application/octet-stream": {}}},
                "responses": {"200": {"description": "ok"}}}}}
        });
        let limits = Limits {
            body_bytes: LENGTH,
            ..Limits::default()
        };
        let document = Document::parse(source.to_string(), None, limits).unwrap();
        let upload: Arc<[u8]> = (0..length).map(byte).collect();
        let live = Arc::downgrade(&upload);
        let request = document.operation_id("upload").unwrap().request();
        (request.raw_body(upload).prepare().unwrap(), live)
    }
    async fn accept(&self) -> Connection {
        let (stream, from) = bounded(self.listener.accept()).await.unwrap();
        let stream: Box<dyn Socket> = if self.tls {
            let mut config = tls_config();
            if !self.tickets {
                config.send_tls13_tickets = 0;
            }
            let acceptor = TlsAcceptor::from(Arc::new(config));
            Box::new(bounded(acceptor.accept(stream)).await.unwrap())
        } else {
            Box::new(stream)
        };
        let mut connection = Connection {
            stream,
            from,
            read: 0,
        };
        connection.head().await;
        connection
    }
    /// The next connection to arrive is this one, so no call opened another.
    async fn no_other_connection(&self) {
        let own = TcpStream::connect(self.listener.local_addr().unwrap())
            .await
            .unwrap();
        let (_, from) = bounded(self.listener.accept()).await.unwrap();
        assert_eq!(from, own.local_addr().unwrap());
    }
}

struct Connection {
    stream: Box<dyn Socket>,
    /// The client's end.
    from: SocketAddr,
    /// Upload bytes read from the current request.
    read: usize,
}
impl Connection {
    async fn head(&mut self) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(bounded(self.stream.read_u8()).await.unwrap());
        }
        assert!(head.starts_with(b"POST / HTTP/1.1\r\n"));
        self.read = 0;
    }
    /// Read up to this position, or to the end of the connection.
    async fn read_to(&mut self, position: usize) -> usize {
        let mut buffer = vec![0; READ];
        while self.read < position {
            let room = buffer.len().min(position - self.read);
            match bounded(self.stream.read(&mut buffer[..room])).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut sent = buffer[..n].iter().zip(self.read..);
                    assert!(sent.all(|(&got, at)| got == byte(at)));
                    self.read += n;
                }
            }
        }
        self.read
    }
    async fn write(&mut self, bytes: &[u8]) {
        bounded(self.stream.write_all(bytes)).await.unwrap();
        bounded(self.stream.flush()).await.unwrap();
    }
}

fn client(tls: bool) -> Client {
    let builder = Client::builder().timeout(DEADLINE);
    let ca = || Certificate::from_pem(include_bytes!("fixtures/ca.pem")).unwrap();
    let builder = if tls {
        builder.add_root_certificate(ca())
    } else {
        builder
    };
    builder.build().unwrap()
}

struct Offers(mpsc::UnboundedSender<usize>);
impl advanced::ResponseObserver for Offers {
    async fn chunk(&mut self, _: u16, _: &[Header], bytes: &[u8]) -> bool {
        self.0.send(bytes.len()).is_ok()
    }
}

struct Call {
    task: JoinHandle<Outcome>,
    token: Cancellation,
    offers: mpsc::UnboundedReceiver<usize>,
}
/// Start a call that offers its response bytes as they arrive.
fn call(client: &Client, request: PreparedRequest) -> Call {
    let (offer, offers) = mpsc::unbounded_channel();
    let token = Cancellation::default();
    let (client, cancellation) = (client.clone(), token.clone());
    let task = tokio::spawn(async move {
        let (mut progress, mut offers) = (SendProgress::default(), Offers(offer));
        advanced::execute_tracked_observed(
            &client,
            &request,
            cancellation,
            &mut progress,
            &mut offers,
        )
        .await
    });
    Call {
        task,
        token,
        offers,
    }
}
/// Start a call that only returns its response at the end.
fn unobserved_call(client: &Client, request: PreparedRequest) -> Call {
    let token = Cancellation::default();
    let (client, cancellation) = (client.clone(), token.clone());
    let task =
        tokio::spawn(async move { advanced::execute(&client, &request, cancellation).await });
    let (_, offers) = mpsc::unbounded_channel();
    Call {
        task,
        token,
        offers,
    }
}

#[derive(Clone, Copy, Debug)]
enum Ending {
    Cancelled,
    Deadline,
    Dropped,
}
const ENDINGS: [Ending; 3] = [Ending::Cancelled, Ending::Deadline, Ending::Dropped];

/// End the call, and drop its client. A dropped call has no outcome.
async fn end(call: Call, client: Client, ending: Ending) -> Option<Outcome> {
    match ending {
        Ending::Cancelled => call.token.cancel(),
        Ending::Deadline => {
            tokio::time::pause();
            tokio::time::advance(DEADLINE + Duration::from_secs(1)).await;
            tokio::time::resume();
        }
        Ending::Dropped => call.task.abort(),
    }
    let outcome = bounded(call.task).await;
    drop(client);
    match ending {
        Ending::Dropped => {
            assert!(outcome.unwrap_err().is_cancelled());
            None
        }
        _ => Some(outcome.unwrap()),
    }
}

/// Nothing on the client's side holds the upload any more.
async fn let_go(upload: &Weak<[u8]>) {
    bounded(async {
        while upload.strong_count() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// Whether the client's end of a connection is open in this process, as the
/// system lists it, whatever the peer has or has not noticed.
fn client_socket_is_open(from: SocketAddr) -> bool {
    if cfg!(target_os = "linux") {
        // An end that is closed but not yet finished is listed without an inode.
        let local = format!("0100007F:{:04X}", from.port());
        let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
        table.lines().any(|row| {
            let row: Vec<_> = row.split_whitespace().collect();
            row[1] == local && row[9] != "0"
        })
    } else {
        let process = std::process::id().to_string();
        let mut list = std::process::Command::new("lsof");
        let listed = list.args(["-nP", "-a", "-p", &process, "-iTCP"]).output();
        let listed = String::from_utf8(listed.unwrap().stdout).unwrap();
        listed.contains(&format!("{from}->"))
    }
}

/// The client closes its end within a second of its call ending.
async fn client_closes(from: SocketAddr) {
    let ended = Instant::now();
    loop {
        // Turns for the connection to act on the end of its call.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        let asked = ended.elapsed();
        if !client_socket_is_open(from) {
            return;
        }
        assert!(asked < Duration::from_secs(1), "the client's end is open");
    }
}

async fn an_ended_call_lets_go(tls: bool, tickets: bool) {
    // Windows lists no owner for a socket that this test could rely on.
    let listed = cfg!(any(target_os = "linux", target_os = "macos"));
    for ending in ENDINGS {
        for answered in [false, true] {
            println!("{ending:?}, answered {answered}");
            let mut peer = Peer::listen(tls);
            peer.tickets = tickets;
            let client = client(tls);
            let (request, upload) = peer.request(LENGTH);
            let mut call = call(&client, request);
            let mut connection = peer.accept().await;
            assert_eq!(connection.read_to(READ).await, READ);
            if answered {
                connection.write(PARTIAL).await;
                assert_eq!(bounded(call.offers.recv()).await, Some(7));
            }
            assert!(!listed || client_socket_is_open(connection.from));
            let outcome = end(call, client, ending).await;
            if listed {
                client_closes(connection.from).await;
            }
            let_go(&upload).await;
            if !(tickets && cfg!(target_os = "macos")) {
                assert!(connection.read_to(LENGTH).await < LENGTH);
            }
            peer.no_other_connection().await;
            if let Some(outcome) = outcome {
                assert!(outcome.error().is_some());
                assert_eq!(outcome.upload(), UploadState::Incomplete);
                assert_eq!(outcome.status(), answered.then_some(200));
                if answered {
                    assert_eq!(outcome.raw(), Some(&b"partial"[..]));
                    assert_eq!(outcome.body_state(), Some(BodyState::Failed));
                }
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_ended_call_lets_go_of_an_upload_its_peer_stopped_reading() {
    an_ended_call_lets_go(false, false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_ended_call_lets_go_of_an_upload_its_peer_stopped_reading_over_tls() {
    an_ended_call_lets_go(true, false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_ended_call_lets_go_of_an_upload_its_ticket_sending_peer_stopped_reading() {
    an_ended_call_lets_go(true, true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_ended_call_stops_an_upload_its_peer_is_still_reading() {
    for ending in ENDINGS {
        let peer = Peer::listen(false);
        let client = client(false);
        let (request, upload) = peer.request(LENGTH);
        let call = call(&client, request);
        let mut connection = peer.accept().await;
        assert_eq!(connection.read_to(LENGTH / 4).await, LENGTH / 4);
        end(call, client, ending).await;
        assert!(connection.read_to(LENGTH).await < LENGTH);
        let_go(&upload).await;
        peer.no_other_connection().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_early_refusal_or_closing_response_ends_the_upload() {
    for (tls, response, status) in [
        (
            false,
            &b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 5\r\n\r\nearly"[..],
            413,
        ),
        (
            true,
            b"HTTP/1.1 503 Unavailable\r\nContent-Length: 5\r\n\r\nearly",
            503,
        ),
        (
            false,
            b"HTTP/1.1 200 OK\r\nConnection: x, Close\r\nContent-Length: 5\r\n\r\nearly",
            200,
        ),
        (
            false,
            b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nearly",
            200,
        ),
    ] {
        let peer = Peer::listen(tls);
        let client = client(tls);
        let (request, upload) = peer.request(LENGTH);
        let call = call(&client, request);
        let mut connection = peer.accept().await;
        assert_eq!(connection.read_to(READ).await, READ);
        connection.write(response).await;
        let outcome = bounded(call.task).await.unwrap();
        assert!(outcome.error().is_none(), "{outcome:?}");
        assert_eq!(outcome.status(), Some(status));
        assert_eq!(outcome.raw(), Some(&b"early"[..]));
        assert_eq!(outcome.body_state(), Some(BodyState::Complete));
        assert_eq!(outcome.upload(), UploadState::Incomplete);
        let_go(&upload).await;
        assert!(connection.read_to(LENGTH).await < LENGTH);
        peer.no_other_connection().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_early_success_lasts_until_its_upload_is_delivered() {
    let events = PoolEvents::new();
    let _trace = tracing::subscriber::set_default(events.clone());
    let peer = Peer::listen(false);
    let client = client(false);
    let (request, upload) = peer.request(LENGTH);
    let mut first = call(&client, request);
    let mut connection = peer.accept().await;
    assert_eq!(connection.read_to(READ).await, READ);
    // Each piece reaches the observer while the upload is held.
    connection
        .write(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nea\r\n")
        .await;
    assert_eq!(bounded(first.offers.recv()).await, Some(2));
    connection.write(b"3\r\nrly\r\n").await;
    assert_eq!(bounded(first.offers.recv()).await, Some(3));
    connection.write(b"0\r\n\r\n").await;
    // The response is complete, and only the upload keeps the call open.
    assert_eq!(connection.read_to(LENGTH / 4).await, LENGTH / 4);
    assert!(!first.task.is_finished());
    assert_eq!(connection.read_to(LENGTH).await, LENGTH);
    let outcome = bounded(first.task).await.unwrap();
    assert!(outcome.error().is_none(), "{outcome:?}");
    assert_eq!(outcome.raw(), Some(&b"early"[..]));
    assert_eq!(outcome.upload(), UploadState::Unknown);
    let_go(&upload).await;

    // The connection is as good as after any other call.
    events.wait("pooling idle connection", 1).await;
    let (request, _) = peer.request(10);
    let second = call(&client, request);
    connection.head().await;
    assert_eq!(connection.read_to(10).await, 10);
    connection.write(EARLY).await;
    assert!(bounded(second.task).await.unwrap().error().is_none());
    peer.no_other_connection().await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_early_success_is_kept_when_its_upload_cannot_finish() {
    for observed in [false, true] {
        for ending in [Some(Ending::Cancelled), Some(Ending::Deadline), None] {
            let peer = Peer::listen(false);
            let client = client(false);
            let (request, upload) = peer.request(LENGTH);
            let start = if observed { call } else { unobserved_call };
            let call = start(&client, request);
            let mut connection = peer.accept().await;
            assert_eq!(connection.read_to(READ).await, READ);
            connection.write(EARLY).await;
            // This is more than the sockets hold, so the client was still writing
            // after the response arrived, and it reads before it writes.
            assert_eq!(connection.read_to(LENGTH / 2).await, LENGTH / 2);
            let outcome = match ending {
                Some(ending) => end(call, client, ending).await.unwrap(),
                // The peer closes without having said that it would.
                None => {
                    drop(connection);
                    bounded(call.task).await.unwrap()
                }
            };
            let_go(&upload).await;
            assert!(outcome.error().is_none(), "{outcome:?}");
            assert_eq!(outcome.host_error_detail(), None);
            let cancelled = matches!(ending, Some(Ending::Cancelled));
            assert_eq!(outcome.cancelled(), cancelled);
            assert_eq!(outcome.status(), Some(200));
            assert_eq!(outcome.raw(), Some(&b"early"[..]));
            assert_eq!(outcome.body_state(), Some(BodyState::Complete));
            assert_eq!(outcome.upload(), UploadState::Incomplete);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_early_redirect_can_be_followed_whether_or_not_its_upload_finished() {
    for finished in [false, true] {
        let events = PoolEvents::new();
        let _trace = tracing::subscriber::set_default(events.clone());
        let peer = Peer::listen(false);
        let client = client(false);
        let (request, _) = peer.request(LENGTH);
        let first = unobserved_call(&client, request.clone());
        let mut connection = peer.accept().await;
        assert_eq!(connection.read_to(READ).await, READ);
        connection
            .write(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /\r\nContent-Length: 0\r\n\r\n")
            .await;
        assert_eq!(connection.read_to(LENGTH / 2).await, LENGTH / 2);
        assert!(!first.task.is_finished());
        let (outcome, upload) = if finished {
            assert_eq!(connection.read_to(LENGTH).await, LENGTH);
            (bounded(first.task).await.unwrap(), UploadState::Unknown)
        } else {
            let outcome = end(first, client.clone(), Ending::Deadline).await;
            (outcome.unwrap(), UploadState::Incomplete)
        };
        assert!(outcome.error().is_none(), "{outcome:?}");
        assert_eq!(outcome.status(), Some(307));
        assert_eq!(outcome.upload(), upload);
        // The client sent nothing to the new target itself.
        let next = request.follow_redirect(&outcome).unwrap().unwrap();
        if finished {
            events.wait("pooling idle connection", 1).await;
        }
        let second = call(&client, next);
        let mut connection = if finished {
            connection.head().await;
            connection
        } else {
            peer.accept().await
        };
        assert_eq!(connection.read_to(LENGTH).await, LENGTH);
        connection.write(EARLY).await;
        assert_eq!(bounded(second.task).await.unwrap().status(), Some(200));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_host_limit_on_calls_bounds_what_ended_calls_still_hold() {
    const LIMIT: usize = 3;
    const CALLS: usize = 9;
    let peer = Peer::listen(false);
    let client = client(false);
    let limit = Arc::new(Semaphore::new(LIMIT));
    let (mut uploads, mut stalled) = (Vec::new(), Vec::new());
    for index in 0..CALLS {
        // With the limit reached, only an ended call admits another.
        if let Some(oldest) = index.checked_sub(LIMIT) {
            let (connection, token, task): &mut (Connection, Cancellation, AbortHandle) =
                &mut stalled[oldest];
            match oldest % 3 {
                0 => token.cancel(),
                1 => task.abort(),
                _ => {
                    let refusal = b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 0\r\n\r\n";
                    connection.write(refusal).await;
                }
            }
        }
        let permit = bounded(limit.clone().acquire_owned()).await.unwrap();
        let (request, upload) = peer.request(LENGTH);
        uploads.push(upload);
        let Call { task, token, .. } = call(&client, request);
        let abort = task.abort_handle();
        tokio::spawn(async move {
            let _ = task.await;
            drop(permit);
        });
        let mut connection = peer.accept().await;
        let live = uploads.iter().filter(|u| u.strong_count() > 0).count();
        assert!(live <= LIMIT, "{live} uploads held at call {index}");
        assert_eq!(connection.read_to(READ).await, READ);
        stalled.push((connection, token, abort));
    }
    // Three calls outlast the rest. One is delivered whole after the others end.
    stalled[CALLS - 2].1.cancel();
    stalled[CALLS - 3].1.cancel();
    for upload in &uploads[..CALLS - 1] {
        let_go(upload).await;
    }
    let (last, ..) = stalled.last_mut().unwrap();
    assert_eq!(last.read_to(LENGTH).await, LENGTH);
    last.write(EARLY).await;
    let_go(&uploads[CALLS - 1]).await;
    for (connection, ..) in &mut stalled[..CALLS - 1] {
        assert!(connection.read_to(LENGTH).await < LENGTH);
    }
    drop(bounded(limit.acquire_many(LIMIT as u32)).await.unwrap());
    peer.no_other_connection().await;
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_of_every_frame_shape_arrive_whole_on_one_connection() {
    const FRAME: usize = 128 * 1024;
    for tls in [false, true] {
        let events = PoolEvents::new();
        let _trace = tracing::subscriber::set_default(events.clone());
        let peer = Peer::listen(tls);
        let client = client(tls);
        let mut connection = None;
        for (index, length) in [
            1,
            FRAME,
            FRAME + 1,
            FRAME + 2,
            2 * FRAME,
            2 * FRAME + 1,
            3 * FRAME,
            3 * FRAME + 1,
            3 * FRAME + 2,
            LENGTH,
        ]
        .into_iter()
        .enumerate()
        {
            let (request, _) = peer.request(length);
            let call = call(&client, request);
            let connection = match &mut connection {
                None => connection.insert(peer.accept().await),
                Some(connection) => {
                    connection.head().await;
                    connection
                }
            };
            assert_eq!(connection.read_to(length).await, length);
            connection.write(EARLY).await;
            let outcome = bounded(call.task).await.unwrap();
            assert!(outcome.error().is_none(), "{outcome:?}");
            assert_eq!(outcome.upload(), UploadState::Unknown);
            events.wait("pooling idle connection", index + 1).await;
        }
        peer.no_other_connection().await;
    }
}
