use dynamic_openapi_client::diagnostics::{Code, DiagnosticReason, LimitKind};
use dynamic_openapi_client::exact::Value;
use dynamic_openapi_client::transport::{
    BodyState, DispatchEvidence, Provenance, StreamLimit, UploadState,
};
use dynamic_openapi_client::{
    Cancellation, Credential, Document, Header, Limits, ParameterLocation,
};
use dynamic_openapi_client_reqwest::{
    Client, SendProgress, advanced, proxy::Proxy, tls::Certificate,
};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[derive(Debug)]
struct Captured {
    head: String,
    body: Vec<u8>,
}
async fn capture_head(stream: &mut (impl AsyncRead + Unpin)) -> String {
    let mut data = Vec::new();
    loop {
        let byte = stream.read_u8().await.unwrap();
        data.push(byte);
        assert!(data.len() < 32_768);
        if data.ends_with(b"\r\n\r\n") {
            return String::from_utf8(data).unwrap();
        }
    }
}
async fn capture(stream: &mut (impl AsyncRead + Unpin)) -> Captured {
    let head = capture_head(stream).await;
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    assert!(length < 2_000_000);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    Captured { head, body }
}
fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
async fn one_reply(bytes: Vec<u8>) -> (String, tokio::task::JoinHandle<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = capture(&mut stream).await;
        stream.write_all(&bytes).await.unwrap();
        request
    });
    (origin, task)
}
fn document(origin: &str, limit: usize, secure: bool) -> Document {
    let security = if secure {
        serde_json::json!([{"bearer":[]}])
    } else {
        serde_json::json!([])
    };
    let source = serde_json::json!({
        "openapi":"3.1.0", "info":{"title":"local test","version":"1"},
        "servers":[{"url":origin}],
        "components":{"securitySchemes":{"bearer":{"type":"http","scheme":"bearer"}}},
        "paths":{"/items/{id}":{"post":{"operationId":"run", "security":security,
            "parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"}},
                          {"in":"query","name":"q","schema":{"type":"string"}}],
            "requestBody":{"content":{"application/json":{"schema":{}}}},
            "responses":{"200":{"description":"ok"}}}}}
    });
    Document::parse(
        serde_json::to_vec(&source).unwrap(),
        None,
        Limits {
            body_bytes: limit,
            stream_bytes: limit,
            ..Limits::default()
        },
    )
    .unwrap()
}
fn prepared(doc: &Document) -> dynamic_openapi_client::transport::PreparedRequest {
    doc.operation_id("run")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"alpha")
        .prepare()
        .unwrap()
}
async fn execute(
    client: &Client,
    request: &dynamic_openapi_client::transport::PreparedRequest,
    cancel: Cancellation,
) -> dynamic_openapi_client::Outcome {
    tokio::time::timeout(
        Duration::from_secs(3),
        advanced::execute(client, request, cancel),
    )
    .await
    .expect("adapter did not finish")
}

#[tokio::test]
async fn request_framing_covers_empty_and_absent_content() {
    let doc = Document::parse(
        r#"{
            "openapi":"3.1.0", "info":{"title":"local test","version":"1"},
            "paths":{"/items":{
                "get":{"operationId":"list","responses":{"200":{"description":"ok"}}},
                "head":{"operationId":"head","responses":{"200":{"description":"ok"}}},
                "delete":{"operationId":"delete","responses":{"200":{"description":"ok"}}},
                "options":{"operationId":"options","responses":{"200":{"description":"ok"}}},
                "post":{"operationId":"create",
                    "requestBody":{"content":{"text/plain":{"schema":{"type":"string"}}}},
                    "responses":{"200":{"description":"ok"}}},
                "put":{"operationId":"replace",
                    "requestBody":{"required":true,"content":{"application/octet-stream":{}}},
                    "responses":{"200":{"description":"ok"}}},
                "patch":{"operationId":"patch","responses":{"200":{"description":"ok"}}}
            },"/archive":{
                "post":{"operationId":"archive","responses":{"200":{"description":"ok"}}},
                "put":{"operationId":"tag","responses":{"200":{"description":"ok"}}},
                "delete":{"operationId":"prune","parameters":[
                    {"in":"header","name":"Content-Length","required":true,"schema":{"type":"integer"}},
                    {"in":"header","name":"Accept-Encoding","required":true,"schema":{"type":"string"}}
                ],"responses":{"200":{"description":"ok"}}}
            }}
        }"#,
        None,
        Limits::default(),
    )
    .unwrap();
    let client = Client::new().unwrap();
    for (operation, method, path, body, length) in [
        ("list", "GET", "/items", None, None),
        ("head", "HEAD", "/items", None, None),
        ("delete", "DELETE", "/items", None, None),
        ("prune", "DELETE", "/archive", None, Some("0")),
        ("options", "OPTIONS", "/items", None, None),
        ("archive", "POST", "/archive", None, Some("0")),
        ("tag", "PUT", "/archive", None, Some("0")),
        ("patch", "PATCH", "/items", None, Some("0")),
        ("create", "POST", "/items", None, Some("0")),
        ("create", "POST", "/items", Some(b"".as_slice()), Some("0")),
        ("replace", "PUT", "/items", Some(b"".as_slice()), Some("0")),
        (
            "replace",
            "PUT",
            "/items",
            Some(b"\x00\xff".as_slice()),
            Some("2"),
        ),
    ] {
        let (origin, server) = one_reply(response("200 OK", "", b"")).await;
        let mut request = doc
            .operation_id(operation)
            .unwrap()
            .request()
            .base_url(&origin);
        if let Some(body) = body {
            request = request.raw_body(body);
        }
        assert_eq!(client.send(request).await.status(), Some(200));

        let received = server.await.unwrap();
        assert!(
            received
                .head
                .starts_with(&format!("{method} {path} HTTP/1.1\r\n"))
        );
        let mut headers = received
            .head
            .lines()
            .filter_map(|line| line.split_once(':'));
        let lengths: Vec<_> = headers
            .clone()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.trim())
            .collect();
        assert_eq!(lengths, length.as_slice(), "{}", received.head);
        assert!(
            !headers.any(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding")),
            "{}",
            received.head
        );
        assert_eq!(received.body, body.unwrap_or_default());
    }
}

#[tokio::test]
async fn accept_encoding_defaults_only_when_absent() {
    for (enabled, supplied, expected) in [
        (false, None, "identity"),
        (true, None, "gzip, identity"),
        (false, Some("gzip, br"), "gzip, br"),
        (true, Some("br"), "br"),
        (false, Some(""), ""),
        (true, Some(""), ""),
    ] {
        let client = Client::builder().decode_gzip(enabled).build().unwrap();
        let (origin, server) = one_reply(response("200 OK", "", b"{}")).await;
        let doc = document(&origin, 4096, false);
        let op = doc.operation_id("run").unwrap();
        let mut request = op.request().parameter(ParameterLocation::Path, "id", &"a");
        if let Some(value) = supplied {
            request = request.header(Header::new("aCCept-EnCoding", value.as_bytes()));
        }
        assert_eq!(client.send(request).await.status(), Some(200));

        let received = server.await.unwrap();
        let values: Vec<_> = received
            .head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("accept-encoding"))
            .map(|(_, value)| value.trim())
            .collect();
        assert_eq!(values, [expected]);
    }
}

#[tokio::test]
async fn user_agent_is_sent_only_when_the_request_carries_none() {
    let source = |origin: &str| {
        serde_json::json!({
            "openapi":"3.1.0", "info":{"title":"local test","version":"1"},
            "servers":[{"url":origin}],
            "paths":{"/agent":{"get":{"operationId":"agent",
                "parameters":[{"in":"header","name":"User-Agent","schema":{"type":"string"}}],
                "responses":{"200":{"description":"ok"}}}}}
        })
    };
    let default = Client::new().unwrap();
    let configured = Client::builder()
        .user_agent("openapi-test/1.0 (loopback)")
        .build()
        .unwrap();
    // (client, declared User-Agent parameter, explicit header, fields received)
    for (client, parameter, explicit, expected) in [
        (&default, None, None, &[][..]),
        (&default, None, Some("explicit/2"), &["explicit/2"][..]),
        (
            &configured,
            None,
            None,
            &["openapi-test/1.0 (loopback)"][..],
        ),
        (&configured, Some("declared/3"), None, &["declared/3"][..]),
        (&configured, None, Some("explicit/2"), &["explicit/2"][..]),
    ] {
        let (origin, server) = one_reply(response("200 OK", "", b"{}")).await;
        let doc = Document::parse(
            serde_json::to_vec(&source(&origin)).unwrap(),
            None,
            Limits::default(),
        )
        .unwrap();
        let mut request = doc.operation_id("agent").unwrap().request();
        if let Some(value) = parameter {
            request = request.parameter(ParameterLocation::Header, "User-Agent", &value);
        }
        if let Some(value) = explicit {
            request = request.header(Header::new("uSer-AgEnt", value));
        }
        assert_eq!(client.send(request).await.status(), Some(200));
        let received = server.await.unwrap();
        let agents: Vec<_> = received
            .head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
            .map(|(_, value)| value.trim())
            .collect();
        assert_eq!(agents, expected, "{parameter:?} {explicit:?}");
    }
}

