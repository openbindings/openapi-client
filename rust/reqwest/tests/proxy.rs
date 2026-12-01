//! A proxy the host supplies, qualified over loopback only: a forward proxy for
//! plain http, and a CONNECT tunnel for https to a TLS origin with the public test
//! root. Each fixture proxy is a few lines of test code, not a product proxy; it
//! records what the client sent it and answers or splices bytes as scripted.
use dynamic_openapi_client::diagnostics::Code;
use dynamic_openapi_client::exact::Value;
use dynamic_openapi_client::transport::{DispatchEvidence, UploadState};
use dynamic_openapi_client::{Credential, Document, Limits, Outcome, ParameterLocation};
use dynamic_openapi_client_reqwest::{Client, ClientBuilder, proxy::Proxy, tls::Certificate};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

const TOKEN: &str = "origin-only-token";

#[derive(Debug)]
struct Captured {
    head: String,
    body: Vec<u8>,
}
impl Captured {
    fn field(&self, name: &str) -> Vec<&str> {
        self.head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
            .collect()
    }
}
async fn capture(stream: &mut (impl AsyncRead + Unpin)) -> Captured {
    let mut data = Vec::new();
    loop {
        data.push(stream.read_u8().await.unwrap());
        assert!(data.len() < 32_768);
        if data.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8(data).unwrap();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    Captured { head, body }
}
fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}
/// Nothing connects to this listener within the window.
async fn quiet(listener: &TcpListener) {
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "an unexpected connection arrived"
    );
}
/// One connection, one recorded request, then the scripted reply, if any.
fn serve(listener: TcpListener, reply: Option<Vec<u8>>) -> JoinHandle<(Captured, TcpListener)> {
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = capture(&mut stream).await;
        if let Some(reply) = reply {
            stream.write_all(&reply).await.unwrap();
        }
        drop(stream);
        (request, listener)
    })
}
fn document(origin: &str) -> Document {
    let source = serde_json::json!({
        "openapi":"3.1.0", "info":{"title":"proxy test","version":"1"},
        "servers":[{"url":origin}],
        "components":{"securitySchemes":{"bearer":{"type":"http","scheme":"bearer"}}},
        "paths":{"/items/{id}":{"post":{"operationId":"run", "security":[{"bearer":[]}],
            "parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"}},
                          {"in":"query","name":"q","schema":{"type":"string"}}],
            "requestBody":{"content":{"application/json":{"schema":{}}}},
            "responses":{"200":{"description":"ok"}}}}}
    });
    Document::parse(
        serde_json::to_vec(&source).unwrap(),
        None,
        Limits::default(),
    )
    .unwrap()
}
fn builder(origin: &str) -> ClientBuilder {
    Client::builder()
        .credential("bearer", Credential::bearer(TOKEN, vec![origin.to_owned()]))
        .user_agent("openapi-test/1.0")
        .timeout(Duration::from_secs(5))
}
async fn send(client: &Client, origin: &str) -> Outcome {
    let doc = document(origin);
    let request = doc
        .operation_id("run")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"a/b")
        .parameter(ParameterLocation::Query, "q", &"x y&z")
        .json_exact(&Value::parse(br#"{"n":1}"#, Limits::default()).unwrap());
    tokio::time::timeout(Duration::from_secs(10), client.send(request))
        .await
        .expect("send did not finish")
}

#[tokio::test]
async fn plain_http_goes_to_the_proxy_whole_in_absolute_form() {
    let (origin_listener, origin_address) = listener().await;
    let origin = format!("http://{origin_address}");
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = serve(
        proxy_listener,
        Some(response("200 OK", "", br#"{"via":"proxy"}"#)),
    );
    let client = builder(&origin)
        .proxy(
            Proxy::http(format!("http://{proxy_address}"))
                .unwrap()
                .basic_auth("proxy-user", "proxy-pass"),
        )
        .build()
        .unwrap();
    let outcome = send(&client, &origin).await;
    assert_eq!(
        outcome.received_2xx_json_exact().unwrap().raw(),
        r#"{"via":"proxy"}"#
    );
    let (received, _) = proxy.await.unwrap();
    // The exact prepared target, in absolute form; fields and body unchanged.
    assert!(
        received.head.starts_with(&format!(
            "POST {origin}/items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n"
        )),
        "{}",
        received.head
    );
    assert_eq!(received.field("host"), [origin_address.to_string()]);
    assert_eq!(received.field("authorization"), [format!("Bearer {TOKEN}")]);
    assert_eq!(received.field("user-agent"), ["openapi-test/1.0"]);
    // The host's proxy credential goes to the proxy, base64 of proxy-user:proxy-pass.
    assert_eq!(
        received.field("proxy-authorization"),
        ["Basic cHJveHktdXNlcjpwcm94eS1wYXNz"]
    );
    assert_eq!(received.body, br#"{"n":1}"#);
    quiet(&origin_listener).await;
}

#[tokio::test]
async fn a_custom_proxy_routes_each_destination_and_none_connects_directly() {
    let (proxied_listener, proxied_address) = listener().await;
    let (direct_listener, direct_address) = listener().await;
    let (proxy_listener, proxy_address) = listener().await;
    let proxy_url = format!("http://{proxy_address}");
    let proxy = serve(proxy_listener, Some(response("200 OK", "", b"{}")));
    let direct = serve(direct_listener, Some(response("200 OK", "", b"{}")));
    let (proxied, direct_origin) = (
        format!("http://{proxied_address}"),
        format!("http://{direct_address}"),
    );
    let routed = proxied_address.port();
    let client = Client::builder()
        .credential(
            "bearer",
            Credential::bearer(TOKEN, vec![proxied.clone(), direct_origin.clone()]),
        )
        .proxy(Proxy::custom(move |url| {
            (url.port() == Some(routed)).then(|| proxy_url.clone())
        }))
        .build()
        .unwrap();
    assert_eq!(send(&client, &proxied).await.status(), Some(200));
    assert_eq!(send(&client, &direct_origin).await.status(), Some(200));
    let (via_proxy, proxy_listener) = proxy.await.unwrap();
    assert!(via_proxy.head.starts_with(&format!(
        "POST {proxied}/items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n"
    )));
    let (direct, _) = direct.await.unwrap();
    assert!(
        direct
            .head
            .starts_with("POST /items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n")
    );
    quiet(&proxied_listener).await;
    quiet(&proxy_listener).await;

    // A custom proxy URL that does not parse connects directly (reqwest 0.13.5).
    let (unparsed_listener, unparsed_address) = listener().await;
    let unparsed = serve(unparsed_listener, Some(response("200 OK", "", b"{}")));
    let origin = format!("http://{unparsed_address}");
    let client = builder(&origin)
        .proxy(Proxy::custom(|_| Some("not a proxy url")))
        .build()
        .unwrap();
    assert_eq!(send(&client, &origin).await.status(), Some(200));
    let (direct, _) = unparsed.await.unwrap();
    assert!(
        direct
            .head
            .starts_with("POST /items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n")
    );
}

#[tokio::test]
async fn a_forward_proxy_407_is_the_response_and_nothing_is_retried() {
    let (origin_listener, origin_address) = listener().await;
    let origin = format!("http://{origin_address}");
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = serve(
        proxy_listener,
        Some(response(
            "407 Proxy Authentication Required",
            "Proxy-Authenticate: Basic realm=\"loopback\"\r\n",
            br#"{"proxy":"denied"}"#,
        )),
    );
    let client = builder(&origin)
        .proxy(Proxy::all(format!("http://{proxy_address}")).unwrap())
        .build()
        .unwrap();
    let outcome = send(&client, &origin).await;
    assert!(outcome.error().is_none());
    assert_eq!(outcome.dispatch(), DispatchEvidence::Dispatched);
    assert_eq!(outcome.upload(), UploadState::Unknown);
    assert_eq!(outcome.status(), Some(407));
    let challenge: Vec<_> = outcome
        .headers()
        .unwrap()
        .iter()
        .filter(|h| h.name() == "proxy-authenticate")
        .map(|h| h.value())
        .collect();
    assert_eq!(challenge, [b"Basic realm=\"loopback\"".as_slice()]);
    assert_eq!(outcome.raw().unwrap(), br#"{"proxy":"denied"}"#);
    assert_eq!(
        outcome.received_2xx_json_exact().unwrap_err().code(),
        Code::HttpStatus
    );
    let (received, proxy_listener) = proxy.await.unwrap();
    assert!(received.field("proxy-authorization").is_empty());
    quiet(&proxy_listener).await;
    quiet(&origin_listener).await;
}

#[tokio::test]
async fn a_redirect_through_a_forward_proxy_is_never_followed() {
    let (origin_listener, origin_address) = listener().await;
    let origin = format!("http://{origin_address}");
    let (destination_listener, destination_address) = listener().await;
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = serve(
        proxy_listener,
        Some(response(
            "307 Temporary Redirect",
            &format!("Location: http://{destination_address}/moved\r\n"),
            b"",
        )),
    );
    let client = builder(&origin)
        .proxy(Proxy::http(format!("http://{proxy_address}")).unwrap())
        .build()
        .unwrap();
    let outcome = send(&client, &origin).await;
    assert_eq!(outcome.status(), Some(307));
    assert!(outcome.error().is_none());
    let (_, proxy_listener) = proxy.await.unwrap();
    quiet(&proxy_listener).await;
    quiet(&destination_listener).await;
    quiet(&origin_listener).await;
}

#[tokio::test]
async fn a_forward_proxy_failure_after_the_request_is_not_replayed() {
    let (_origin_listener, origin_address) = listener().await;
    let origin = format!("http://{origin_address}");
    let (proxy_listener, proxy_address) = listener().await;
    // The proxy reads the whole request and closes without answering.
    let proxy = serve(proxy_listener, None);
    let client = builder(&origin)
        .proxy(Proxy::http(format!("http://{proxy_address}")).unwrap())
        .build()
        .unwrap();
    let outcome = send(&client, &origin).await;
    assert!(outcome.error().is_some());
    assert!(outcome.status().is_none());
    assert_eq!(outcome.dispatch(), DispatchEvidence::Dispatched);
    assert_eq!(outcome.upload(), UploadState::Unknown);
    let (received, proxy_listener) = proxy.await.unwrap();
    assert_eq!(received.body, br#"{"n":1}"#);
    quiet(&proxy_listener).await;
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
/// A TLS origin that records one request and answers it, if a reply is given.
async fn tls_origin(reply: Option<Vec<u8>>) -> (String, SocketAddr, JoinHandle<Captured>) {
    let (listener, address) = listener().await;
    let acceptor = tls_acceptor();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = acceptor.accept(stream).await.unwrap();
        let request = capture(&mut stream).await;
        if let Some(reply) = reply {
            stream.write_all(&reply).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        request
    });
    (format!("https://{address}"), address, task)
}
/// Answer one CONNECT with `reply`; on 200, splice the tunnel to `origin`.
/// Returns the CONNECT request and the listener, for later quiet checks.
fn connect_proxy(
    listener: TcpListener,
    reply: &'static str,
    origin: SocketAddr,
) -> JoinHandle<(Captured, TcpListener)> {
    tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let connect = capture(&mut client).await;
        client.write_all(reply.as_bytes()).await.unwrap();
        if reply.starts_with("HTTP/1.1 200") {
            tokio::spawn(async move {
                let mut upstream = TcpStream::connect(origin).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
        (connect, listener)
    })
}
fn tls_builder(origin: &str, proxy: SocketAddr) -> ClientBuilder {
    builder(origin)
        .add_root_certificate(Certificate::from_pem(include_bytes!("fixtures/ca.pem")).unwrap())
        .proxy(Proxy::https(format!("http://{proxy}")).unwrap())
}

#[tokio::test]
async fn https_goes_through_a_connect_tunnel_the_proxy_cannot_read() {
    let (origin, origin_address, server) =
        tls_origin(Some(response("200 OK", "", br#"{"tls":true}"#))).await;
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = connect_proxy(
        proxy_listener,
        "HTTP/1.1 200 Connection established\r\n\r\n",
        origin_address,
    );
    let client = tls_builder(&origin, proxy_address).build().unwrap();
    let outcome = send(&client, &origin).await;
    assert_eq!(
        outcome.received_2xx_json_exact().unwrap().raw(),
        r#"{"tls":true}"#
    );
    let (connect, proxy_listener) = proxy.await.unwrap();
    // The proxy sees the destination authority and the configured User-Agent only.
    assert!(
        connect
            .head
            .starts_with(&format!("CONNECT {origin_address} HTTP/1.1\r\n")),
        "{}",
        connect.head
    );
    assert_eq!(connect.field("host"), [origin_address.to_string()]);
    assert_eq!(connect.field("user-agent"), ["openapi-test/1.0"]);
    assert!(!connect.head.contains(TOKEN));
    assert!(connect.field("authorization").is_empty());
    let received = server.await.unwrap();
    assert!(
        received
            .head
            .starts_with("POST /items/a%2Fb?q=x%20y%26z HTTP/1.1\r\n")
    );
    assert_eq!(received.field("authorization"), [format!("Bearer {TOKEN}")]);
    assert_eq!(received.body, br#"{"n":1}"#);
    quiet(&proxy_listener).await;
}

#[tokio::test]
async fn a_connect_407_fails_the_connection_without_a_response_or_retry() {
    let (origin_listener, origin_address) = listener().await;
    let origin = format!("https://{origin_address}");
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = connect_proxy(
        proxy_listener,
        "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"loopback\"\r\nContent-Length: 0\r\n\r\n",
        origin_address,
    );
    let client = tls_builder(&origin, proxy_address).build().unwrap();
    let outcome = send(&client, &origin).await;
    assert_eq!(outcome.error().unwrap().code(), Code::TransportFailure);
    assert!(outcome.status().is_none());
    assert_eq!(
        outcome.host_error_detail(),
        Some("connection or TLS establishment failed")
    );
    assert_eq!(outcome.dispatch(), DispatchEvidence::Dispatched);
    assert_eq!(outcome.upload(), UploadState::Unknown);
    let (_, proxy_listener) = proxy.await.unwrap();
    quiet(&proxy_listener).await;
    quiet(&origin_listener).await;
}

#[tokio::test]
async fn a_tunnel_failure_after_the_request_is_not_replayed() {
    // The origin reads the whole request inside the tunnel and closes without answering.
    let (origin, origin_address, server) = tls_origin(None).await;
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = connect_proxy(
        proxy_listener,
        "HTTP/1.1 200 Connection established\r\n\r\n",
        origin_address,
    );
    let client = tls_builder(&origin, proxy_address).build().unwrap();
    let outcome = send(&client, &origin).await;
    assert!(outcome.error().is_some());
    assert!(outcome.status().is_none());
    assert_eq!(outcome.upload(), UploadState::Unknown);
    assert_eq!(server.await.unwrap().body, br#"{"n":1}"#);
    let (_, proxy_listener) = proxy.await.unwrap();
    quiet(&proxy_listener).await;
}

#[tokio::test]
async fn a_redirect_through_a_tunnel_is_never_followed() {
    let (destination_listener, destination_address) = listener().await;
    let (origin, origin_address, server) = tls_origin(Some(response(
        "307 Temporary Redirect",
        &format!("Location: https://{destination_address}/moved\r\n"),
        b"",
    )))
    .await;
    let (proxy_listener, proxy_address) = listener().await;
    let proxy = connect_proxy(
        proxy_listener,
        "HTTP/1.1 200 Connection established\r\n\r\n",
        origin_address,
    );
    let client = tls_builder(&origin, proxy_address).build().unwrap();
    let outcome = send(&client, &origin).await;
    assert_eq!(outcome.status(), Some(307));
    server.await.unwrap();
    let (_, proxy_listener) = proxy.await.unwrap();
    quiet(&proxy_listener).await;
    quiet(&destination_listener).await;
}
