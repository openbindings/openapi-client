//! The explicit redirect step: method and content rules, Location resolution,
//! credential and cookie handling by origin, downgrade and chain limits, and the
//! response evidence the step requires. The step derives requests and never sends.
use dynamic_openapi_client::inspect::Method;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, transport::*};
use std::{
    cell::Cell,
    future::Future,
    sync::Arc,
    task::{Context, Poll, Waker},
};

const DOC: &str = r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example/v1"}],
"components":{"securitySchemes":{
  "bearer":{"type":"http","scheme":"bearer"},
  "key":{"type":"apiKey","in":"query","name":"api_key"},
  "session":{"type":"apiKey","in":"cookie","name":"session"},
  "header":{"type":"apiKey","in":"header","name":"X-Api-Key"}}},
"paths":{"/items/{id}":{
  "parameters":[
    {"in":"path","name":"id","required":true,"schema":{"type":"string"}},
    {"in":"query","name":"q","schema":{"type":"string"}},
    {"in":"cookie","name":"theme","schema":{"type":"string"}},
    {"in":"header","name":"X-Auth-Token","schema":{"type":"string"}}],
  "get":{"operationId":"get","requestBody":{"content":{"application/octet-stream":{}}}},
  "head":{"operationId":"head"},
  "post":{"operationId":"post","requestBody":{"content":{"application/json":{}}},"parameters":[
    {"in":"header","name":"Content-Encoding","schema":{"type":"string"}}]},
  "put":{"operationId":"put","parameters":[
    {"in":"header","name":"Content-Length","required":true,"schema":{"type":"integer"}}],
    "requestBody":{"content":{"application/json":{}}}},
  "delete":{"operationId":"delete"},
  "patch":{"operationId":"secured","security":[{"bearer":[],"key":[],"session":[],"header":[]}],
    "requestBody":{"content":{"application/json":{}}}}}}}"#;
const ORIGIN: &str = "https://api.example";

fn origins() -> Vec<String> {
    vec![ORIGIN.to_owned()]
}

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = Box::pin(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("in-memory host suspended"),
    }
}
fn parse(limits: Limits) -> Document {
    Document::parse(DOC, None, limits).unwrap()
}
fn request(document: &Document, operation: &str) -> RequestBuilder {
    document
        .operation_id(operation)
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"alpha")
}
fn secured(document: &Document) -> PreparedRequest {
    request(document, "secured")
        .parameter(ParameterLocation::Query, "q", &"x")
        .parameter(ParameterLocation::Cookie, "theme", &"dark")
        .json(&serde_json::json!({"a": 1}))
        .header(Header::new("X-Trace", "trace-1"))
        .credential("bearer", Credential::bearer("TOKEN", origins()))
        .credential("key", Credential::api_key("KEY", origins()))
        .credential("session", Credential::api_key("SESSION", origins()))
        .credential("header", Credential::api_key("HEADER-KEY", origins()))
        .prepare()
        .unwrap()
}
/// Invoke `request` once against a fixture host returning this response.
fn respond(request: &PreparedRequest, input: ResponseInput) -> Outcome {
    ready(request.invoke(
        Cancellation::default(),
        &HostCapabilities::programmable(),
        |_, _| async move {
            TransportResult {
                response: Some(input),
                upload: UploadState::Complete,
                error_detail: None,
            }
        },
    ))
}
fn response(status: u16, headers: Vec<Header>) -> ResponseInput {
    let mut input = ResponseInput::new(
        status,
        headers,
        Arc::from(br#"{"moved":true}"#.as_slice()),
        BodyState::Complete,
        Provenance::Wire,
    );
    input.header_fidelity = HeaderFidelity::HostProcessed;
    input.header_delivery = HeaderDelivery::Complete;
    input
}
fn follow(
    request: &PreparedRequest,
    status: u16,
    location: &str,
) -> Result<Option<PreparedRequest>, Diagnostic> {
    let outcome = respond(
        request,
        response(status, vec![Header::new("Location", location)]),
    );
    request.follow_redirect(&outcome)
}
fn next(request: &PreparedRequest, status: u16, location: &str) -> PreparedRequest {
    follow(request, status, location).unwrap().unwrap()
}
fn names(request: &PreparedRequest) -> Vec<String> {
    request
        .headers()
        .iter()
        .map(|h| h.name().to_ascii_lowercase())
        .collect()
}
fn value<'a>(request: &'a PreparedRequest, name: &str) -> Option<&'a [u8]> {
    request
        .headers()
        .iter()
        .find(|h| h.name().eq_ignore_ascii_case(name))
        .map(Header::value)
}
fn redirect_refusal(error: &Diagnostic, code: Code, reason: RedirectRefusal) {
    assert_eq!(error.code(), code);
    assert_eq!(error.reason(), Some(&DiagnosticReason::Redirect(reason)));
}

#[test]
fn required_length_leaves_framing_to_the_transport() {
    let document = parse(Limits::default());
    let mut fetch = HostCapabilities::programmable();
    fetch.forbidden_headers.push("content-length".into());
    for request in [
        request(&document, "put").prepare().unwrap(),
        request(&document, "put").json(&"data").prepare().unwrap(),
    ] {
        assert!(request.requires_content_length());
        assert!(
            !request
                .headers()
                .iter()
                .any(|h| h.name().eq_ignore_ascii_case("content-length"))
        );
        fetch.admit(&request).unwrap();
    }
}