#[tokio::test]
async fn configured_auth_exact_body_and_explicit_server_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(capture(&mut stream).await);
            stream
                .write_all(&response(
                    "200 OK",
                    "Connection: close\r\nSet-Cookie: ambient=forbidden\r\n",
                    br#"{"ok":true}"#,
                ))
                .await
                .unwrap();
            // Explicit server closure requires a new connection for the next call.
        }
        requests
    });
    let client = Client::builder()
        .credential(
            "bearer",
            Credential::bearer("local-test-token", vec![origin.clone()]),
        )
        .build()
        .unwrap();
    let doc = document(&origin, 4096, true);
    let exact = Value::parse(
        br#"{"n":9007199254740993123456789,"nested":[false,"x"]}"#,
        Limits::default(),
    )
    .unwrap();
    let op = doc.operation_id("run").unwrap();
    for _ in 0..2 {
        let request = op
            .request()
            .parameter(ParameterLocation::Path, "id", &"a/b")
            .parameter(ParameterLocation::Query, "q", &"x y&z")
            .json_exact(&exact.clone());
        let outcome = client.send(request).await;
        assert_eq!(outcome.dispatch(), DispatchEvidence::Dispatched);
        assert_eq!(outcome.upload(), UploadState::Unknown);
        let accepted = (outcome).received_2xx_json_exact().unwrap();
        assert_eq!(accepted.clone().raw(), r#"{"ok":true}"#);
    }
    for received in server.await.unwrap() {
        assert!(
            received
                .head
                .starts_with("POST /items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n"),
            "{}",
            received.head
        );
        assert!(
            received
                .head
                .contains("authorization: Bearer local-test-token\r\n")
        );
        assert!(!received.head.to_ascii_lowercase().contains("\r\ncookie:"));
        assert_eq!(received.body, exact.clone().raw().as_bytes());
    }
    assert!(!format!("{client:?}").contains("local-test-token"));
    let wrong_origin = document("http://127.0.0.1:1", 4096, true);
    let outcome = client
        .send(
            wrong_origin
                .operation_id("run")
                .unwrap()
                .request()
                .parameter(ParameterLocation::Path, "id", &"x"),
        )
        .await;
    assert_eq!(outcome.error().unwrap().code(), Code::CredentialOrigin);
    assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
    assert_eq!(outcome.upload(), UploadState::NotStarted);
}

#[tokio::test]
async fn non_success_json_and_duplicate_response_headers_survive() {
    let (origin, server) = one_reply(response(
        "422 Unprocessable Entity",
        "X-Evidence: one\r\nX-Evidence: two\r\n",
        br#"{"error":"bad input"}"#,
    ))
    .await;
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&document(&origin, 4096, false)),
        Cancellation::default(),
    )
    .await;
    assert!(outcome.error().is_none());
    let refusal = (outcome).received_2xx_json_exact().unwrap_err();
    assert_eq!(refusal.code(), Code::HttpStatus);
    assert_eq!(
        outcome.body_json().unwrap().raw(),
        r#"{"error":"bad input"}"#
    );
    let response = &outcome;
    assert_eq!(
        response
            .headers()
            .unwrap()
            .iter()
            .filter(|h| h.name() == "x-evidence")
            .map(|h| h.value())
            .collect::<Vec<_>>(),
        vec![b"one".as_slice(), b"two".as_slice()]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn redirects_are_evidence_and_never_followed() {
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let location = format!(
        "Location: http://{}/moved\r\n",
        destination.local_addr().unwrap()
    );
    let (origin, server) = one_reply(response(
        "307 Temporary Redirect",
        &location,
        br#"{"moved":true}"#,
    ))
    .await;
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&document(&origin, 4096, false)),
        Cancellation::default(),
    )
    .await;
    let received = &outcome;
    assert_eq!(received.status().unwrap(), 307);
    assert_eq!(received.raw().unwrap(), br#"{"moved":true}"#);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), destination.accept())
            .await
            .is_err()
    );
    server.await.unwrap();
}

async fn replies(replies: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (origin, serve_replies(listener, replies))
}

fn serve_replies(
    listener: TcpListener,
    replies: Vec<Vec<u8>>,
) -> tokio::task::JoinHandle<Vec<Captured>> {
    tokio::spawn(async move {
        let mut requests = Vec::new();
        for reply in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(capture(&mut stream).await);
            stream.write_all(&reply).await.unwrap();
        }
        requests
    })
}

#[test]
fn localhost_reaches_both_loopback_families_without_system_resolution() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    // hyper-util runs system lookups on Tokio's blocking pool. Occupy its only
    // worker so a lookup would time out even if the OS resolves localhost.
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let worker = runtime.spawn_blocking(move || hold.recv());
    runtime.block_on(async {
        let client = Client::new().unwrap();
        for bind in ["127.0.0.1:0", "[::1]:0"] {
            let listener = match TcpListener::bind(bind).await {
                Ok(listener) => listener,
                Err(error) if bind == "[::1]:0" => {
                    eprintln!("Skipping IPv6 localhost check: cannot bind {bind}: {error}");
                    continue;
                }
                Err(error) => panic!("cannot bind {bind}: {error}"),
            };
            let host = format!("localhost:{}", listener.local_addr().unwrap().port());
            let server = serve_replies(
                listener,
                vec![response("200 OK", "Connection: close\r\n", b"{}")],
            );
            let request = prepared(&document(&format!("http://{host}"), 4096, false));
            let outcome = execute(&client, &request, Cancellation::default()).await;
            assert_eq!(outcome.status(), Some(200), "{bind}");
            let requests = tokio::time::timeout(Duration::from_secs(3), server)
                .await
                .expect("loopback listener did not receive the request")
                .unwrap();
            let host_field = format!("Host: {host}");
            assert!(
                requests[0]
                    .head
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case(&host_field))
            );
        }
    });
    release.send(()).unwrap();
    runtime.block_on(worker).unwrap().unwrap();
}

#[tokio::test]
async fn redirect_step_follows_a_native_chain_explicitly() {
    let (last, end) = replies(vec![response(
        "200 OK",
        "Connection: close\r\n",
        br#"{"done":true}"#,
    )])
    .await;
    // A Location naming only an origin, in capitals: the next target is written
    // in the normal form, which the native stack sends unchanged.
    let (elsewhere, destination) = replies(vec![response(
        "307 Temporary Redirect",
        &format!(
            "Location: {}\r\nConnection: close\r\n",
            last.replace("http", "HTTP")
        ),
        b"",
    )])
    .await;
    let (origin, server) = replies(vec![
        response(
            "303 See Other",
            "Location: /items/alpha/status?q=1\r\nConnection: close\r\n",
            b"",
        ),
        response(
            "307 Temporary Redirect",
            &format!("Location: {elsewhere}/files/alpha\r\nConnection: close\r\n"),
            b"",
        ),
    ])
    .await;
    let doc = document(&origin, 4096, true);
    let client = Client::new().unwrap();
    let cancellation = Cancellation::default();
    let mut request = doc
        .operation_id("run")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"alpha")
        .json_exact(&Value::parse(br#"{"n":1}"#, Limits::default()).unwrap())
        .credential(
            "bearer",
            Credential::bearer("local-test-token", vec![origin.clone()]),
        )
        .prepare()
        .unwrap();
    let mut outcome = execute(&client, &request, cancellation.clone()).await;
    let mut statuses = vec![outcome.status().unwrap()];
    while let Some(next) = request.follow_redirect(&outcome).unwrap() {
        request = next;
        outcome = execute(&client, &request, cancellation.clone()).await;
        statuses.push(outcome.status().unwrap());
    }
    assert_eq!(statuses, [303, 307, 307, 200]);
    assert_eq!(request.target(), format!("{last}/"));
    assert_eq!(
        outcome.received_2xx_json_exact().unwrap().raw(),
        r#"{"done":true}"#
    );
    let [first, second] = <[Captured; 2]>::try_from(server.await.unwrap()).unwrap();
    assert!(first.head.starts_with("POST /items/alpha HTTP/1.1\r\n"));
    assert_eq!(first.body, br#"{"n":1}"#);
    // 303 turns POST into GET without content; the same origin keeps credentials.
    let head = second.head.to_ascii_lowercase();
    assert!(
        second
            .head
            .starts_with("GET /items/alpha/status?q=1 HTTP/1.1\r\n")
    );
    assert!(head.contains("authorization: bearer local-test-token\r\n"));
    assert!(!head.contains("content-type") && !head.contains("content-length"));
    assert!(second.body.is_empty());
    // Another origin receives no credential.
    let [moved] = <[Captured; 1]>::try_from(destination.await.unwrap()).unwrap();
    assert!(moved.head.starts_with("GET /files/alpha HTTP/1.1\r\n"));
    assert!(!moved.head.to_ascii_lowercase().contains("authorization"));
    let [root] = <[Captured; 1]>::try_from(end.await.unwrap()).unwrap();
    assert!(root.head.starts_with("GET / HTTP/1.1\r\n"));
}

#[tokio::test]
async fn redirect_locations_reach_loopback_with_the_url_standard_target() {
    let client = Client::new().unwrap();
    for (bind, location, expected) in [
        (
            "127.0.0.1:0",
            "?q='&q=%2f&flag+#frag",
            "/items/alpha?q=%27&q=%2f&flag+",
        ),
        ("127.0.0.1:0", "%2e%2E/next", "/next"),
        ("127.0.0.1:0", "http://127.1:PORT/v4", "/v4"),
        ("[::1]:0", "http://[0:0:0:0:0:0:0:1]:PORT/v6", "/v6"),
        ("127.0.0.1:0", "http://%31%32%37.0.0.1:PORT/host", "/host"),
    ] {
        let listener = TcpListener::bind(bind).await.unwrap();
        let address = listener.local_addr().unwrap();
        let location = location.replace("PORT", &address.port().to_string());
        let server = serve_replies(
            listener,
            vec![
                response(
                    "303 See Other",
                    &format!("Connection: close\r\nLocation: {location}\r\n"),
                    b"",
                ),
                response("200 OK", "Connection: close\r\n", b"{}"),
            ],
        );
        let origin = format!("http://{address}");
        let request = prepared(&document(&origin, 4096, false));
        let cancel = Cancellation::default();
        let outcome = execute(&client, &request, cancel.clone()).await;
        let next = request.follow_redirect(&outcome).unwrap().unwrap();
        assert_eq!(next.target(), format!("{origin}{expected}"), "{location}");
        assert_eq!(execute(&client, &next, cancel).await.status(), Some(200));

        let requests = server.await.unwrap();
        let head = &requests[1].head;
        assert_eq!(
            head.lines().next().unwrap(),
            format!("GET {expected} HTTP/1.1")
        );
        assert!(
            head.lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("host: {address}")))
        );
    }
}

