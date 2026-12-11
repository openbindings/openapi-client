//! A declared `Content-Encoding` parameter applied to content the client writes.
use dynamic_openapi_client::{diagnostics::*, transport::PreparedRequest, *};
use serde_json::json;
use std::io::Read;

const HEADER: ParameterLocation = ParameterLocation::Header;

fn operation(version: &str, limits: Limits) -> Operation {
    Document::parse(
        json!({"openapi": version, "servers": [{"url": "https://api.example"}], "paths": {"/": {
            "post": {"operationId": "write",
                "parameters": [{"name": "Content-Encoding", "in": "header", "schema": {}}],
                "requestBody": {"content": {
                    "text/plain": {},
                    "application/json": {},
                    "multipart/form-data": {"schema": {"type": "object", "properties": {"a": {"type": "string"}}}}
                }}
            }
        }}})
        .to_string(),
        None,
        limits,
    )
    .unwrap()
    .operation_id("write")
    .unwrap()
}
fn request(version: &str) -> RequestBuilder {
    operation(version, Limits::default()).request()
}
fn field<'a>(request: &'a PreparedRequest, name: &str) -> Option<&'a [u8]> {
    request
        .headers()
        .iter()
        .find(|h| h.name().eq_ignore_ascii_case(name))
        .map(Header::value)
}
fn decoded(request: &PreparedRequest) -> Vec<u8> {
    let mut content = Vec::new();
    flate2::read::GzDecoder::new(&request.body().unwrap()[..])
        .read_to_end(&mut content)
        .unwrap();
    content
}

#[test]
fn gzip_compresses_the_content_the_client_writes() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let text = request(version)
            .media("text/plain")
            .serialized_body(&b"cpu value=1"[..])
            .parameter(HEADER, "Content-Encoding", &"GZip")
            .prepare()
            .unwrap();
        assert_eq!(field(&text, "content-encoding"), Some(&b"GZip"[..]));
        assert_eq!(field(&text, "content-type"), Some(&b"text/plain"[..]));
        // RFC 1952 §2.3: no flags, no time and an unknown operating system.
        assert_eq!(
            text.body().unwrap()[..10],
            [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]
        );
        assert_eq!(decoded(&text), b"cpu value=1");

        let json = request(version)
            .json(&json!({"a": "x".repeat(200_000)}))
            .parameter(HEADER, "Content-Encoding", &"gzip")
            .prepare()
            .unwrap();
        assert!(json.body().unwrap().len() < 1_000);
        assert_eq!(
            decoded(&json),
            json!({"a": "x".repeat(200_000)}).to_string().into_bytes()
        );

        let form = |coding| {
            request(version)
                .form(&json!({"a": "1"}))
                .parameter(HEADER, "Content-Encoding", &coding)
                .prepare()
                .unwrap()
        };
        let (plain, coded) = (form("identity"), form("gzip"));
        assert_eq!(decoded(&coded), plain.body().unwrap()[..]);
        assert_eq!(field(&coded, "content-type"), field(&plain, "content-type"));
    }
}

#[test]
fn identity_absent_empty_and_raw_content_is_left_alone() {
    let sent = |request: RequestBuilder, coding: &str| {
        let request = request
            .parameter(HEADER, "Content-Encoding", &coding)
            .prepare()
            .unwrap();
        assert_eq!(field(&request, "content-encoding"), Some(coding.as_bytes()));
        request.body().map(|body| body.to_vec())
    };
    let text = || request("3.1.2").media("text/plain");
    assert_eq!(
        sent(text().serialized_body(&b"a"[..]), "identity"),
        Some(b"a".to_vec())
    );
    for coding in ["gzip", "br", "gzip, br"] {
        assert_eq!(sent(request("3.1.2"), coding), None);
        assert_eq!(sent(text().serialized_body(&b""[..]), coding), Some(vec![]));
        assert_eq!(
            sent(text().raw_body(&b"encoded"[..]), coding),
            Some(b"encoded".to_vec())
        );
    }
}

#[test]
fn another_coding_for_content_the_client_writes_is_refused() {
    for coding in ["br", "x-gzip", "gzip, gzip", ""] {
        let error = request("3.1.2")
            .json(&json!({"a": 1}))
            .parameter(HEADER, "Content-Encoding", &coding)
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedValue, "{coding}");
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::UnsupportedContentCoding)
        );
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::Parameter { location: HEADER, name, .. })
                if name == "Content-Encoding"
        ));
        assert!(error.to_string().contains("gzip or identity"));
    }
}

#[test]
fn compressed_content_has_the_content_limit() {
    // Two bytes of text become 22 bytes of gzip.
    for (maximum, allowed) in [(21, false), (22, true)] {
        let limits = Limits {
            body_bytes: maximum,
            ..Limits::default()
        };
        let result = operation("3.1.2", limits)
            .request()
            .media("text/plain")
            .serialized_body(&b"ab"[..])
            .parameter(HEADER, "Content-Encoding", &"gzip")
            .prepare();
        assert_eq!(result.is_ok(), allowed, "{maximum}");
        if let Err(error) = result {
            assert!(matches!(
                error.reason(),
                Some(DiagnosticReason::Limit {
                    kind: LimitKind::BodyBytes,
                    maximum: 21,
                    actual: 22
                })
            ));
        }
    }
}