#[test]
fn each_redirect_status_sets_method_and_content() {
    let document = parse(Limits::default());
    let prepare = |operation: &str| {
        let builder = request(&document, operation);
        match operation {
            "post" | "put" => builder.json(&serde_json::json!({"a": 1})),
            "get" => builder.raw_body(b"bytes".as_slice()),
            _ => builder,
        }
        .prepare()
        .unwrap()
    };
    use Method::*;
    // (operation, status, next method, whether content follows)
    for (operation, status, method, content) in [
        ("post", 301, Get, false),
        ("post", 302, Get, false),
        ("post", 303, Get, false),
        ("post", 307, Post, true),
        ("post", 308, Post, true),
        ("put", 301, Put, true),
        ("put", 302, Put, true),
        ("put", 303, Get, false),
        ("put", 307, Put, true),
        ("put", 308, Put, true),
        ("get", 301, Get, true),
        ("get", 302, Get, true),
        ("get", 303, Get, true),
        ("get", 307, Get, true),
        ("get", 308, Get, true),
        ("delete", 301, Delete, true),
        ("delete", 302, Delete, true),
        ("delete", 303, Get, false),
        ("delete", 307, Delete, true),
        ("delete", 308, Delete, true),
        ("head", 301, Head, true),
        ("head", 302, Head, true),
        ("head", 303, Head, true),
        ("head", 307, Head, true),
        ("head", 308, Head, true),
    ] {
        let original = prepare(operation);
        assert_eq!(original.requires_content_length(), operation == "put");
        assert_eq!(value(&original, "content-length"), None);
        let derived = next(&original, status, "/v1/moved");
        assert!(!derived.requires_content_length());
        assert_eq!(derived.method(), method, "{operation} {status}");
        assert_eq!(derived.target(), "https://api.example/v1/moved");
        match (original.body(), content) {
            (Some(body), true) => {
                assert!(Arc::ptr_eq(body, derived.body().unwrap()));
                assert_eq!(derived.body_kind(), original.body_kind());
                assert_eq!(
                    value(&derived, "content-type"),
                    value(&original, "content-type")
                );
            }
            (_, true) => assert!(derived.body().is_none()),
            (_, false) => {
                assert!(derived.body().is_none(), "{operation} {status}");
                assert_eq!(derived.body_kind(), "absent");
                assert_eq!(value(&derived, "content-type"), None);
            }
        }
    }
}

#[test]
fn non_redirect_statuses_and_absent_location_are_final() {
    let document = parse(Limits::default());
    let original = request(&document, "get").prepare().unwrap();
    for status in [200, 201, 204, 300, 304, 305, 306, 309, 399, 400, 404, 500] {
        assert!(follow(&original, status, "/v1/moved").unwrap().is_none());
    }
    for status in [301, 302, 303, 307, 308] {
        let outcome = respond(
            &original,
            response(status, vec![Header::new("X-Other", "v")]),
        );
        assert!(original.follow_redirect(&outcome).unwrap().is_none());
    }
    // A final response needs no particular header evidence.
    let mut final_response = response(200, vec![Header::new("Location", "/v1/x")]);
    final_response.header_delivery = HeaderDelivery::Unspecified;
    let outcome = respond(&original, final_response);
    assert!(original.follow_redirect(&outcome).unwrap().is_none());
    // No response arrived: nothing to follow; the outcome keeps its own error.
    let refused = Outcome::not_dispatched(Diagnostic::new(Code::Cancelled), true, None);
    assert!(original.follow_redirect(&refused).unwrap().is_none());
    let failed = ready(original.invoke(
        Cancellation::default(),
        &HostCapabilities::programmable(),
        |_, _| async {
            TransportResult {
                response: None,
                upload: UploadState::Unknown,
                error_detail: Some("connection reset".into()),
            }
        },
    ));
    assert!(original.follow_redirect(&failed).unwrap().is_none());
    assert_eq!(failed.error().unwrap().code(), Code::TransportFailure);
}

#[test]
fn relative_and_absolute_locations_resolve_against_the_target() {
    let document = parse(Limits::default());
    let original = request(&document, "get")
        .parameter(ParameterLocation::Query, "q", &"x")
        .prepare()
        .unwrap();
    assert_eq!(original.target(), "https://api.example/v1/items/alpha?q=x");
    for (location, target) in [
        ("next", "https://api.example/v1/items/next"),
        ("../other", "https://api.example/v1/other"),
        ("./a/./b/../c", "https://api.example/v1/items/a/c"),
        ("/root", "https://api.example/root"),
        ("/a//b/", "https://api.example/a//b/"),
        ("?q=2", "https://api.example/v1/items/alpha?q=2"),
        ("", "https://api.example/v1/items/alpha?q=x"),
        ("#section", "https://api.example/v1/items/alpha?q=x"),
        ("next#section", "https://api.example/v1/items/next"),
        ("%2e%2e/encoded", "https://api.example/v1/encoded"),
        ("./a/.%2E/b/%2E/c", "https://api.example/v1/items/b/c"),
        ("a%2eb/%252e", "https://api.example/v1/items/a%2eb/%252e"),
        ("https:next", "https://api.example/v1/items/next"),
        ("https:///other.example", "https://other.example/"),
        (r"..\other", "https://api.example/v1/other"),
        ("/café au lait", "https://api.example/caf%C3%A9%20au%20lait"),
        (
            "?q='&q=%2f&flag&&q=+#fragment",
            "https://api.example/v1/items/alpha?q=%27&q=%2f&flag&&q=+",
        ),
        ("//cdn.example/file", "https://cdn.example/file"),
        (
            "https://other.example/x/../y?z=1#top",
            "https://other.example/y?z=1",
        ),
        (
            "HTTPS://API.Example:8443/A/%7e?",
            "https://api.example:8443/A/%7e?",
        ),
        ("https://other.example", "https://other.example/"),
        ("https://other.example?q=1", "https://other.example/?q=1"),
        ("//Other.Example:443", "https://other.example/"),
        ("https://other.example:/x", "https://other.example/x"),
        ("https://other.example:0443/x", "https://other.example/x"),
        (
            "https://other.example:08443/x",
            "https://other.example:8443/x",
        ),
        ("https://[2001:DB8::1]:443/x", "https://[2001:db8::1]/x"),
        ("https://127.1/", "https://127.0.0.1/"),
        ("https://[0:0:0:0:0:0:0:1]/", "https://[::1]/"),
        ("https://Ex%4a%4Ample.test/", "https://exjjmple.test/"),
    ] {
        assert_eq!(
            next(&original, 302, location).target(),
            target,
            "{location}"
        );
    }
}