#[tokio::test]
async fn response_limit_distinguishes_eof_from_more_bytes() {
    for (limit, body, state) in [
        (0, b"".as_slice(), BodyState::Complete),
        (0, b"x", BodyState::Truncated),
        (3, b"abc", BodyState::Complete),
        (3, b"abcd", BodyState::Truncated),
    ] {
        let (origin, server) = one_reply(response("200 OK", "", body)).await;
        let outcome = execute(
            &Client::new().unwrap(),
            &prepared(&document(&origin, limit, false)),
            Cancellation::default(),
        )
        .await;
        let received = &outcome;
        assert_eq!(received.raw().unwrap(), &body[..body.len().min(limit)]);
        assert_eq!(received.body_state().unwrap(), state);
        assert_eq!(received.provenance().unwrap(), Provenance::Wire);
        if state == BodyState::Truncated {
            assert!(outcome.error().is_none());
            let refused = outcome.received_2xx_json_exact().unwrap_err();
            assert_eq!(refused.code(), Code::IncompleteBody);
            assert_eq!(
                refused.reason(),
                Some(&DiagnosticReason::Limit {
                    kind: LimitKind::BodyBytes,
                    maximum: limit,
                    actual: limit + 1,
                })
            );
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn late_disconnect_preserves_received_prefix() {
    let (origin, server) = one_reply(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"partial\":".to_vec()).await;
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&document(&origin, 4096, false)),
        Cancellation::default(),
    )
    .await;
    assert!(outcome.error().is_some());
    assert_eq!(outcome.upload(), UploadState::Unknown);
    let received = &outcome;
    assert_eq!(received.raw().unwrap(), br#"{"partial":"#);
    assert_eq!(received.body_state().unwrap(), BodyState::Failed);
    assert_eq!(
        received.host_error_detail(),
        Some("the connection closed before the whole body arrived")
    );
    assert!(received.body_json().is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn cancelled_before_dispatch_never_opens_a_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let doc = document(
        &format!("http://{}", listener.local_addr().unwrap()),
        4096,
        false,
    );
    let cancellation = Cancellation::default();
    cancellation.cancel();
    let outcome = execute(&Client::new().unwrap(), &prepared(&doc), cancellation).await;
    assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
    assert_eq!(outcome.upload(), UploadState::NotStarted);
    assert!(outcome.cancelled());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cancellation_interrupts_stalled_headers_and_body() {
    for with_headers in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let doc = document(
            &format!("http://{}", listener.local_addr().unwrap()),
            4096,
            false,
        );
        let (sent, seen) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            capture(&mut stream).await;
            if with_headers {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"partial\":").await.unwrap();
                stream.flush().await.unwrap();
            }
            sent.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let cancellation = Cancellation::default();
        let trigger = cancellation.clone();
        let cancel_task = tokio::spawn(async move {
            seen.await.unwrap();
            trigger.cancel();
        });
        let outcome = execute(&Client::new().unwrap(), &prepared(&doc), cancellation).await;
        assert!(outcome.cancelled());
        assert_eq!(outcome.dispatch(), DispatchEvidence::Dispatched);
        assert_eq!(outcome.upload(), UploadState::Unknown);
        assert!(outcome.error().is_some());
        if outcome.status().is_some() {
            let received = &outcome;
            assert!(with_headers);
            assert!(br#"{"partial":"#.starts_with(received.raw().unwrap()));
            assert_eq!(received.body_state().unwrap(), BodyState::Failed);
        }
        cancel_task.await.unwrap();
        server.abort();
    }
}

#[tokio::test]
async fn deadline_interrupts_body_and_keeps_metadata() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let doc = document(
        &format!("http://{}", listener.local_addr().unwrap()),
        4096,
        false,
    );
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        capture(&mut stream).await;
        stream
            .write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 100\r\n\r\nabc")
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
    let client = Client::builder()
        .timeout(Duration::from_millis(150))
        .build()
        .unwrap();
    let outcome = execute(&client, &prepared(&doc), Cancellation::default()).await;
    assert!(!outcome.cancelled());
    assert!(outcome.error().is_some());
    let received = &outcome;
    assert_eq!(received.status().unwrap(), 503);
    assert_eq!(received.raw().unwrap(), b"abc");
    assert_eq!(received.body_state().unwrap(), BodyState::Failed);
    assert_eq!(
        received.host_error_detail(),
        Some("response body deadline exceeded")
    );
    server.abort();
}

#[tokio::test]
async fn a_refused_connection_after_a_redirect_does_not_say_that_nothing_was_sent() {
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let location = format!("Location: http://{}/done\r\n", dead.local_addr().unwrap());
    drop(dead);
    let (origin, server) = one_reply(response("303 See Other", &location, b"")).await;
    let doc = document(&origin, 4096, false);
    let request = doc
        .operation_id("run")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"alpha")
        .json(&serde_json::json!({"order": 1}))
        .prepare()
        .unwrap();
    let client = Client::new().unwrap();
    let first = execute(&client, &request, Cancellation::default()).await;
    assert_eq!(server.await.unwrap().body, br#"{"order":1}"#);
    let next = request.follow_redirect(&first).unwrap().unwrap();
    let outcome = execute(&client, &next, Cancellation::default()).await;
    assert_eq!(outcome.host_error_detail(), Some("connection refused"));
    assert_eq!(outcome.upload(), UploadState::NotStarted);
    assert_eq!(outcome.error().unwrap().code(), Code::TransportFailure);
}

#[tokio::test]
async fn refused_connection_has_its_own_detail() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let doc = document(&origin, 4096, false);
    drop(listener);
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&doc),
        Cancellation::default(),
    )
    .await;
    assert_eq!(outcome.error().unwrap().code(), Code::NotSent);
    assert_eq!(outcome.upload(), UploadState::NotStarted);
    assert_eq!(outcome.host_error_detail(), Some("connection refused"));
    assert_eq!(outcome.status(), None);
}

// Keep the peer open while an outer deadline drops the actual send future.
async fn expire_at_peer<T>(
    call: impl Future<Output = dynamic_openapi_client::Outcome>,
    peer: impl Future<Output = T>,
) {
    let mut call = Box::pin(call);
    let _peer = tokio::select! {
        result = &mut call => panic!("unexpected outcome before the deadline: {result:?}"),
        peer = tokio::time::timeout(Duration::from_secs(5), peer) => peer.unwrap(),
    };
    assert!(tokio::time::timeout(Duration::ZERO, call).await.is_err());
}

async fn client_hello(listener: TcpListener) -> tokio::net::TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut prefix = [0; 6];
    stream.read_exact(&mut prefix).await.unwrap();
    assert_eq!(prefix[0], 22); // TLS handshake record
    assert_eq!(prefix[5], 1); // ClientHello
    stream
}

#[tokio::test]
async fn caller_deadline_before_and_after_tls() {
    let client = Client::builder()
        .add_root_certificate(Certificate::from_pem(include_bytes!("fixtures/ca.pem")).unwrap())
        .build()
        .unwrap();
    for ready in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let doc = document(&origin, 4096, false);
        let request = doc.operation_id("run").unwrap().request().parameter(
            ParameterLocation::Path,
            "id",
            &"a",
        );
        let mut progress = SendProgress::default();
        let call = client.send_tracked(request, &mut progress);
        if ready {
            expire_at_peer(call, async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut tls = tls_acceptor().accept(stream).await.unwrap();
                // Stall the HTTP reader. The final handshake read may already
                // have buffered app data. Otherwise wait for bytes without consuming them.
                let (tcp, session) = tls.get_mut();
                if session
                    .process_new_packets()
                    .unwrap()
                    .plaintext_bytes_to_read()
                    == 0
                {
                    assert_eq!(tcp.peek(&mut [0]).await.unwrap(), 1);
                }
                tls
            })
            .await;
        } else {
            expire_at_peer(call, client_hello(listener)).await;
        }
        assert_eq!(progress.may_have_been_sent(), ready);
    }
}

