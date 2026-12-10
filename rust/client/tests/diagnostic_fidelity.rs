use dynamic_openapi_client::{diagnostics::*, exact::*, transport::*, *};

#[test]
fn checked_serde_string_limit_reports_encoded_size() {
    let e = Value::from_serializable(
        &"x".repeat(1_000_000),
        Limits {
            document_bytes: 8,
            ..Limits::default()
        },
    )
    .unwrap_err();
    println!("checked Serde reason: {:?}", e.reason());
    assert_eq!(
        e.reason(),
        Some(&DiagnosticReason::Limit {
            kind: LimitKind::DocumentBytes,
            maximum: 8,
            actual: 1_000_002
        })
    );
}
#[test]
fn malformed_response_reports_json_error_without_a_cause() {
    use std::{
        error::Error,
        future::Future,
        task::{Context, Poll, Waker},
    };
    let doc=Document::parse(r#"{"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"paths":{"/":{"get":{"operationId":"get"}}}}"#,None,Limits::default()).unwrap();
    let req = doc
        .operation_id("get")
        .unwrap()
        .request()
        .prepare()
        .unwrap();
    let host = HostCapabilities::programmable();
    let fut = req.invoke(Cancellation::default(), &host, |_, _| async {
        TransportResult {
            response: Some(ResponseInput::new(
                200,
                vec![Header::new("Content-Type", "application/json")],
                b"{".as_slice().into(),
                BodyState::Complete,
                Provenance::Wire,
            )),
            upload: UploadState::Complete,
            error_detail: None,
        }
    });
    let Poll::Ready(out) = Box::pin(fut)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("pending")
    };
    let e = out.body_json().unwrap_err();
    println!("malformed response cause: {:?}", e.source());
    assert_eq!(e.code(), Code::InvalidJson);
    assert!(e.source().is_none());
}
#[test]
fn parse_diagnostic_has_no_source_chain() {
    use std::error::Error;
    let e = Value::parse("{", Limits::default()).unwrap_err();
    assert!(e.source().is_none());
    assert_eq!(e.clone(), e);
}

#[test]
fn json_syntax_preserves_the_reason_and_offending_byte() {
    for (source, offending, reason) in [
        ("{\n\"café\":\"ab\u{1}c\"}", "\u{1}", "control character"),
        ("{\"x\":\"ab\ncd\"}", "\n", "control character"),
        (r#"{"a":1 "b":2}"#, "\"b\"", "expected"),
        (r#"{"a" 1}"#, "1", "expected `:`"),
        (r#"{"a":1 /*comment*/}"#, "/", "comment"),
        (r#"{"a":1,}"#, "}", "trailing comma"),
        (r#"{"a":1}]"#, "]", "trailing characters"),
    ] {
        let error = Value::parse(source, Limits::default()).unwrap_err();
        assert_eq!(error.code(), Code::InvalidJson);
        assert_eq!(
            error.location().unwrap().start,
            source.find(offending).unwrap(),
            "{source:?}"
        );
        assert!(error.to_string().contains(reason), "{source:?}: {error}");
        assert!(error.reason().is_some());
    }
}

#[test]
fn json_description_keeps_syntax_details_when_yaml_also_refuses() {
    let source = b"{\n  \"openapi\":\"3.1.\x010\"}";
    let error = Document::parse(source, None, Limits::default()).unwrap_err();
    assert_eq!(
        error.location().unwrap().start,
        source.iter().position(|b| *b == 1).unwrap()
    );
    assert!(
        matches!(error.reason(), Some(DiagnosticReason::JsonSyntax { message }) if message.contains("control character"))
    );
    assert!(Document::parse("{openapi: '3.1.2', paths: {}}", None, Limits::default()).is_ok());
}

#[test]
fn truncated_json_points_to_the_end_of_text() {
    for input in ["{", "{\r\n  \"a\":", "{\"a\":\"é", "{\"a\":\"🙂"] {
        let error = Value::parse(input, Limits::default()).unwrap_err();
        assert_eq!(error.code(), Code::InvalidJson);
        assert!(matches!(
            error.reason(),
            Some(DiagnosticReason::JsonSyntax { message }) if message.starts_with("EOF")
        ));
        let location = error.location().unwrap();
        assert_eq!(
            (location.start, location.end),
            (input.len(), input.len()),
            "{input:?}"
        );
    }
}