#[test]
fn unusable_locations_refuse_with_a_controlled_reason() {
    let document = parse(Limits::default());
    let original = request(&document, "get").prepare().unwrap();
    for location in [
        b"ftp://api.example/file".as_slice(),
        b"mailto:someone@example.com",
        b"urn:isbn:0451450523",
        b"https://",
        b"https://[invalid]/",
        b"https://bad%2fhost/",
        b"https://user:SECRET@api.example/",
        b"https://user@api.example/",
        b"https://api.example:99999/",
        b"/bad%zzescape",
        b"/latin\xe9",
    ] {
        let outcome = respond(
            &original,
            response(302, vec![Header::new("Location", location)]),
        );
        let error = original.follow_redirect(&outcome).unwrap_err();
        redirect_refusal(&error, Code::InvalidDestination, RedirectRefusal::Location);
        assert_eq!(error.context(), Some(&DiagnosticContext::PreparedRequest));
        assert!(!format!("{error} {error:?}").contains("SECRET"));
    }
    let outcome = respond(
        &original,
        response(
            302,
            vec![
                Header::new("Location", "/v1/one"),
                Header::new("location", "/v1/two"),
            ],
        ),
    );
    redirect_refusal(
        &original.follow_redirect(&outcome).unwrap_err(),
        Code::InvalidDestination,
        RedirectRefusal::Location,
    );
}

#[test]
fn same_origin_redirect_keeps_header_and_cookie_credentials_and_targets_the_location() {
    let document = parse(Limits::default());
    let original = secured(&document);
    assert_eq!(
        original.target(),
        "https://api.example/v1/items/alpha?q=x&api_key=KEY"
    );
    assert_eq!(
        value(&original, "cookie"),
        Some(b"theme=dark; session=SESSION".as_slice())
    );
    // The target is the resolved Location: no query pair is added or removed,
    // so a query credential reaches it only when the Location carries it.
    for (location, target) in [
        ("/v2/items/alpha", "https://api.example/v2/items/alpha"),
        ("?page=2", "https://api.example/v1/items/alpha?page=2"),
        ("/v2?", "https://api.example/v2?"),
        ("", "https://api.example/v1/items/alpha?q=x&api_key=KEY"),
        (
            "/v2?q=x&api_key=KEY",
            "https://api.example/v2?q=x&api_key=KEY",
        ),
        (
            "/v2?api_key=KEY&q=x",
            "https://api.example/v2?api_key=KEY&q=x",
        ),
        ("/v2?api_key=OTHER", "https://api.example/v2?api_key=OTHER"),
        ("/v2?api_key", "https://api.example/v2?api_key"),
        // Host case and an explicit default port compare as the same origin
        // and are written in the normal form.
        ("https://API.EXAMPLE:443/v3", "https://api.example/v3"),
        ("https://%61pi.example/v3", "https://api.example/v3"),
    ] {
        let derived = next(&original, 307, location);
        assert_eq!(derived.target(), target, "{location}");
        assert_eq!(names(&derived), names(&original), "{location}");
        assert_eq!(derived.headers(), original.headers());
        // A derived request keeps the provenance a second hop needs.
        let again = next(&derived, 308, "/v4");
        assert!(again.target().ends_with("/v4"), "{location}");
        assert_eq!(again.headers(), original.headers());
        let away = next(&derived, 308, "https://other.example/v4");
        assert_eq!(away.target(), "https://other.example/v4");
    }
}