#[tokio::test]
async fn caller_deadline_after_a_plain_http_proxy_reads_the_request() {
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", destination.local_addr().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::builder()
        .proxy(Proxy::http(proxy).unwrap())
        .build()
        .unwrap();
    let request = prepared(&document(&origin, 4096, false));
    let mut progress = SendProgress::default();
    expire_at_peer(
        advanced::execute_tracked(&client, &request, Cancellation::default(), &mut progress),
        async {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(
                capture(&mut stream)
                    .await
                    .head
                    .starts_with(&format!("POST {origin}/items/alpha HTTP/1.1\r\n"))
            );
            stream
        },
    )
    .await;
    assert!(progress.may_have_been_sent());
}

#[tokio::test]
async fn caller_deadline_during_a_partial_upload() {
    const LENGTH: usize = 32 * 1024 * 1024;
    // Set the receive window before the handshake, then stop reading after
    // the first body byte so the large request is still in flight at drop.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8192).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let doc = Document::parse(
        r#"{"openapi":"3.1.0","info":{"title":"upload","version":"1"},
        "paths":{"/upload":{"put":{"operationId":"upload","requestBody":{
        "content":{"application/octet-stream":{}}},"responses":{"200":{"description":"ok"}}}}}}"#,
        None,
        Limits {
            body_bytes: LENGTH,
            ..Limits::default()
        },
    )
    .unwrap();
    let request = doc
        .operation_id("upload")
        .unwrap()
        .request()
        .base_url(&origin)
        .raw_body(vec![0xab; LENGTH]);
    let client = Client::new().unwrap();
    let mut progress = SendProgress::default();
    expire_at_peer(client.send_tracked(request, &mut progress), async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = capture_head(&mut stream).await;
        assert!(head.starts_with("PUT /upload HTTP/1.1\r\n"));
        let length = format!("content-length: {LENGTH}");
        assert!(head.lines().any(|line| line.eq_ignore_ascii_case(&length)));
        assert_eq!(stream.read_u8().await.unwrap(), 0xab);
        stream
    })
    .await;
    assert!(progress.may_have_been_sent());
}

#[tokio::test]
async fn caller_deadline_during_proxy_connect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::builder()
        .proxy(Proxy::https(proxy).unwrap())
        .build()
        .unwrap();
    let request = prepared(&document("https://127.0.0.1:4433", 4096, false));
    let mut progress = SendProgress::default();
    expire_at_peer(
        advanced::execute_tracked(&client, &request, Cancellation::default(), &mut progress),
        async {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(
                capture(&mut stream)
                    .await
                    .head
                    .starts_with("CONNECT 127.0.0.1:4433 ")
            );
            stream
        },
    )
    .await;
    assert!(!progress.may_have_been_sent());
}

#[tokio::test]
async fn caller_deadline_during_redirect_target_tls_keeps_first_send() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("https://{}/next", listener.local_addr().unwrap());
    let (origin, server) = one_reply(response(
        "307 Temporary Redirect",
        &format!("Location: {target}\r\n"),
        b"",
    ))
    .await;
    let client = Client::new().unwrap();
    let request = prepared(&document(&origin, 4096, false));
    let mut progress = SendProgress::default();
    let outcome =
        advanced::execute_tracked(&client, &request, Cancellation::default(), &mut progress).await;
    assert!(server.await.unwrap().head.starts_with("POST "));
    let next = request.follow_redirect(&outcome).unwrap().unwrap();
    expire_at_peer(
        advanced::execute_tracked(&client, &next, Cancellation::default(), &mut progress),
        client_hello(listener),
    )
    .await;
    assert!(progress.may_have_been_sent());
}

#[tokio::test]
async fn missing_the_connect_deadline_is_a_connection_failure() {
    // A TLS peer that accepts the connection and never answers the handshake holds the
    // call in connection establishment until the connect deadline ends it, well
    // before the total deadline. The request itself was never written.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let doc = document(
        &format!("https://{}", listener.local_addr().unwrap()),
        4096,
        false,
    );
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });
    let client = Client::builder()
        .connect_timeout(Duration::from_millis(100))
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    let outcome = execute(&client, &prepared(&doc), Cancellation::default()).await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(outcome.error().unwrap().code(), Code::NotSent);
    assert_eq!(
        outcome.host_error_detail(),
        Some("connection or TLS establishment failed")
    );
    assert!(outcome.status().is_none());
    assert!(!outcome.cancelled());
    server.abort();
}

#[tokio::test]
async fn target_normalization_and_framing_headers_refuse_before_dispatch() {
    let client = Client::new().unwrap();
    for origin in [
        "http://LOCALHOST:12345/%2e",
        "http://localhost:80/%2e",
        "http://localhost:12345/a/%2e%2e",
    ] {
        let request = prepared(&document(origin, 4096, false));
        let outcome = execute(&client, &request, Cancellation::default()).await;
        assert_eq!(
            outcome.dispatch(),
            DispatchEvidence::NotDispatched,
            "{origin}"
        );
        assert_eq!(outcome.upload(), UploadState::NotStarted);
        assert!(outcome.error().is_some());
    }
    let doc = document("http://127.0.0.1:1", 4096, false);
    let request = doc
        .operation_id("run")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"x")
        .header(Header::new("Content-Length", b"0"))
        .prepare()
        .unwrap();
    let outcome = execute(&client, &request, Cancellation::default()).await;
    assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
}

#[tokio::test]
async fn encoded_representation_is_not_silently_decoded() {
    let compressed = include_bytes!("fixtures/body.json.gz");
    let (origin, server) =
        one_reply(response("200 OK", "Content-Encoding: gzip\r\n", compressed)).await;
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&document(&origin, 4096, false)),
        Cancellation::default(),
    )
    .await;
    let received = &outcome;
    assert_eq!(received.raw().unwrap(), compressed);
    assert_eq!(received.provenance().unwrap(), Provenance::Wire);
    assert!(received.body_json().is_err());
    server.await.unwrap();
}

