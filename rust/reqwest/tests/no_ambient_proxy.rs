//! The companion reads no proxy configuration from its environment, with or
//! without an explicit proxy. This binary holds this one test because it sets
//! process environment variables before any other thread exists.
use dynamic_openapi_client::{Document, Limits};
use dynamic_openapi_client_reqwest::{Client, proxy::Proxy};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

#[test]
fn environment_proxy_variables_are_never_read() {
    // Point every proxy variable at a trap that must see no connection.
    let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let trap_url = format!("http://{}", trap.local_addr().unwrap());
    for name in VARIABLES {
        // SAFETY: this binary's only test runs here, before it starts a runtime
        // or any thread, so nothing reads the environment concurrently.
        unsafe { std::env::set_var(name, &trap_url) };
    }
    for name in ["NO_PROXY", "no_proxy"] {
        // SAFETY: as above.
        unsafe { std::env::remove_var(name) };
    }
    trap.set_nonblocking(true).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let trap = TcpListener::from_std(trap).unwrap();
        // Default; an https-only explicit proxy that cannot match an http request;
        // and a custom proxy that routes nothing. Each connects directly.
        for client in [
            Client::new().unwrap(),
            Client::builder()
                .proxy(Proxy::https(trap_url.clone()).unwrap())
                .build()
                .unwrap(),
            Client::builder()
                .proxy(Proxy::custom(|_| None::<String>))
                .build()
                .unwrap(),
        ] {
            let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = origin.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = origin.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(stream.read_u8().await.unwrap());
                }
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                String::from_utf8(head).unwrap()
            });
            let document = Document::parse(
                format!(
                    r#"{{"openapi":"3.1.0","servers":[{{"url":"http://{address}"}}],
                    "paths":{{"/":{{"get":{{"operationId":"read"}}}}}}}}"#
                ),
                None,
                Limits::default(),
            )
            .unwrap();
            let request = document.operation_id("read").unwrap().request();
            let outcome = tokio::time::timeout(Duration::from_secs(5), client.send(request))
                .await
                .expect("send did not finish: the silent trap may hold it as a proxy");
            assert_eq!(outcome.status(), Some(204));
            // Origin form: the request came straight to the origin, not via a proxy.
            assert!(server.await.unwrap().starts_with("GET / HTTP/1.1\r\n"));
            assert!(
                tokio::time::timeout(Duration::from_millis(100), trap.accept())
                    .await
                    .is_err(),
                "an environment proxy was used"
            );
        }
    });
}