#[test]
fn cross_origin_redirect_removes_header_and_cookie_credentials_and_targets_the_location() {
    let document = parse(Limits::default());
    let original = secured(&document);
    // The step removes what the request carries; the Location is the server's.
    for (location, target) in [
        (
            "https://other.example/files?api_key=OTHER",
            "https://other.example/files?api_key=OTHER",
        ),
        ("//cdn.example/blob", "https://cdn.example/blob"),
        ("//%63dn.example/blob", "https://cdn.example/blob"),
        ("https://api.example:8443/v1", "https://api.example:8443/v1"),
    ] {
        let derived = next(&original, 307, location);
        assert_eq!(derived.target(), target, "{location}");
        assert_eq!(names(&derived), ["x-trace", "content-type"], "{location}");
        assert_eq!(derived.method(), Method::Patch);
        assert!(Arc::ptr_eq(
            original.body().unwrap(),
            derived.body().unwrap()
        ));
        // Nothing removed can return on a later hop back to the original origin.
        let back = next(&derived, 307, "https://api.example/v1/back");
        assert_eq!(back.target(), "https://api.example/v1/back");
        assert_eq!(names(&back), ["x-trace", "content-type"]);
    }
    // Fields the caller supplied as credential-bearing are removed as well.
    let original = request(&document, "post")
        .json(&serde_json::json!({}))
        .header(Header::new("Authorization", "Bearer caller"))
        .header(Header::new("Proxy-Authorization", "Basic cHJveHk6cHc="))
        .header(Header::sensitive("X-Signature", "signed"))
        .header(Header::new("X-Trace", "trace-1"))
        .prepare()
        .unwrap();
    let derived = next(&original, 308, "https://other.example/v1");
    assert_eq!(names(&derived), ["x-trace", "content-type"]);
    let same = next(&original, 308, "/v2");
    assert_eq!(same.headers(), original.headers());
}

#[test]
fn a_whole_query_key_stays_at_its_origin() {
    let document = Document::parse(r#"{
        "openapi":"3.2.1", "servers":[{"url":"https://api.example"}],
        "components":{"securitySchemes":{"key":{"type":"apiKey","in":"query","name":"ticket"}}},
        "paths":{"/items":{"get":{"operationId":"items","security":[{"key":[]},{}],
            "parameters":[{"name":"filter","in":"querystring","content":{"application/x-www-form-urlencoded":{
                "schema":{"type":"object","properties":{"ticket":{"type":"string"}}}
            }}}]}}}
    }"#, None, Limits::default()).unwrap();
    let operation = document.operation_id("items").unwrap();
    for (supplied, election) in [(false, 0), (true, 0), (true, 1)] {
        let field = form::FormField::value("ticket", &"key-value", Limits::default()).unwrap();
        let builder = operation.request().security(election);
        let builder = if supplied {
            builder.querystring_fields("filter", [field])
        } else {
            builder.querystring_fields("filter", []).credential(
                "key",
                Credential::api_key("key-value", vec![ORIGIN.to_owned()]),
            )
        };
        let original = builder.prepare().unwrap();
        assert_eq!(
            original.target(),
            "https://api.example/items?ticket=key-value"
        );
        assert!(
            follow(&original, 307, "https://other.example/moved")
                .unwrap()
                .is_some()
        );
        assert!(
            follow(&original, 307, "https://api.example/moved?ticket=key-value")
                .unwrap()
                .is_some()
        );
        let error = follow(
            &original,
            307,
            "https://other.example/moved?ticket=key-value",
        )
        .unwrap_err();
        credential_refusal(&error, "key");
    }
}

/// The scheme named by a credential-origin refusal.
fn credential_refusal(error: &Diagnostic, scheme: &str) {
    assert_eq!(error.code(), Code::CredentialOrigin);
    assert!(
        matches!(error.context(), Some(DiagnosticContext::Credential { scheme: s }) if s == scheme)
    );
    let display = format!("{error} {error:?}");
    assert!(!display.contains("KEY"), "{display}");
}

#[test]
fn a_location_that_repeats_a_query_credential_outside_its_grant_is_refused() {
    let document = parse(Limits::default());
    let original = secured(&document);
    // The key is granted to https://api.example alone. A Location that repeats it
    // for another origin would send it there, so the step derives nothing.
    for location in [
        "https://other.example/v1/items/alpha?q=x&api_key=KEY",
        "https://other.example/v1?api%5Fkey=%4BEY",
        "//cdn.example/blob?api_key=KEY",
        "https://api.example:8443/v1?api_key=KEY",
    ] {
        let error = follow(&original, 307, location).unwrap_err();
        credential_refusal(&error, "key");
    }
    // The 3xx stays the final outcome, and it can still be read.
    let outcome = respond(
        &original,
        response(
            307,
            vec![Header::new(
                "Location",
                "https://other.example/v1?api_key=KEY",
            )],
        ),
    );
    assert!(original.follow_redirect(&outcome).is_err());
    assert_eq!(outcome.status(), Some(307));
    assert!(outcome.error().is_none());
    assert_eq!(
        outcome.header("location"),
        Some(b"https://other.example/v1?api_key=KEY".as_slice())
    );
    // A grant that names the other origin lets the key follow there, while the
    // header and cookie credentials still stay behind.
    let granted = || vec![ORIGIN.to_owned(), "https://OTHER.example:443".to_owned()];
    let wider = request(&document, "secured")
        .json(&serde_json::json!({"a": 1}))
        .credential("bearer", Credential::bearer("TOKEN", granted()))
        .credential("key", Credential::api_key("KEY", granted()))
        .credential("session", Credential::api_key("SESSION", granted()))
        .credential("header", Credential::api_key("HEADER-KEY", granted()))
        .prepare()
        .unwrap();
    let derived = next(&wider, 307, "https://other.example/v1?api_key=KEY");
    assert_eq!(derived.target(), "https://other.example/v1?api_key=KEY");
    assert_eq!(derived.credential_schemes(), ["key"]);
    assert_eq!(names(&derived), ["content-type"]);
    // A second hop applies the same grant.
    let error = follow(&derived, 307, "https://third.example/?api_key=KEY").unwrap_err();
    credential_refusal(&error, "key");
}