fn gzip(body: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

async fn gzip_response(
    status: &str,
    headers: &str,
    body: &[u8],
    limit: usize,
) -> dynamic_openapi_client::Outcome {
    let (origin, server) = one_reply(response(status, headers, body)).await;
    let outcome = execute(
        &Client::builder().decode_gzip(true).build().unwrap(),
        &prepared(&document(&origin, limit, false)),
        Cancellation::default(),
    )
    .await;
    server.await.unwrap();
    outcome
}

#[tokio::test]
async fn gzip_decodes_all_layers_and_members_and_preserves_response_fields() {
    let json = br#"{"decoded":true}"#;
    let member = gzip(json);
    for (fields, body) in [
        ("Content-Encoding: gzip\r\n", member.clone()),
        ("Content-Encoding: X-GziP\r\n", member.clone()),
        ("Content-Encoding: gzip, gzip\r\n", gzip(&member)),
        (
            "Content-Encoding: gzip\r\nContent-Encoding: x-gzip\r\n",
            gzip(&member),
        ),
        (
            "Content-Encoding: gzip\r\n",
            [gzip(&json[..4]), gzip(&json[4..])].concat(),
        ),
    ] {
        let outcome = gzip_response("200 OK", fields, &body, 4096).await;
        assert_eq!(outcome.provenance(), Some(Provenance::Decoded));
        assert_eq!(outcome.raw(), Some(json.as_slice()));
        assert_eq!(
            outcome.header("Content-Length"),
            Some(body.len().to_string().as_bytes())
        );
        assert!(outcome.header("Content-Encoding").is_some());
        assert_eq!(
            outcome.received_2xx_json_exact().unwrap().raw().as_bytes(),
            json
        );
    }
}

#[tokio::test]
async fn unhandled_codings_deliver_the_entire_wire_representation() {
    let wire = gzip(b"{}");
    for coding in ["br", "gzip, br", "br, gzip"] {
        let outcome = gzip_response(
            "200 OK",
            &format!("Content-Encoding: {coding}\r\n"),
            &wire,
            4096,
        )
        .await;
        assert_eq!(outcome.provenance(), Some(Provenance::Wire));
        assert_eq!(outcome.raw(), Some(wire.as_slice()));
        assert_eq!(
            outcome.body_json().unwrap_err().code(),
            Code::UnsupportedCoding
        );
    }
}

#[tokio::test]
async fn invalid_gzip_preserves_status_and_refuses_json() {
    let wire = gzip(br#"{"ok":true}"#);
    let mut corrupt = wire.clone();
    let crc = corrupt.len() - 8;
    corrupt[crc] ^= 1;
    let short = &wire[..wire.len() - 1];
    for (status, reason) in [(200, "200 OK"), (401, "401 Unauthorized")] {
        for (label, body) in [
            ("gzip", corrupt.clone()),
            ("gzip", short.to_vec()),
            ("gzip", [wire.as_slice(), b"junk"].concat()),
            ("gzip, gzip", gzip(short)),
        ] {
            let outcome = gzip_response(
                reason,
                &format!("Content-Encoding: {label}\r\n"),
                &body,
                4096,
            )
            .await;
            assert_eq!(outcome.status(), Some(status));
            assert!(outcome.error().is_none());
            assert!(outcome.host_error_detail().is_none());
            assert_eq!(outcome.body_state(), Some(BodyState::Complete));
            assert_eq!(outcome.raw(), Some(body.as_slice()));
            assert_eq!(outcome.provenance(), Some(Provenance::Wire));
            assert_eq!(
                outcome.body_json().unwrap_err().code(),
                Code::UnsupportedCoding
            );
            if status == 401 {
                assert_eq!(outcome.received_2xx().unwrap_err().code(), Code::HttpStatus);
            }
        }
    }
}

#[tokio::test]
async fn empty_wire_and_responses_without_content_skip_gzip() {
    for (status, reason) in [
        (200, "200 OK"),
        (401, "401 Unauthorized"),
        (302, "302 Found"),
        (204, "204 No Content"),
        (304, "304 Not Modified"),
    ] {
        let outcome = gzip_response(reason, "Content-Encoding: gzip\r\n", b"", 4096).await;
        assert_eq!(outcome.status(), Some(status));
        assert_eq!(outcome.body_state(), Some(BodyState::Complete));
        assert_eq!(outcome.raw(), Some(b"".as_slice()));
        assert_eq!(outcome.provenance(), Some(Provenance::Wire));
        assert_eq!(outcome.body_json().unwrap_err().code(), Code::EmptyBody);
    }

    let (origin, server) = one_reply(
        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 64\r\n\r\n".to_vec(),
    )
    .await;
    let doc = Document::parse(
        r#"{"openapi":"3.1.0","paths":{"/":{"head":{"operationId":"head"}}}}"#,
        None,
        Limits::default(),
    )
    .unwrap();
    let outcome = Client::builder()
        .decode_gzip(true)
        .build()
        .unwrap()
        .send(doc.operation_id("head").unwrap().request().base_url(origin))
        .await;
    assert_eq!(outcome.header("Content-Length"), Some(b"64".as_slice()));
    assert_eq!(outcome.raw(), Some(b"".as_slice()));
    assert_eq!(outcome.provenance(), Some(Provenance::Wire));
    assert_eq!(outcome.body_state(), Some(BodyState::Complete));
    assert!(server.await.unwrap().head.starts_with("HEAD / "));
}

#[tokio::test]
async fn gzip_redirect_preserves_location_and_decodes_body() {
    let outcome = gzip_response(
        "302 Found",
        "Content-Encoding: gzip\r\nLocation: /next\r\n",
        &gzip(b"{}"),
        4096,
    )
    .await;
    assert_eq!(outcome.status(), Some(302));
    assert_eq!(outcome.header("Location"), Some(b"/next".as_slice()));
    assert_eq!(outcome.provenance(), Some(Provenance::Decoded));
    assert_eq!(outcome.body_json().unwrap().raw(), "{}");
}

#[tokio::test]
async fn gzip_applies_body_admission_to_wire_and_each_decoded_layer() {
    let body = vec![b'a'; 65537];
    let wire = gzip(&body);
    for (limit, expected, provenance, state) in [
        (
            wire.len() - 1,
            &wire[..wire.len() - 1],
            Provenance::Wire,
            BodyState::Truncated,
        ),
        (
            body.len() - 1,
            &body[..body.len() - 1],
            Provenance::HostDelivered,
            BodyState::Truncated,
        ),
        (
            body.len(),
            body.as_slice(),
            Provenance::Decoded,
            BodyState::Complete,
        ),
    ] {
        let outcome = gzip_response("200 OK", "Content-Encoding: gzip\r\n", &wire, limit).await;
        assert!(outcome.error().is_none());
        assert_eq!(outcome.body_state(), Some(state));
        assert_eq!(outcome.provenance(), Some(provenance));
        assert_eq!(outcome.raw(), Some(expected));
        if state == BodyState::Truncated {
            let error = outcome.body_json().unwrap_err();
            assert_eq!(error.code(), Code::IncompleteBody);
            assert_eq!(
                error.reason(),
                Some(&DiagnosticReason::Limit {
                    kind: LimitKind::BodyBytes,
                    maximum: limit,
                    actual: limit + 1,
                })
            );
        }
    }
}

#[tokio::test]
async fn gzip_stops_at_an_oversized_intermediate_layer() {
    use std::io::Write;
    let mut member = flate2::GzBuilder::new()
        .comment(vec![b'x'; 4096])
        .write(Vec::new(), flate2::Compression::fast());
    member.write_all(b"{}").unwrap();
    let inner = member.finish().unwrap();
    let outer = gzip(&inner);
    let limit = 2049;
    assert!(outer.len() < limit && inner.len() > limit);
    let outcome = gzip_response("200 OK", "Content-Encoding: gzip, gzip\r\n", &outer, limit).await;
    assert!(outcome.error().is_none());
    assert_eq!(outcome.raw(), Some(&inner[..limit]));
    assert_eq!(outcome.provenance(), Some(Provenance::HostDelivered));
    assert_eq!(outcome.body_state(), Some(BodyState::Truncated));
    assert_eq!(
        outcome.body_json().unwrap_err().code(),
        Code::IncompleteBody
    );
}

#[tokio::test]
async fn failure_after_request_does_not_replay_on_a_fresh_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let doc = document(
        &format!("http://{}", listener.local_addr().unwrap()),
        4096,
        false,
    );
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        capture(&mut stream).await;
        stream.set_zero_linger().unwrap();
        drop(stream);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let outcome = execute(
        &Client::new().unwrap(),
        &prepared(&doc),
        Cancellation::default(),
    )
    .await;
    assert!(outcome.error().is_some());
    assert!(outcome.status().is_none());
    assert_eq!(
        outcome.host_error_detail(),
        Some("connection closed before a response was received")
    );
    assert_eq!(outcome.upload(), UploadState::Unknown);
    server.await.unwrap();
}

fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
    use tokio_rustls::rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer},
    };
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(
                include_bytes!("fixtures/server.der").to_vec(),
            )],
            PrivateKeyDer::try_from(include_bytes!("fixtures/server-key.der").to_vec()).unwrap(),
        )
        .unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

#[tokio::test]
async fn https_checks_trust_and_additional_roots_are_additive() {
    for trusted in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let acceptor = tls_acceptor();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            match acceptor.accept(stream).await {
                Ok(mut stream) => {
                    assert!(trusted);
                    let received = capture(&mut stream).await;
                    assert!(
                        received
                            .head
                            .contains("authorization: Bearer tls-test-token\r\n")
                    );
                    stream
                        .write_all(&response("200 OK", "", br#"{"tls":true}"#))
                        .await
                        .unwrap();
                }
                Err(_) => assert!(!trusted),
            }
        });
        let mut builder = Client::builder().credential(
            "bearer",
            Credential::bearer("tls-test-token", vec![origin.clone()]),
        );
        if trusted {
            builder = builder
                .add_root_certificate(
                    Certificate::from_pem(include_bytes!("fixtures/ca.pem")).unwrap(),
                )
                .add_root_certificate(
                    Certificate::from_pem(include_bytes!("fixtures/other-ca.pem")).unwrap(),
                );
        }
        let client = builder.build().unwrap();
        let doc = document(&origin, 4096, true);
        let operation = doc.operation_id("run").unwrap();
        let request = operation
            .request()
            .parameter(ParameterLocation::Path, "id", &"alpha");
        let outcome = client.send(request).await;
        if trusted {
            assert_eq!(
                (outcome).received_2xx_json_exact().unwrap().clone().raw(),
                r#"{"tls":true}"#
            );
        } else {
            assert_eq!(outcome.error().unwrap().code(), Code::NotSent);
            assert_eq!(
                outcome.host_error_detail(),
                Some("TLS establishment failed")
            );
            assert!(outcome.status().is_none());
            assert_eq!(outcome.upload(), UploadState::NotStarted);
        }
        server.await.unwrap();
    }
}

// H1-S-12: valid core spelling that the backend would normalize. No network call
// is permitted and no callback-entry assurance may be manufactured by preflight.
#[tokio::test]
async fn h0_native_preflight_preserves_absent_assurance() {
    let document = Document::parse(
        r#"{"openapi":"3.2.1","servers":[{"url":"https://example.test/%2e"}],"paths":{"/echo":{"get":{"operationId":"echo"}}}}"#,
        None,
        Limits::default(),
    ).unwrap();
    let request = document
        .operation_id("echo")
        .unwrap()
        .request()
        .prepare()
        .unwrap();
    assert_eq!(request.target(), "https://example.test/%2e/echo");
    let outcome =
        advanced::execute(&Client::new().unwrap(), &request, Cancellation::default()).await;
    assert_eq!(outcome.dispatch(), DispatchEvidence::NotDispatched);
    assert_eq!(outcome.replay_assurance(), None);
    assert_eq!(outcome.upload(), UploadState::NotStarted);
    assert_eq!(
        outcome.error().unwrap().code(),
        dynamic_openapi_client::diagnostics::Code::HostCapability
    );
}