#[test]
fn a_header_parameter_marked_sensitive_is_removed_on_another_origin() {
    let document = parse(Limits::default());
    let marked = request(&document, "head")
        .sensitive_parameter(ParameterLocation::Header, "X-Auth-Token", &"SECRET")
        .sensitive_parameter(ParameterLocation::Cookie, "theme", &"dark")
        .prepare()
        .unwrap();
    assert!(marked.headers().iter().all(Header::is_sensitive));
    assert_eq!(value(&marked, "x-auth-token"), Some(b"SECRET".as_slice()));
    assert_eq!(
        names(&next(&marked, 307, "/v2")),
        ["x-auth-token", "cookie"]
    );
    assert!(names(&next(&marked, 307, "https://other.example/v1")).is_empty());
    // An unmarked declared header parameter is ordinary data and follows.
    let plain = request(&document, "head")
        .parameter(ParameterLocation::Header, "X-Auth-Token", &"SECRET")
        .prepare()
        .unwrap();
    assert!(!plain.headers()[0].is_sensitive());
    assert_eq!(
        names(&next(&plain, 307, "https://other.example/v1")),
        ["x-auth-token"]
    );
    // A query or path value is part of the target, where no field can carry the mark.
    for (location, name) in [
        (ParameterLocation::Query, "q"),
        (ParameterLocation::Path, "id"),
    ] {
        let error = document
            .operation_id("head")
            .unwrap()
            .request()
            .sensitive_parameter(location, name, &"SECRET")
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedParameter);
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::Parameter { location: l, name: n, .. }) if *l == location && n == name
        ));
    }
}

#[test]
fn cross_origin_redirect_removes_every_cookie_field() {
    let document = parse(Limits::default());
    let parameter = request(&document, "get")
        .parameter(ParameterLocation::Cookie, "theme", &"dark")
        .prepare()
        .unwrap();
    let supplied = request(&document, "get")
        .header(Header::new("Cookie", "theme=dark"))
        .header(Header::new("Accept", "application/json"))
        .prepare()
        .unwrap();
    for original in [parameter, supplied] {
        assert!(value(&original, "cookie").is_some());
        let away = next(&original, 302, "https://other.example/v1");
        assert_eq!(value(&away, "cookie"), None);
        assert_eq!(value(&away, "accept"), value(&original, "accept"));
        let same = next(&original, 302, "/v2");
        assert_eq!(value(&same, "cookie"), value(&original, "cookie"));
    }
}

#[test]
fn serializing_a_redirect_does_not_widen_the_original_origin_grant() {
    let document = parse(Limits::default());
    // This grant names the encoded host. The serialized destination has a different origin key.
    let origin = "https://%61pi.example";
    let error = request(&document, "secured")
        .base_url(origin)
        .credential("bearer", Credential::bearer("TOKEN", vec![origin.into()]))
        .credential("header", Credential::api_key("HEADER", vec![origin.into()]))
        .credential("key", Credential::api_key("KEY", vec![origin.into()]))
        .credential(
            "session",
            Credential::api_key("SESSION", vec![origin.into()]),
        )
        .prepare()
        .unwrap_err();
    assert_eq!(error.code(), Code::CredentialOrigin);
}

#[test]
fn derived_requests_list_only_the_credentials_they_still_carry() {
    let document = parse(Limits::default());
    let original = secured(&document);
    let all = ["bearer", "header", "key", "session"];
    assert_eq!(original.credential_schemes(), all);
    // On the same origin header and cookie credentials stay; the query key is
    // carried while a pair of the target's query decodes to its name and value.
    for (location, schemes) in [
        ("", all.as_slice()),
        ("/v2?q=x&api_key=KEY", &all),
        ("/v2?api%5Fkey=%4BEY&q", &all),
        ("/v2/items/alpha", &["bearer", "header", "session"]),
        ("/v2?api_key=OTHER", &["bearer", "header", "session"]),
        ("/v2?api_key", &["bearer", "header", "session"]),
        ("/v2?api_key=KEY%20", &["bearer", "header", "session"]),
        ("/v2?xapi_key=KEY", &["bearer", "header", "session"]),
    ] {
        let derived = next(&original, 307, location);
        assert_eq!(derived.credential_schemes(), schemes, "{location}");
    }
    // Another origin loses header and cookie credentials, and a Location there
    // that repeats the query key is refused rather than followed.
    let derived = next(&original, 307, "https://other.example/v1?q=x");
    assert!(derived.credential_schemes().is_empty());
    for location in [
        "https://other.example/v1?q=x&api_key=KEY",
        "https://api.example:8443/v1?api_key=KEY",
    ] {
        let error = follow(&original, 307, location).unwrap_err();
        assert_eq!(error.code(), Code::CredentialOrigin, "{location}");
    }
    // A removed field never returns; a later Location can carry the query key again.
    let away = next(&original, 302, "https://other.example/v1");
    assert!(away.credential_schemes().is_empty());
    let back = next(&away, 302, "https://api.example/v1?api_key=KEY");
    assert_eq!(back.credential_schemes(), ["key"]);
    assert_eq!(value(&back, "authorization"), None);
    // An anonymous request stays anonymous.
    let anonymous = request(&document, "get").prepare().unwrap();
    assert!(anonymous.credential_schemes().is_empty());
    assert!(
        next(&anonymous, 307, "/v1?api_key=KEY")
            .credential_schemes()
            .is_empty()
    );
}