// H1 public counterpart to tiny private collector bounds: the source fits M=4096.
#[tokio::test]
async fn native_metadata_cutoff_is_partial_evidence_and_body_still_completes() {
    use dynamic_openapi_client::diagnostics::Code;
    use dynamic_openapi_client::transport::{HeaderDelivery, HeaderFidelity, ReplayAssurance};
    let (origin, server) = one_reply(response(
        "200 OK",
        &format!("X-Large: {}\r\n", "a".repeat(4097)),
        b"{}",
    ))
    .await;
    let source = format!(
        r#"{{"openapi":"3.2.1","servers":[{{"url":"{origin}"}}],"paths":{{"/":{{"get":{{"operationId":"read"}}}}}}}}"#
    );
    assert!(source.len() < 4096);
    let doc = Document::parse(
        source,
        None,
        Limits {
            document_bytes: 4096,
            body_bytes: 64,
            headers: 16,
            ..Limits::default()
        },
    )
    .unwrap();
    let request = doc
        .operation_id("read")
        .unwrap()
        .request()
        .prepare()
        .unwrap();
    let out = execute(&Client::new().unwrap(), &request, Cancellation::default()).await;
    assert!(out.error().is_none());
    assert_eq!(out.host_error_detail(), None);
    assert_eq!(out.upload(), UploadState::Unknown);
    assert_eq!(
        out.replay_assurance(),
        Some(ReplayAssurance::NoReplayDeclared)
    );
    let response = &out;
    assert_eq!(response.raw().unwrap(), b"{}");
    assert_eq!(response.body_state().unwrap(), BodyState::Complete);
    assert_eq!(
        response.header_delivery().unwrap(),
        HeaderDelivery::Incomplete
    );
    assert_eq!(
        response.header_fidelity().unwrap(),
        HeaderFidelity::HostProcessed
    );
    assert_eq!(response.omitted_header_lines().unwrap(), 0);
    assert!(
        response
            .headers()
            .unwrap()
            .iter()
            .all(|header| header.name() != "x-large")
    );
    assert_eq!(
        response.body_json().unwrap_err().code(),
        Code::IncompleteHeaders
    );
    assert!(out.upload() != UploadState::Complete);
    assert_eq!(
        (out).received_2xx_json_exact().unwrap_err().code(),
        Code::IncompleteHeaders
    );
    server.await.unwrap();
}

#[derive(Default)]
struct Probe {
    signal_after: usize,
    retain: Option<usize>,
    bytes: Vec<u8>,
    first: Option<tokio::sync::oneshot::Sender<()>>,
    stop: bool,
    block: bool,
}

impl advanced::ResponseObserver for Probe {
    fn retain_prefix(&mut self, _: u16, _: &[Header]) -> Option<usize> {
        self.retain
    }
    async fn chunk(&mut self, status: u16, headers: &[Header], bytes: &[u8]) -> bool {
        assert_eq!(status, 200);
        assert!(
            headers
                .iter()
                .any(|h| h.name().eq_ignore_ascii_case("content-type"))
        );
        assert!(!bytes.is_empty());
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() >= self.signal_after
            && let Some(tx) = self.first.take()
        {
            tx.send(()).unwrap();
        }
        if self.block {
            std::future::pending::<()>().await;
        }
        !self.stop
    }
}

async fn observed(
    client: &Client,
    doc: &Document,
    cancellation: Cancellation,
    probe: &mut Probe,
) -> dynamic_openapi_client::Outcome {
    fn send<T: Send>(future: T) -> T {
        future
    }
    let req = prepared(doc);
    let mut progress = SendProgress::default();
    let call = advanced::execute_tracked_observed(client, &req, cancellation, &mut progress, probe);
    let result = tokio::time::timeout(Duration::from_secs(5), send(call))
        .await
        .expect("observer stalled");
    assert!(progress.may_have_been_sent());
    result
}

// Bounds a loopback task. Drop any gate sender it waits on first, so a missing
// signal fails the task instead of hanging the test.
async fn joined<T>(task: tokio::task::JoinHandle<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("loopback task did not finish")
        .unwrap()
}

#[tokio::test]
async fn observer_sees_a_prefix_before_the_server_sends_the_tail() {
    for complete in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            capture(&mut stream).await;
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: 4\r\n\r\n1\n").await.unwrap();
            rx.await
                .expect("server needs proof of observed bytes before sending more");
            if complete {
                stream.write_all(b"2\n").await.unwrap()
            }
        });
        let mut probe = Probe {
            first: Some(tx),
            ..Probe::default()
        };
        let out = observed(
            &Client::new().unwrap(),
            &document(&origin, 4, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        drop(probe.first.take());
        joined(server).await;
        assert_eq!(
            probe.bytes.as_slice(),
            if complete { &b"1\n2\n"[..] } else { b"1\n" }
        );
        assert_eq!(out.raw(), Some(probe.bytes.as_slice()));
        assert_eq!(
            out.body_state(),
            Some(if complete {
                BodyState::Complete
            } else {
                BodyState::Failed
            })
        );
        assert_eq!(out.error().is_none(), complete);
    }
}

#[tokio::test]
async fn observer_wait_honors_refusal_cancellation_and_deadline() {
    for action in ["stop", "cancel", "deadline"] {
        let (origin, server) = one_reply(response("200 OK", "", b"12")).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut probe = Probe {
            first: Some(tx),
            stop: action == "stop",
            block: action != "stop",
            ..Probe::default()
        };
        let client = Client::builder()
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        let token = Cancellation::default();
        let cancel = token.clone();
        let signal = tokio::spawn(async move {
            rx.await.expect("observer must receive the body");
            if action == "cancel" {
                cancel.cancel();
            }
        });
        let out = observed(&client, &document(&origin, 10, false), token, &mut probe).await;
        drop(probe.first.take());
        joined(signal).await;
        joined(server).await;
        assert!(!probe.bytes.is_empty());
        assert_eq!(out.raw(), Some(probe.bytes.as_slice()));
        assert_eq!(out.body_state(), Some(BodyState::Failed));
        assert_eq!(out.cancelled(), action == "cancel");
        assert_eq!(
            out.host_error_detail(),
            Some(match action {
                "stop" => "response observation stopped",
                "cancel" => "local cancellation during response body",
                _ => "response body deadline exceeded",
            })
        );
    }
}

#[tokio::test]
async fn observer_only_sees_the_admitted_prefix_with_complete_uncoded_headers() {
    for (fields, limit, seen) in [
        ("", 2, &b"12"[..]),
        ("Content-Encoding: br\r\n", 8, b""),
        ("Content-Encoding: gzip\r\n", 8, b""),
    ] {
        let (origin, server) = one_reply(response("200 OK", fields, b"1234")).await;
        let mut probe = Probe::default();
        let out = observed(
            &Client::new().unwrap(),
            &document(&origin, limit, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        joined(server).await;
        assert_eq!(probe.bytes, seen);
        assert_eq!(out.raw(), Some(&b"1234"[..limit.min(4)]));
        assert_eq!(
            out.body_state(),
            Some(if limit < 4 {
                BodyState::Truncated
            } else {
                BodyState::Complete
            })
        );
    }
    let extra = "X-Test: a\r\n".repeat(16);
    let (origin, server) = one_reply(response("200 OK", &extra, b"1234")).await;
    let mut probe = Probe::default();
    let source = serde_json::json!({
        "openapi":"3.2.1","servers":[{"url": origin}],
        "paths":{"/items/{id}":{"get":{"operationId":"run",
            "parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"}}]}}}
    });
    let doc = Document::parse(
        serde_json::to_vec(&source).unwrap(),
        None,
        Limits {
            headers: 16,
            ..Limits::default()
        },
    )
    .unwrap();
    let out = observed(
        &Client::new().unwrap(),
        &doc,
        Cancellation::default(),
        &mut probe,
    )
    .await;
    joined(server).await;
    assert!(probe.bytes.is_empty());
    assert_eq!(
        out.header_delivery(),
        Some(dynamic_openapi_client::transport::HeaderDelivery::Incomplete)
    );
}