#[test]
fn a_credential_field_that_describes_content_leaves_with_the_content() {
    // An API key may be declared under a content field's name; dropping the
    // content on a 303 removes that field, and with it the credential.
    let document = Document::parse(
        r#"{"openapi":"3.1.2","servers":[{"url":"https://api.example"}],
        "components":{"securitySchemes":{
          "language":{"type":"apiKey","in":"header","name":"Content-Language"},
          "header":{"type":"apiKey","in":"header","name":"X-Api-Key"}}},
        "paths":{"/":{"delete":{"operationId":"remove","security":[{"language":[],"header":[]}]}}}}"#,
        None,
        Limits::default(),
    )
    .unwrap();
    let original = document
        .operation_id("remove")
        .unwrap()
        .request()
        .credential("language", Credential::api_key("LANGUAGE-KEY", origins()))
        .credential("header", Credential::api_key("HEADER-KEY", origins()))
        .prepare()
        .unwrap();
    assert_eq!(original.credential_schemes(), ["header", "language"]);
    let dropped = next(&original, 303, "/status");
    assert_eq!(dropped.method(), Method::Get);
    assert_eq!(names(&dropped), ["x-api-key"]);
    assert_eq!(dropped.credential_schemes(), ["header"]);
    let kept = next(&original, 307, "/again");
    assert_eq!(kept.credential_schemes(), ["header", "language"]);
}

#[test]
fn dropped_content_removes_the_headers_that_describe_it() {
    let document = parse(Limits::default());
    let original = request(&document, "post")
        .json(&serde_json::json!({"a": 1}))
        .header(Header::new("content-language", "en"))
        .header(Header::new("Content-Location", "/drafts/1"))
        .header(Header::new("CONTENT-ENCODING", "identity"))
        .header(Header::new("X-Trace", "trace-1"))
        .prepare()
        .unwrap();
    assert_eq!(
        names(&original),
        [
            "content-language",
            "content-location",
            "content-encoding",
            "x-trace",
            "content-type"
        ]
    );
    let dropped = next(&original, 303, "/v1/status");
    assert_eq!(dropped.method(), Method::Get);
    assert!(dropped.body().is_none());
    assert_eq!(names(&dropped), ["x-trace"]);
    let kept = next(&original, 307, "/v1/again");
    assert_eq!(kept.headers(), original.headers());
    assert!(Arc::ptr_eq(original.body().unwrap(), kept.body().unwrap()));
}

#[test]
fn a_declared_content_coding_stays_with_the_content() {
    let document = parse(Limits::default());
    let original = request(&document, "post")
        .json(&serde_json::json!({"a": 1}))
        .parameter(ParameterLocation::Header, "Content-Encoding", &"gzip")
        .prepare()
        .unwrap();
    let away = next(&original, 307, "https://other.example/v1");
    assert_eq!(names(&away), ["content-encoding", "content-type"]);
    assert!(Arc::ptr_eq(original.body().unwrap(), away.body().unwrap()));
    let dropped = next(&original, 303, "/v1/status");
    assert!(dropped.body().is_none());
    assert!(names(&dropped).is_empty());
}

#[test]
fn https_to_http_redirect_is_refused() {
    let document = parse(Limits::default());
    let original = secured(&document);
    for location in [
        "http://api.example/v1",
        "http://other.example/v1",
        "HTTP://api.example:443/",
    ] {
        let error = follow(&original, 302, location).unwrap_err();
        redirect_refusal(&error, Code::InvalidDestination, RedirectRefusal::Downgrade);
    }
    // An http request may move to https; that is another origin.
    let plain = Document::parse(
        DOC.replace("https://api.example/v1", "http://api.example/v1"),
        None,
        Limits::default(),
    )
    .unwrap();
    let original = plain
        .operation_id("get")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Path, "id", &"alpha")
        .header(Header::new("Authorization", "Basic caller"))
        .prepare()
        .unwrap();
    let upgraded = next(&original, 301, "https://api.example/v1/items/alpha");
    assert_eq!(upgraded.target(), "https://api.example/v1/items/alpha");
    assert_eq!(value(&upgraded, "authorization"), None);
}

#[test]
fn redirect_limit_admits_twenty_and_refuses_the_twenty_first() {
    assert_eq!(Limits::default().redirects, 20);
    let document = parse(Limits::default());
    let mut current = secured(&document);
    for hop in 1..=20 {
        current = next(&current, 302, &format!("/v1/hop/{hop}"));
        assert_eq!(
            current.target(),
            format!("https://api.example/v1/hop/{hop}")
        );
    }
    let error = follow(&current, 302, "/v1/hop/21").unwrap_err();
    assert_eq!(error.code(), Code::Limit);
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Limit {
            kind: LimitKind::Redirects,
            maximum: 20,
            actual: 21,
        })
    );
    // A final response still ends the chain at the limit.
    assert!(follow(&current, 200, "/v1/hop/21").unwrap().is_none());
    let none = parse(Limits {
        redirects: 0,
        ..Limits::default()
    });
    let original = request(&none, "get").prepare().unwrap();
    assert_eq!(
        follow(&original, 308, "/v1").unwrap_err().reason(),
        Some(&DiagnosticReason::Limit {
            kind: LimitKind::Redirects,
            maximum: 0,
            actual: 1,
        })
    );
}