#[tokio::test]
async fn observer_retention_is_independent_of_admission_and_decoding() {
    let body = vec![b'1'; 65536];
    for (limit, retain) in [(65536, 1), (65536, 0), (4096, 5)] {
        let (origin, server) = one_reply(response("200 OK", "", &body)).await;
        let mut probe = Probe {
            retain: Some(retain),
            ..Probe::default()
        };
        let out = observed(
            &Client::new().unwrap(),
            &document(&origin, limit, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        joined(server).await;
        assert_eq!(probe.bytes, body[..limit]);
        assert_eq!(out.streamed_bytes(), Some(limit));
        assert_eq!(out.stream_prefix(), Some(&body[..retain]));
        assert_eq!(out.raw(), None);
        assert!(out.body_json().is_err());
        assert_eq!(
            out.body_state(),
            Some(if limit == body.len() {
                BodyState::Complete
            } else {
                BodyState::Truncated
            })
        );
    }
}

/// A body kept only as a prefix is never held whole: `body_bytes` does not end it, and
/// `stream_bytes` does when the caller sets one. A body kept whole has `body_bytes` as before.
#[tokio::test]
async fn a_body_kept_only_as_a_prefix_has_a_total_of_its_own() {
    let plain = vec![b'1'; 5 * 1024 * 1024];
    let source = |origin: &str, limits| {
        let source = serde_json::json!({
            "openapi":"3.1.0","servers":[{"url": origin}],
            "paths":{"/items/{id}":{"post":{"operationId":"run",
                "parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"}},
                              {"in":"query","name":"q","schema":{"type":"string"}}],
                "requestBody":{"content":{"application/json":{"schema":{}}}}}}}
        });
        Document::parse(serde_json::to_vec(&source).unwrap(), None, limits).unwrap()
    };
    let four = Limits::default().body_bytes;
    assert_eq!(
        (four, Limits::default().stream_bytes),
        (4 << 20, usize::MAX)
    );
    let total = |stream_bytes| Limits {
        stream_bytes,
        ..Limits::default()
    };
    for coded in [false, true] {
        for (retain, limits, seen, reached) in [
            (Some(1), Limits::default(), plain.len(), None),
            (Some(1), total(plain.len()), plain.len(), None),
            (
                Some(1),
                total(plain.len() - 1),
                plain.len() - 1,
                Some(LimitKind::StreamBytes),
            ),
            // Kept whole, only a body without a coding is also observed.
            (
                None,
                Limits::default(),
                if coded { 0 } else { four },
                Some(LimitKind::BodyBytes),
            ),
        ] {
            let (fields, wire) = if coded {
                ("Content-Encoding: gzip\r\n", gzip(&plain))
            } else {
                ("", plain.clone())
            };
            let (origin, server) = one_reply(response("200 OK", fields, &wire)).await;
            let mut probe = Probe {
                retain,
                ..Probe::default()
            };
            let out = observed(
                &Client::builder().decode_gzip(true).build().unwrap(),
                &source(&origin, limits),
                Cancellation::default(),
                &mut probe,
            )
            .await;
            server.abort();
            assert_eq!(probe.bytes.len(), seen, "{coded} {retain:?}");
            assert_eq!(out.streamed_bytes(), retain.map(|_| seen));
            assert_eq!(
                out.body_state(),
                Some(if reached.is_some() {
                    BodyState::Truncated
                } else {
                    BodyState::Complete
                })
            );
            let maximum = if retain.is_some() { seen } else { four };
            let refused = out.body_json().unwrap_err();
            assert_eq!(refused.code(), Code::IncompleteBody);
            assert_eq!(
                refused.reason(),
                reached
                    .map(|kind| DiagnosticReason::Limit {
                        kind,
                        maximum,
                        actual: maximum + 1,
                    })
                    .as_ref()
            );
        }
    }
}

#[tokio::test]
async fn observed_gzip_progress_before_trailer_even_on_late_error() {
    use std::io::Write;
    for action in ["complete", "crc", "short", "http", "concat"] {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"1\n").unwrap();
        gz.flush().unwrap();
        let cut = gz.get_ref().len();
        gz.write_all(b"2\n").unwrap();
        let mut body = gz.finish().unwrap();
        let crc = body.len() - 8;
        match action {
            "crc" => body[crc] ^= 1,
            "short" => body.truncate(crc),
            "concat" => body.extend(gzip(b"3\n")),
            _ => {}
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            capture(&mut stream).await;
            let fields = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            stream.write_all(fields.as_bytes()).await.unwrap();
            stream.write_all(&body[..cut]).await.unwrap();
            rx.await.expect("observation must precede the tail");
            if action != "http" {
                stream.write_all(&body[cut..]).await.unwrap();
            }
        });
        let mut probe = Probe {
            signal_after: 2,
            first: Some(tx),
            retain: Some(1),
            ..Probe::default()
        };
        let out = observed(
            &Client::builder().decode_gzip(true).build().unwrap(),
            &document(&origin, 4096, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        drop(probe.first.take());
        joined(server).await;
        let expected: &[u8] = match action {
            "concat" => b"1\n2\n3\n",
            "http" => b"1\n",
            _ => b"1\n2\n",
        };
        assert_eq!(probe.bytes, expected, "{action}");
        assert_eq!(out.streamed_bytes(), Some(expected.len()));
        assert_eq!(out.stream_prefix(), Some(&b"1"[..]));
        assert!(out.raw().is_none());
        let ok = matches!(action, "complete" | "concat");
        assert_eq!(
            out.provenance(),
            Some(if ok {
                Provenance::Decoded
            } else {
                Provenance::HostDelivered
            })
        );
        assert_eq!(
            out.body_state(),
            Some(if ok {
                BodyState::Complete
            } else {
                BodyState::Failed
            })
        );
        assert_eq!(out.error().is_none(), ok);
        if matches!(action, "crc" | "short") {
            assert_eq!(
                out.host_error_detail(),
                Some("invalid or incomplete gzip response")
            );
        }
    }
}

// A gzip member with `early` sync-flushed; returns it and the flushed prefix length.
fn flushed_member(early: &[u8], late: &[u8]) -> (Vec<u8>, usize) {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(early).unwrap();
    gz.flush().unwrap();
    let cut = gz.get_ref().len();
    gz.write_all(late).unwrap();
    (gz.finish().unwrap(), cut)
}

// As flushed_member, with FEXTRA, FNAME, FCOMMENT and FHCRC (RFC 1952 §2.3.1).
// Also returns the header length.
fn flagged_member(early: &[u8], late: &[u8]) -> (Vec<u8>, usize, usize) {
    use std::io::Write;
    let mut header: Vec<u8> = vec![0x1f, 0x8b, 8, 0x1e, 0, 0, 0, 0, 0, 255];
    header.extend([6, 0, b'O', b'B', 2, 0, b'x', b'1']);
    header.extend(b"records.ndjson\0");
    header.extend(b"split header\0");
    let mut crc = flate2::Crc::new();
    crc.update(&header);
    header.extend((crc.sum() as u16).to_le_bytes());
    let length = header.len();
    let mut deflate = flate2::write::DeflateEncoder::new(header, flate2::Compression::fast());
    deflate.write_all(early).unwrap();
    deflate.flush().unwrap();
    let cut = deflate.get_ref().len();
    deflate.write_all(late).unwrap();
    let mut member = deflate.finish().unwrap();
    let mut crc = flate2::Crc::new();
    crc.update(early);
    crc.update(late);
    member.extend(crc.sum().to_le_bytes());
    member.extend(crc.amount().to_le_bytes());
    (member, length, cut)
}

fn http_chunk(piece: &[u8]) -> Vec<u8> {
    let mut framed = format!("{:x}\r\n", piece.len()).into_bytes();
    framed.extend_from_slice(piece);
    framed.extend_from_slice(b"\r\n");
    framed
}

// Each early piece is its own HTTP chunk, so splits reach the decoder at those
// boundaries. The tail and the terminating chunk are withheld until `gate` resolves.
async fn withholding_peer(
    coding: &str,
    early: Vec<Vec<u8>>,
    tail: Vec<u8>,
    gate: impl std::future::Future<Output = ()> + Send + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fields = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Encoding: {coding}\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        capture(&mut stream).await;
        stream.write_all(fields.as_bytes()).await.unwrap();
        for piece in early.iter().filter(|piece| !piece.is_empty()) {
            stream.write_all(&http_chunk(piece)).await.unwrap();
        }
        gate.await;
        let mut rest = if tail.is_empty() {
            Vec::new()
        } else {
            http_chunk(&tail)
        };
        rest.extend_from_slice(b"0\r\n\r\n");
        // The client may already have closed after a local ending.
        let _ = stream.write_all(&rest).await;
    });
    (origin, task)
}

#[tokio::test]
async fn observed_gzip_record_precedes_withheld_tail_across_fields_and_members() {
    for case in ["fields", "member", "deflate", "header-eof"] {
        let (early, tail, signal_after, expected) = match case {
            "fields" => {
                let (member, header, cut) = flagged_member(b"1\n", b"2\n");
                let mut early = member[..header]
                    .chunks(1)
                    .map(<[u8]>::to_vec)
                    .collect::<Vec<_>>();
                early.push(member[header..cut].to_vec());
                (early, member[cut..].to_vec(), 2, &b"1\n2\n"[..])
            }
            "member" => {
                let (second, cut) = flushed_member(b"2\n", b"3\n");
                (
                    vec![[gzip(b"1\n"), second[..cut].to_vec()].concat()],
                    second[cut..].to_vec(),
                    4,
                    &b"1\n2\n3\n"[..],
                )
            }
            "deflate" => {
                let (member, cut) = flushed_member(b"1\n", b"2\n");
                let mut tail = member[cut..].to_vec();
                // The sync flush byte-aligns the next block; 0xff is BFINAL with reserved type 3.
                tail[0] = 0xff;
                (vec![member[..cut].to_vec()], tail, 2, &b"1\n"[..])
            }
            _ => {
                let (first, cut) = flushed_member(b"1\n", b"2\n");
                let (next, header, _) = flagged_member(b"3\n", b"");
                (
                    vec![first[..cut].to_vec()],
                    [&first[cut..], &next[..header - 3]].concat(),
                    2,
                    &b"1\n2\n"[..],
                )
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (origin, server) = withholding_peer(
            if case == "member" { "x-gzip" } else { "gzip" },
            early,
            tail,
            async move { rx.await.expect("observation must precede the tail") },
        )
        .await;
        let mut probe = Probe {
            signal_after,
            first: Some(tx),
            retain: Some(1),
            ..Probe::default()
        };
        let out = observed(
            &Client::builder().decode_gzip(true).build().unwrap(),
            &document(&origin, 4096, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        drop(probe.first.take());
        joined(server).await;
        let ok = matches!(case, "fields" | "member");
        assert_eq!(probe.bytes, expected, "{case}");
        assert_eq!(out.streamed_bytes(), Some(expected.len()));
        assert_eq!(out.stream_prefix(), Some(&b"1"[..]));
        assert!(out.raw().is_none());
        assert_eq!(
            out.provenance(),
            Some(if ok {
                Provenance::Decoded
            } else {
                Provenance::HostDelivered
            })
        );
        assert_eq!(
            out.body_state(),
            Some(if ok {
                BodyState::Complete
            } else {
                BodyState::Failed
            }),
            "{case}"
        );
        assert_eq!(out.error().is_none(), ok);
        assert_eq!(
            out.host_error_detail(),
            (!ok).then_some("invalid or incomplete gzip response")
        );
    }
}

#[tokio::test]
async fn observed_gzip_ends_locally_while_the_peer_withholds_the_tail() {
    for action in ["decoded", "wire", "stop", "cancel", "deadline"] {
        let (member, cut) = if action == "decoded" {
            flushed_member(&vec![b'x'; 65536], b"y\n")
        } else {
            flushed_member(b"1\n", b"2\n")
        };
        assert!(cut < 4096, "the flushed prefix must fit the wire bound");
        let limit = if action == "wire" { cut - 1 } else { 4096 };
        // The tail is released only after the outcome exists.
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let (origin, server) = withholding_peer(
            "gzip",
            vec![member[..cut].to_vec()],
            member[cut..].to_vec(),
            async move {
                let _ = released.await;
            },
        )
        .await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut probe = Probe {
            first: Some(tx),
            retain: Some(1),
            stop: action == "stop",
            ..Probe::default()
        };
        let token = Cancellation::default();
        let cancel = token.clone();
        let signal = tokio::spawn(async move {
            if rx.await.is_ok() && action == "cancel" {
                cancel.cancel();
            }
        });
        let client = Client::builder()
            .timeout(Duration::from_secs(if action == "deadline" {
                1
            } else {
                30
            }))
            .decode_gzip(true)
            .build()
            .unwrap();
        let out = observed(&client, &document(&origin, limit, false), token, &mut probe).await;
        let _ = release.send(());
        joined(server).await;
        drop(probe.first.take());
        joined(signal).await;
        match action {
            "decoded" => assert_eq!(probe.bytes, vec![b'x'; 4096]),
            "wire" => assert!(b"1\n".starts_with(&probe.bytes)),
            _ => assert_eq!(probe.bytes, b"1\n", "{action}"),
        }
        assert_eq!(out.streamed_bytes(), Some(probe.bytes.len()));
        assert_eq!(out.cancelled(), action == "cancel");
        assert_eq!(out.provenance(), Some(Provenance::HostDelivered));
        let (state, cutoff, detail) = match action {
            "decoded" => (BodyState::Truncated, Some(StreamLimit::Decoded), None),
            "wire" => (BodyState::Truncated, Some(StreamLimit::Wire), None),
            "stop" => (
                BodyState::Failed,
                None,
                Some("response observation stopped"),
            ),
            "cancel" => (
                BodyState::Failed,
                None,
                Some("local cancellation during response body"),
            ),
            _ => (
                BodyState::Failed,
                None,
                Some("response body deadline exceeded"),
            ),
        };
        assert_eq!(out.body_state(), Some(state), "{action}");
        assert_eq!(out.stream_limit(), cutoff, "{action}");
        assert_eq!(out.host_error_detail(), detail, "{action}");
    }
}

#[tokio::test]
async fn observed_gzip_limits_and_buffered_controls() {
    let client = Client::builder().decode_gzip(true).build().unwrap();
    let plain = vec![b'a'; 8193];
    let compressed = gzip(&plain);
    for (coding, bytes, limit, retain, seen, state) in [
        (
            "gzip",
            compressed.clone(),
            8192,
            Some(4),
            8192,
            BodyState::Truncated,
        ),
        (
            "gzip",
            compressed.clone(),
            8193,
            Some(0),
            8193,
            BodyState::Complete,
        ),
        (
            "x-gzip",
            compressed.clone(),
            8193,
            Some(1),
            8193,
            BodyState::Complete,
        ),
        (
            "gzip",
            compressed.clone(),
            8193,
            None,
            0,
            BodyState::Complete,
        ),
        (
            "gzip, gzip",
            gzip(&compressed),
            8193,
            Some(1),
            0,
            BodyState::Complete,
        ),
        ("gzip", vec![], 8193, Some(1), 0, BodyState::Complete),
        ("gzip", gzip(b"1\n"), 8, Some(1), 0, BodyState::Truncated),
    ] {
        let (origin, server) = one_reply(response(
            "200 OK",
            &format!("Content-Encoding: {coding}\r\n"),
            &bytes,
        ))
        .await;
        let mut probe = Probe {
            retain,
            ..Probe::default()
        };
        let out = observed(
            &client,
            &document(&origin, limit, false),
            Cancellation::default(),
            &mut probe,
        )
        .await;
        joined(server).await;
        assert_eq!(probe.bytes.len(), seen);
        assert_eq!(out.body_state(), Some(state));
        if limit == 8 {
            assert_eq!(out.streamed_bytes(), Some(0));
            assert_eq!(out.host_error_detail(), None);
            assert!(out.error().is_none());
            assert_eq!(out.stream_limit(), Some(StreamLimit::Wire));
            let error = out.body_json().unwrap_err();
            assert_eq!(error.code(), Code::IncompleteBody);
            assert!(matches!(
                error.reason(),
                Some(DiagnosticReason::Limit {
                    kind: LimitKind::StreamBytes,
                    maximum: 8,
                    actual: 9
                })
            ));
        } else if seen > 0 {
            assert_eq!(probe.bytes, plain[..seen]);
            assert_eq!(out.streamed_bytes(), Some(seen));
            assert_eq!(
                out.stream_limit(),
                (state == BodyState::Truncated).then_some(StreamLimit::Decoded)
            );
            assert_eq!(out.host_error_detail(), None);
            assert_eq!(out.stream_prefix(), Some(&plain[..retain.unwrap()]));
        } else {
            assert_eq!(out.streamed_bytes(), None);
            assert_eq!(
                out.raw(),
                Some(if bytes.is_empty() {
                    &[][..]
                } else {
                    plain.as_slice()
                })
            );
        }
    }
}

#[tokio::test]
async fn observed_gzip_backpressure_limits_and_cancellation() {
    for action in ["deadline", "cancel", "stop"] {
        let (origin, server) = one_reply(response(
            "200 OK",
            "Content-Encoding: gzip\r\n",
            &gzip(&vec![b'x'; 200000]),
        ))
        .await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut probe = Probe {
            first: Some(tx),
            retain: Some(0),
            stop: action == "stop",
            block: action != "stop",
            ..Probe::default()
        };
        let client = Client::builder()
            .timeout(Duration::from_secs(1))
            .decode_gzip(true)
            .build()
            .unwrap();
        let token = Cancellation::default();
        let cancel = token.clone();
        let signal = tokio::spawn(async move {
            rx.await.expect("observer must receive decoded bytes");
            if action == "cancel" {
                cancel.cancel();
            }
        });
        let out = observed(
            &client,
            &document(&origin, 200000, false),
            token,
            &mut probe,
        )
        .await;
        drop(probe.first.take());
        joined(server).await;
        joined(signal).await;
        assert!((1..=8192).contains(&probe.bytes.len()));
        assert_eq!(out.streamed_bytes(), Some(probe.bytes.len()));
        assert_eq!(out.cancelled(), action == "cancel");
        assert_eq!(out.body_state(), Some(BodyState::Failed));
        assert_eq!(
            out.host_error_detail(),
            Some(match action {
                "cancel" => "local cancellation during response body",
                "stop" => "response observation stopped",
                _ => "response body deadline exceeded",
            })
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn observed_gzip_yields_while_decoding_empty_members() {
    struct CancelOnRead(Cancellation);
    impl advanced::ResponseObserver for CancelOnRead {
        fn retain_prefix(&mut self, _: u16, _: &[Header]) -> Option<usize> {
            let token = self.0.clone();
            tokio::spawn(async move { token.cancel() });
            Some(0)
        }
        async fn chunk(&mut self, _: u16, _: &[Header], _: &[u8]) -> bool {
            panic!("should be cancelled before data")
        }
    }
    let mut wire = gzip(b"").repeat(2000);
    wire.extend(gzip(b"1\n"));
    let (origin, server) = one_reply(response("200 OK", "Content-Encoding: gzip\r\n", &wire)).await;
    let client = Client::builder().decode_gzip(true).build().unwrap();
    let token = Cancellation::default();
    let req = prepared(&document(&origin, wire.len(), false));
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        advanced::execute_tracked_observed(
            &client,
            &req,
            token.clone(),
            &mut SendProgress::default(),
            &mut CancelOnRead(token),
        ),
    )
    .await
    .expect("observer stalled");
    joined(server).await;
    assert!(out.cancelled());
    assert_eq!(out.body_state(), Some(BodyState::Failed));
    assert_eq!(
        out.host_error_detail(),
        Some("local cancellation during response body")
    );
}