#[test]
fn redirect_target_respects_the_target_byte_limit() {
    let document = parse(Limits {
        target_bytes: 64,
        ..Limits::default()
    });
    let original = request(&document, "get").prepare().unwrap();
    // The raw Location fits. The query's apostrophes need three bytes each.
    let error = follow(&original, 302, &format!("/?{}", "'".repeat(16))).unwrap_err();
    assert_eq!(error.code(), Code::Limit);
    assert!(matches!(
        error.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::TargetBytes,
            maximum: 64,
            actual: 69,
        })
    ));
}

#[test]
fn redirect_needs_complete_header_evidence() {
    let document = parse(Limits::default());
    let original = request(&document, "get").prepare().unwrap();
    for delivery in [HeaderDelivery::Unspecified, HeaderDelivery::Incomplete] {
        for headers in [vec![Header::new("Location", "/v1/moved")], vec![]] {
            let mut input = response(302, headers);
            input.header_delivery = delivery;
            let outcome = respond(&original, input);
            redirect_refusal(
                &original.follow_redirect(&outcome).unwrap_err(),
                Code::InvalidHostEvidence,
                RedirectRefusal::HeaderDelivery,
            );
        }
    }
    // Complete adapter delivery, but core bounds omitted an entry.
    let bounded = parse(Limits {
        headers: 1,
        ..Limits::default()
    });
    let small = request(&bounded, "get").prepare().unwrap();
    let outcome = respond(
        &small,
        response(
            302,
            vec![
                Header::new("X-First", "1"),
                Header::new("Location", "/v1/moved"),
            ],
        ),
    );
    assert_eq!(outcome.omitted_header_lines(), Some(1));
    redirect_refusal(
        &small.follow_redirect(&outcome).unwrap_err(),
        Code::InvalidHostEvidence,
        RedirectRefusal::HeaderDelivery,
    );
    // Invalid or contradictory evidence keeps the outcome's own refusal.
    let mut contradictory = response(302, vec![Header::new("Location", "/v1/moved")]);
    contradictory.header_fidelity = HeaderFidelity::ExactFields;
    contradictory.header_delivery = HeaderDelivery::Incomplete;
    let invalid = response(
        302,
        vec![
            Header::new("Location", "/v1/moved"),
            Header::new("X-Bad", b"a\x01b"),
        ],
    );
    for input in [contradictory, invalid] {
        let outcome = respond(&original, input);
        let error = original.follow_redirect(&outcome).unwrap_err();
        assert_eq!(error.code(), Code::InvalidHostEvidence);
        assert_eq!(Some(&error), outcome.error());
    }
}

#[test]
fn opaque_redirect_is_refused_rather_than_guessed() {
    let document = parse(Limits::default());
    let original = request(&document, "get").prepare().unwrap();
    for detail in [None, Some("browser detail")] {
        let mut input = response(0, vec![]);
        input.opaque_redirect = true;
        let outcome = ready(original.invoke(
            Cancellation::default(),
            &HostCapabilities::programmable(),
            |_, _| async move {
                TransportResult {
                    response: Some(input),
                    upload: UploadState::Unknown,
                    error_detail: detail.map(Arc::from),
                }
            },
        ));
        let error = original.follow_redirect(&outcome).unwrap_err();
        assert_eq!(error.code(), Code::OpaqueRedirect);
        assert!(!format!("{error} {error:?}").contains("detail"));
    }
}

#[test]
fn each_hop_is_a_separate_admitted_call_and_the_step_never_sends() {
    let document = parse(Limits::default());
    let calls = Cell::new(0);
    let host = HostCapabilities::programmable();
    // A scripted server: 303 to a status resource, then 200.
    let send = |request: PreparedRequest, _: Cancellation| {
        calls.set(calls.get() + 1);
        let input = if request.target().ends_with("/status") {
            assert_eq!(request.method(), Method::Get);
            assert!(request.body().is_none());
            response(200, vec![Header::new("Content-Type", "application/json")])
        } else {
            response(303, vec![Header::new("Location", "status")])
        };
        async move {
            TransportResult {
                response: Some(input),
                upload: UploadState::Complete,
                error_detail: None,
            }
        }
    };
    let cancellation = Cancellation::default();
    let prepared = request(&document, "post")
        .json(&serde_json::json!({"a": 1}))
        .prepare()
        .unwrap();
    let result: Result<Outcome, Diagnostic> = ready(async {
        let mut request = prepared;
        let mut outcome = request.invoke(cancellation.clone(), &host, &send).await;
        while let Some(next) = request.follow_redirect(&outcome)? {
            assert_eq!(calls.get(), 1, "deriving a request sends nothing");
            request = next;
            outcome = request.invoke(cancellation.clone(), &host, &send).await;
        }
        Ok(outcome)
    });
    let outcome = result.unwrap();
    assert_eq!(outcome.status(), Some(200));
    assert_eq!(calls.get(), 2);
    // Host admission applies to every hop: this host refuses the derived request.
    let mut strict = HostCapabilities::programmable();
    strict.forbidden_headers.push("x-trace".into());
    let original = request(&document, "get")
        .header(Header::new("X-Trace", "trace-1"))
        .prepare()
        .unwrap();
    let derived = next(&original, 302, "/v1/elsewhere");
    let refused = ready(
        derived.invoke(Cancellation::default(), &strict, |_, _| async {
            unreachable!("admission refuses before the callback")
        }),
    );
    assert_eq!(refused.dispatch(), DispatchEvidence::NotDispatched);
    assert_eq!(
        refused.error().unwrap().reason(),
        Some(&DiagnosticReason::Host(HostRefusal::ForbiddenHeader))
    );
    assert!(derived.follow_redirect(&refused).unwrap().is_none());
    assert_eq!(derived.response_admission(), original.response_admission());
    assert_eq!(derived.operation().id(), original.operation().id());
}

#[test]
fn a_base_url_decides_which_redirects_keep_credentials() {
    let document = parse(Limits::default());
    let staging = "https://staging.example";
    let request = request(&document, "secured")
        .base_url("https://staging.example/v2")
        .json(&serde_json::json!({"a": 1}))
        .credential("bearer", Credential::bearer("TOKEN", vec![staging.into()]))
        .credential("key", Credential::api_key("KEY", vec![staging.into()]))
        .credential(
            "session",
            Credential::api_key("SESSION", vec![staging.into()]),
        )
        .credential(
            "header",
            Credential::api_key("HEADER-KEY", vec![staging.into()]),
        )
        .prepare()
        .unwrap();
    assert_eq!(
        request.target(),
        "https://staging.example/v2/items/alpha?api_key=KEY"
    );
    let same = next(&request, 307, "/v2/moved");
    assert_eq!(same.target(), "https://staging.example/v2/moved");
    assert_eq!(
        value(&same, "authorization"),
        Some(b"Bearer TOKEN".as_slice())
    );
    // The document's own server is another origin once a base URL replaces it.
    let other = next(&request, 307, "https://api.example/v1/items/alpha");
    assert_eq!(other.target(), "https://api.example/v1/items/alpha");
    assert_eq!(value(&other, "authorization"), None);
    assert_eq!(value(&other, "x-api-key"), None);
    assert_eq!(value(&other, "cookie"), None);
}

/// `GET` at `path`, whose query parameter `k` shares its field with the API key `login`.
/// The second security alternative requires two more keys.
fn keyed_path(path: &str) -> dynamic_openapi_client::Operation {
    let doc = serde_json::json!({"openapi":"3.1.2","servers":[{"url":ORIGIN}],
        "components":{"securitySchemes":{
            "login":{"type":"apiKey","in":"query","name":"k"},
            "other":{"type":"apiKey","in":"query","name":"o"},
            "header":{"type":"apiKey","in":"header","name":"X-Key"}}},
        "paths":{path:{"get":{"parameters":[{"in":"query","name":"k","required":true,"schema":{}}],
        "security":[{"login":[]},{"login":[],"other":[],"header":[]}]}}}});
    Document::parse(doc.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap()
}

#[test]
fn a_callers_key_keeps_to_its_origin_wherever_the_paths_key_places_it() {
    for (path, query) in [
        ("/", "k=private"),
        ("/?v=1", "v=1&k=private"),
        ("/?k={k}", "k=private"),
        ("/?x=pre-{k}", "x=pre-private"),
    ] {
        let op = keyed_path(path);
        let parameter = op.parameters().unwrap().remove(0);
        assert_eq!(parameter.api_keys, ["login"]);
        assert!(!parameter.supplied_by_key());
        let request = || op.request().security(0);
        for prepared in [
            request().parameter(ParameterLocation::Query, "k", &"private"),
            request().credential("login", Credential::api_key("private", origins())),
        ] {
            let p = prepared.prepare().unwrap();
            assert_eq!(p.target(), format!("{ORIGIN}/?{query}"));
            assert_eq!(p.credential_schemes(), ["login"]);
            let location = format!("https://other.example/next?{query}");
            let e = follow(&p, 307, &location).unwrap_err();
            credential_refusal(&e, "login");
            assert!(!format!("{e:?} {e}").contains("private"));
            assert!(
                next(&p, 307, "https://other.example/next")
                    .credential_schemes()
                    .is_empty()
            );
            assert_eq!(
                next(&p, 307, &format!("/next?{query}")).credential_schemes(),
                ["login"]
            );
        }
    }
}

#[test]
fn a_key_the_paths_key_fixes_is_no_callers_credential() {
    let op = keyed_path("/?k=public");
    assert!(op.parameters().unwrap()[0].supplied_by_key());
    let away = "https://other.example/next?k=public";
    // The pair satisfies the scheme by itself. A credential the caller holds is not sent.
    for held in [false, true] {
        let mut b = op.request().security(0);
        if held {
            b = b.credential("login", Credential::api_key("private", origins()));
        }
        let p = b.prepare().unwrap();
        assert_eq!(p.target(), format!("{ORIGIN}/?k=public"));
        assert!(p.credential_schemes().is_empty());
        assert_eq!(next(&p, 307, away).target(), away);
    }
    // The caller's own keys beside it stay within their grants.
    let p = op
        .request()
        .security(1)
        .credential("other", Credential::api_key("private", origins()))
        .credential("header", Credential::api_key("HEADER-KEY", origins()))
        .prepare()
        .unwrap();
    assert_eq!(p.target(), format!("{ORIGIN}/?k=public&o=private"));
    assert_eq!(p.credential_schemes(), ["header", "other"]);
    let e = follow(&p, 307, &format!("{away}&o=private")).unwrap_err();
    credential_refusal(&e, "other");
    let left = next(&p, 307, away);
    assert!(left.credential_schemes().is_empty());
    assert_eq!(value(&left, "x-key"), None);
}
