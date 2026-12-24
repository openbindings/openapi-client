#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, transport::*};
use request_case::*;
use serde_json::{Value as Json, json};

fn operation(path: &str, parameters: &[(&str, Json)], content: Option<Json>) -> Operation {
    let mut operation = json!({
        "operationId": "call",
        "parameters": parameters.iter().map(|(name, _)| json!({
            "name": name, "in": "path", "required": true, "schema": {}
        })).collect::<Vec<_>>()
    });
    if let Some(content) = content {
        operation["requestBody"] = json!({"content": content});
    }
    Document::parse(
        json!({
            "openapi": "3.1.2",
            "servers": [{"url": "https://api.example/base/../v1"}],
            "paths": {path: {"post": operation}}
        })
        .to_string(),
        None,
        Limits::default(),
    )
    .unwrap()
    .operation_id("call")
    .unwrap()
}
fn parameters(values: &[(&str, Json)]) -> CaseInput {
    CaseInput {
        parameters: values
            .iter()
            .map(|(name, value)| CaseParameter {
                location: ParameterLocation::Path,
                name: (*name).into(),
                value: Value::from_serializable(value, Limits::default()).unwrap(),
            })
            .collect(),
        ..CaseInput::default()
    }
}
fn json_body() -> CaseBody {
    CaseBody::Json(Value::parse("{\"n\":9007199254740993}", Limits::default()).unwrap())
}

#[test]
fn complete_literal_dot_segments_refuse_including_composed_values() {
    for (path, values) in [
        ("/items/{p}", vec![("p", json!("."))]),
        ("/items/{p}/tail", vec![("p", json!(".."))]),
        ("/items/.{p}", vec![("p", json!(""))]),
        ("/items/{p}.", vec![("p", json!("."))]),
        ("/items/{p}{q}", vec![("p", json!(".")), ("q", json!("."))]),
        ("/items/{p}", vec![("p", json!(["."]))]),
        ("/items/{p}", vec![("p", json!([".."]))]),
        ("/items/./tail", vec![]),
        ("/items/../tail", vec![]),
    ] {
        let error = operation(path, &values, None)
            .prepare_case(&parameters(&values))
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidDestination, "{path}");
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::PreparedRequest)
        ));
        assert!(error.location().is_none());
        assert!(error.source_context().is_none());
    }
}

#[test]
fn empty_embedded_and_encoded_segments_keep_their_exact_targets() {
    for (path, value, suffix) in [
        ("/items/x{p}", json!("."), "/items/x."),
        ("/items/{p}", json!("..."), "/items/..."),
        ("/items/{p}", json!("../x"), "/items/..%2Fx"),
        ("/items/{p}", json!("%2e"), "/items/%252e"),
        ("/items/{p}", json!([".", ".."]), "/items/.,.."),
    ] {
        let values = [("p", value)];
        let request = operation(path, &values, None)
            .prepare_case(&parameters(&values))
            .unwrap();
        assert_eq!(request.target(), format!("https://api.example/v1{suffix}"));
    }
    for (path, values) in [
        ("/items/%2e", vec![]),
        ("/items/{p}", vec![("p", json!(""))]),
    ] {
        assert_eq!(
            operation(path, &values, None)
                .prepare_case(&parameters(&values))
                .unwrap_err()
                .code(),
            Code::InvalidDestination
        );
    }
}

#[test]
fn automatic_media_election_counts_body_compatible_choices() {
    for content in [
        json!({"application/json": {}, "text/plain": {}}),
        json!({"application/json": {}, "application/xml": {}, "bad/type/extra": {}}),
        json!({"application/json": {}, "application/*": {}}),
        json!({"application/json": {}, "application/*+json": {}}),
    ] {
        let request = operation("/", &[], Some(content))
            .prepare_case(&CaseInput {
                body: json_body(),
                ..CaseInput::default()
            })
            .unwrap();
        assert_eq!(
            request.body().map(AsRef::as_ref),
            Some(b"{\"n\":9007199254740993}".as_slice())
        );
        assert_eq!(
            request
                .headers()
                .iter()
                .find(|h| h.name() == "Content-Type")
                .unwrap()
                .value(),
            b"application/json"
        );
    }
    let request = operation(
        "/",
        &[],
        Some(json!({"Application/Problem+Json; profile=compact": {}, "text/plain": {}})),
    )
    .prepare_case(&CaseInput {
        body: json_body(),
        ..CaseInput::default()
    })
    .unwrap();
    assert_eq!(
        request
            .headers()
            .iter()
            .find(|h| h.name() == "Content-Type")
            .unwrap()
            .value(),
        b"Application/Problem+Json; profile=compact"
    );

    for (content, body, code) in [
        (
            json!({"application/json": {}, "application/problem+json": {}}),
            json_body(),
            Code::AmbiguousSelection,
        ),
        (
            json!({"text/plain": {}}),
            json_body(),
            Code::UnsupportedMedia,
        ),
        (
            json!({"text/plain": {}, "application/xml": {}}),
            json_body(),
            Code::UnsupportedMedia,
        ),
        (
            json!({"application/json": {}, "text/plain": {}}),
            CaseBody::Raw(b"raw".as_slice().into()),
            Code::AmbiguousSelection,
        ),
        (
            json!({"application/*+json": {}}),
            json_body(),
            Code::InvalidSelection,
        ),
        (
            json!({"bad/type/extra": {}}),
            json_body(),
            Code::InvalidMedia,
        ),
    ] {
        assert_eq!(
            operation("/", &[], Some(content))
                .prepare_case(&CaseInput {
                    body,
                    ..CaseInput::default()
                })
                .unwrap_err()
                .code(),
            code
        );
    }
}

#[test]
fn a_json_structured_suffix_is_json_under_any_top_level_type() {
    // RFC 6839 §3.1: the +json suffix names JSON whatever the top-level type.
    for content in [
        json!({"model/gltf+json": {}}),
        json!({"model/gltf+json": {}, "model/gltf-binary": {}}),
        json!({"Text/Vnd.Example+JSON; charset=utf-8": {}}),
    ] {
        let key = content.as_object().unwrap().keys().next().unwrap().clone();
        let request = operation("/", &[], Some(content))
            .prepare_case(&CaseInput {
                body: json_body(),
                ..CaseInput::default()
            })
            .unwrap();
        assert_eq!(request.body_kind(), "json");
        assert_eq!(
            request
                .headers()
                .iter()
                .find(|h| h.name() == "Content-Type")
                .unwrap()
                .value(),
            key.as_bytes()
        );
    }
    let request = operation("/", &[], Some(json!({"model/*": {}})))
        .prepare_case(&CaseInput {
            body: json_body(),
            selection: CaseSelection {
                media: Some("model/gltf+json".into()),
                ..CaseSelection::default()
            },
            ..CaseInput::default()
        })
        .unwrap();
    assert_eq!(request.body_kind(), "json");
    for content in [
        json!({"model/gltf-binary": {}}),
        json!({"application/xml": {}}),
    ] {
        assert_eq!(
            operation("/", &[], Some(content))
                .prepare_case(&CaseInput {
                    body: json_body(),
                    ..CaseInput::default()
                })
                .unwrap_err()
                .code(),
            Code::UnsupportedMedia
        );
    }
}

#[test]
fn explicit_suffix_media_selection_matches_concrete_json() {
    let media = "application/vnd.example+json";
    for content in [
        json!({"application/json": {}, "application/*+json": {}}),
        json!({"application/*+json": {}, "application/*": {}}),
        json!({"application/vnd.example+json": {}, "application/*+json": {}}),
    ] {
        let request = operation("/", &[], Some(content))
            .request()
            .json(&json!({"event": "created"}))
            .media(media)
            .prepare()
            .unwrap();
        assert_eq!(request.body_kind(), "json");
        assert_eq!(
            request
                .headers()
                .iter()
                .find(|h| h.name() == "Content-Type")
                .unwrap()
                .value(),
            media.as_bytes()
        );
    }
    for (media, content, code) in [
        (
            "application/json",
            json!({"application/*+json": {}}),
            Code::InvalidSelection,
        ),
        (
            "text/vnd.x+json",
            json!({"application/*+json": {}}),
            Code::InvalidSelection,
        ),
        (
            media,
            json!({"application/*+json": {}, "Application/*+JSON": {}}),
            Code::AmbiguousSelection,
        ),
    ] {
        let error = operation("/", &[], Some(content))
            .request()
            .json(&json!({"event": "created"}))
            .media(media)
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), code, "{media}");
    }
}

#[test]
fn explicit_media_selection_keeps_range_and_body_compatibility_rules() {
    let request = operation("/", &[], Some(json!({"application/*": {}})))
        .prepare_case(&CaseInput {
            body: json_body(),
            selection: CaseSelection {
                media: Some("application/json".into()),
                ..CaseSelection::default()
            },
            ..CaseInput::default()
        })
        .unwrap();
    assert_eq!(request.body_kind(), "json");
    let error = operation(
        "/",
        &[],
        Some(json!({"application/json": {}, "text/plain": {}})),
    )
    .prepare_case(&CaseInput {
        body: json_body(),
        selection: CaseSelection {
            media: Some("text/plain".into()),
            ..CaseSelection::default()
        },
        ..CaseInput::default()
    })
    .unwrap_err();
    assert_eq!(error.code(), Code::UnsupportedMedia);
    let request = operation("/", &[], Some(json!({"text/plain": {}})))
        .prepare_case(&CaseInput {
            body: CaseBody::Raw(b"plain".as_slice().into()),
            ..CaseInput::default()
        })
        .unwrap();
    assert_eq!(request.body().map(AsRef::as_ref), Some(b"plain".as_slice()));
}

#[test]
fn security_alternatives_require_an_election_independent_of_credentials() {
    for security in [json!([{"a": []}, {"b": []}]), json!([{"a": []}, {}])] {
        let document = Document::parse(
            json!({
                "openapi": "3.1.2", "servers": [{"url": "https://api.example"}],
                "paths": {"/": {"get": {"operationId": "call", "security": security}}},
                "components": {"securitySchemes": {
                    "a": {"type": "apiKey", "in": "header", "name": "X-A"},
                    "b": {"type": "apiKey", "in": "header", "name": "X-B"}
                }}
            })
            .to_string(),
            None,
            Limits::default(),
        )
        .unwrap();
        let operation = document.operation_id("call").unwrap();
        let mut input = CaseInput::default();
        assert_eq!(
            operation.prepare_case(&input).unwrap_err().code(),
            Code::AmbiguousSelection
        );
        input.credentials.insert(
            "a".into(),
            Credential::api_key("synthetic", vec!["https://api.example".into()]),
        );
        assert_eq!(
            operation.prepare_case(&input).unwrap_err().code(),
            Code::AmbiguousSelection
        );
        input.selection.security = Some(0);
        let request = operation.prepare_case(&input).unwrap();
        assert_eq!(request.headers()[0].value(), b"synthetic");
    }
}

fn base_url_document(source: Json) -> Document {
    Document::parse(source.to_string(), None, Limits::default()).unwrap()
}

#[test]
fn a_base_url_replaces_the_effective_servers() {
    let path_item = json!({"get": {
        "operationId": "call",
        "parameters": [
            {"name": "id", "in": "path", "required": true, "schema": {}},
            {"name": "q", "in": "query", "schema": {}}
        ],
        "security": [{"key": []}]
    }});
    let schemes = json!({"key": {"type": "apiKey", "in": "query", "name": "api_key"}});
    // Two templated servers, one with a variable the base URL never needs.
    let modern = base_url_document(json!({
        "openapi": "3.1.2",
        "servers": [
            {"url": "https://{region}.api.example/v1", "variables": {"region": {"default": "eu"}}},
            {"url": "https://backup.api.example/v1"}
        ],
        "paths": {"/items/{id}": path_item},
        "components": {"securitySchemes": schemes}
    }));
    // No servers and no retrieval base: the protocol default cannot be resolved.
    let unresolved = base_url_document(json!({
        "openapi": "3.1.2",
        "paths": {"/items/{id}": path_item},
        "components": {"securitySchemes": schemes}
    }));
    let legacy = base_url_document(json!({
        "swagger": "2.0",
        "host": "api.example",
        "basePath": "/v1",
        "schemes": ["https", "http"],
        "paths": {"/items/{id}": {"get": {
            "operationId": "call",
            "parameters": [
                {"name": "id", "in": "path", "required": true, "type": "string"},
                {"name": "q", "in": "query", "type": "string"}
            ],
            "security": [{"key": []}]
        }}},
        "securityDefinitions": schemes
    }));
    for document in [&modern, &unresolved, &legacy] {
        let operation = document.operation_id("call").unwrap();
        let call = |base: &str, origin: &str| {
            operation
                .request()
                .base_url(base)
                .parameter(ParameterLocation::Path, "id", &7)
                .parameter(ParameterLocation::Query, "q", &"x")
                .credential("key", Credential::api_key("K", vec![origin.into()]))
                .prepare()
        };
        for (base, target) in [
            (
                "https://staging.example/v2",
                "https://staging.example/v2/items/7?q=x&api_key=K",
            ),
            (
                "https://staging.example/v2/",
                "https://staging.example/v2/items/7?q=x&api_key=K",
            ),
            (
                "https://staging.example",
                "https://staging.example/items/7?q=x&api_key=K",
            ),
            (
                "https://staging.example/a/../v2",
                "https://staging.example/v2/items/7?q=x&api_key=K",
            ),
        ] {
            assert_eq!(
                call(base, "https://staging.example").unwrap().target(),
                target
            );
        }
        let request = call("http://127.0.0.1:8080/", "http://127.0.0.1:8080").unwrap();
        assert_eq!(
            request.target(),
            "http://127.0.0.1:8080/items/7?q=x&api_key=K"
        );
        // Credential origins are checked against the base URL, not the document's servers.
        let error = call("https://staging.example/v2", "https://api.example").unwrap_err();
        assert_eq!(error.code(), Code::CredentialOrigin);
    }
}

#[test]
fn a_base_url_must_be_an_absolute_http_url_without_userinfo_query_or_fragment() {
    let document = base_url_document(json!({
        "openapi": "3.1.2",
        "servers": [{"url": "https://api.example"}],
        "paths": {"/": {"get": {"operationId": "call"}}}
    }));
    let operation = document.operation_id("call").unwrap();
    for base in [
        "",
        "/v2",
        "staging.example/v2",
        "//staging.example/v2",
        "ftp://staging.example",
        "wss://staging.example",
        "https://user@staging.example",
        "https://user:pass@staging.example",
        "https://staging.example/v2?key=value",
        "https://staging.example/v2?",
        "https://staging.example/v2#part",
        "https:///v2",
        "https://staging.example:99999",
        "https://{region}.example",
        "https://staging example",
    ] {
        let error = operation.request().base_url(base).prepare().unwrap_err();
        assert_eq!(error.code(), Code::InvalidDestination, "{base:?}");
        assert!(
            matches!(
                error.context(),
                Some(DiagnosticContext::Selection {
                    kind: SelectionKind::BaseUrl,
                    index: None,
                    key: None
                })
            ),
            "{base:?}"
        );
    }
}

#[test]
fn a_base_url_leaves_no_server_to_elect() {
    let document = base_url_document(json!({
        "openapi": "3.1.2",
        "servers": [{"url": "https://{host}", "variables": {"host": {"default": "api.example"}}}],
        "paths": {"/": {"get": {"operationId": "call"}}}
    }));
    let operation = document.operation_id("call").unwrap();
    let base = "https://staging.example";
    let error = operation
        .request()
        .base_url(base)
        .server(0)
        .prepare()
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidSelection);
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Selection(SelectionKind::Server))
    );
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::Selection {
            kind: SelectionKind::Server,
            index: Some(0),
            ..
        })
    ));
    let error = operation
        .request()
        .server_variable("host", "other.example")
        .base_url(base)
        .prepare()
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidSelection);
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Selection(SelectionKind::ServerVariable))
    );
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::Selection {
            kind: SelectionKind::ServerVariable,
            key: Some(key),
            ..
        }) if key == "host"
    ));
    let error = operation
        .request()
        .base_url(base)
        .base_url(base)
        .prepare()
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::DuplicateAssignment {
            first_assignment: 0,
            repeated_assignment: 1
        })
    );
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::Selection {
            kind: SelectionKind::BaseUrl,
            ..
        })
    ));
}

fn cookie_key_request(name: &str, value: &str) -> Result<PreparedRequest, Diagnostic> {
    Document::parse(
        json!({
            "openapi": "3.1.2", "servers": [{"url": "https://api.example"}],
            "paths": {"/": {"get": {"operationId": "call", "security": [{"key": []}]}}},
            "components": {"securitySchemes": {
                "key": {"type": "apiKey", "in": "cookie", "name": name}
            }}
        })
        .to_string(),
        None,
        Limits::default(),
    )
    .unwrap()
    .operation_id("call")
    .unwrap()
    .request()
    .credential(
        "key",
        Credential::api_key(value, vec!["https://api.example".into()]),
    )
    .prepare()
}

#[test]
fn a_cookie_api_key_is_sent_unchanged() {
    // RFC 6265 §4.1.1: a cookie name is a token and its value cookie-octets,
    // optionally quoted. The server reads both as they are, so neither is encoded.
    for (name, value, cookie) in [
        ("sid", "abc+/=%", "sid=abc+/=%"),
        ("sid+1!", "SYNTHETIC", "sid+1!=SYNTHETIC"),
        ("sid", "\"quoted\"", "sid=\"quoted\""),
        ("sid", "", "sid="),
    ] {
        let request = cookie_key_request(name, value).unwrap();
        let field = request
            .headers()
            .iter()
            .find(|h| h.name() == "Cookie")
            .unwrap();
        assert_eq!(field.value(), cookie.as_bytes(), "{name}");
        assert!(field.is_sensitive());
    }
    // Anything else cannot be sent unchanged, and a credential is never rewritten.
    for (name, value) in [
        ("a b", "SYNTHETIC"),
        ("a=b", "SYNTHETIC"),
        ("", "SYNTHETIC"),
        ("sid", "SYNTHETIC b"),
        ("sid", "SYNTHETIC;b"),
        ("sid", "SYNTHETIC,b"),
        ("sid", "SYNTHETIC\\b"),
        ("sid", "SYNTHETIC\u{e9}"),
        ("sid", "\"SYNTHETIC"),
        ("sid", "\""),
    ] {
        let error = cookie_key_request(name, value).unwrap_err();
        assert_eq!(error.code(), Code::InvalidHeader, "{name:?}");
        assert!(error.location().is_some(), "{name:?}");
        assert!(!format!("{error} {error:?}").contains("SYNTHETIC"));
    }
}

#[test]
fn a_default_server_or_base_url_stands_in_until_the_request_elects_its_own() {
    let document = base_url_document(json!({
        "openapi": "3.1.2",
        "servers": [
            {"url": "https://{region}.api.example/v1", "variables": {"region": {"default": "eu"}}},
            {"url": "https://backup.api.example/v1"}
        ],
        "paths": {
            "/items": {"get": {"operationId": "items", "security": [{"key": []}]}},
            "/files": {"get": {
                "operationId": "files",
                "servers": [{"url": "https://files.example"}]
            }}
        },
        "components": {"securitySchemes": {
            "key": {"type": "apiKey", "in": "query", "name": "api_key"}
        }}
    }));
    let items = document.operation_id("items").unwrap();
    let key = |origin: &str| Credential::api_key("K", vec![origin.into()]);
    let target = |builder: RequestBuilder| builder.prepare().unwrap().target().to_owned();
    // Without an election two servers are ambiguous; a default elects one.
    assert_eq!(
        items
            .request()
            .credential("key", key("https://eu.api.example"))
            .prepare()
            .unwrap_err()
            .code(),
        Code::AmbiguousSelection
    );
    assert_eq!(
        target(
            items
                .request()
                .default_server(1)
                .credential("key", key("https://backup.api.example"))
        ),
        "https://backup.api.example/v1/items?api_key=K"
    );
    // The request's own election wins over the default, in either order.
    for builder in [
        items.request().default_server(1).server(0),
        items.request().server(0).default_server(1),
        items
            .request()
            .default_base_url("https://staging.example")
            .server(0),
    ] {
        assert_eq!(
            target(builder.credential("key", key("https://eu.api.example"))),
            "https://eu.api.example/v1/items?api_key=K"
        );
    }
    for builder in [
        items
            .request()
            .default_server(0)
            .base_url("https://staging.example"),
        items.request().default_base_url("https://staging.example"),
    ] {
        assert_eq!(
            target(builder.credential("key", key("https://staging.example"))),
            "https://staging.example/items?api_key=K"
        );
    }
    // Server variables apply to the server the default elects.
    assert_eq!(
        target(
            items
                .request()
                .server_variable("region", "us")
                .default_server(0)
                .credential("key", key("https://us.api.example"))
        ),
        "https://us.api.example/v1/items?api_key=K"
    );
    // Credential origins are checked against the server the default selects.
    for builder in [
        items.request().default_server(1),
        items.request().default_base_url("https://staging.example"),
    ] {
        let error = builder
            .credential("key", key("https://eu.api.example"))
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::CredentialOrigin);
    }
    // The index applies to each operation's effective servers: `files` has one.
    let files = document.operation_id("files").unwrap();
    assert_eq!(
        target(files.request().default_server(0)),
        "https://files.example/files"
    );
    let error = files.request().default_server(1).prepare().unwrap_err();
    assert_eq!(error.code(), Code::InvalidSelection);
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Selection(SelectionKind::Server))
    );
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::Selection {
            kind: SelectionKind::Server,
            index: Some(1),
            ..
        })
    ));
    // A default can be given once, like the election it stands in for.
    let error = files
        .request()
        .default_server(0)
        .default_server(0)
        .prepare()
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::DuplicateAssignment {
            first_assignment: 0,
            repeated_assignment: 1
        })
    );
    let error = files
        .request()
        .default_base_url("https://a.example")
        .default_base_url("https://b.example")
        .prepare()
        .unwrap_err();
    assert!(matches!(
        error.reason(),
        Some(DiagnosticReason::DuplicateAssignment { .. })
    ));
    // A default base URL is checked as a base URL is.
    let error = files
        .request()
        .default_base_url("https://staging.example/v2?x=1")
        .prepare()
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidDestination);
}

fn trace_operation() -> Document {
    base_url_document(json!({
        "openapi": "3.1.2",
        "servers": [{"url": "https://api.example"}],
        "paths": {"/echo": {"trace": {
            "operationId": "trace",
            "parameters": [
                {"name": "theme", "in": "cookie", "schema": {}},
                {"name": "X-Token", "in": "header", "schema": {}}
            ],
            "security": [{"bearer": []}, {}]
        }}},
        "components": {"securitySchemes": {
            "bearer": {"type": "http", "scheme": "bearer"}
        }}
    }))
}

#[test]
fn a_trace_request_carries_no_credentials() {
    // RFC 9110 §9.3.8: a client must not send in TRACE fields it considers
    // sensitive, such as credentials and cookies, since the response echoes them.
    let document = trace_operation();
    let operation = document.operation_id("trace").unwrap();
    let request = || operation.request().security(1);
    let anonymous = request()
        .parameter(ParameterLocation::Header, "X-Token", &"plain")
        .header(Header::new("X-Trace", "1"))
        .prepare()
        .unwrap();
    assert_eq!(anonymous.target(), "https://api.example/echo");
    assert_eq!(anonymous.credential_schemes(), Vec::<String>::new());
    // A security alternative that applies a credential refuses, whether or not
    // the credential was supplied.
    for builder in [
        operation.request().security(0),
        operation.request().security(0).credential(
            "bearer",
            Credential::bearer("SECRET", vec!["https://api.example".into()]),
        ),
    ] {
        let error = builder.prepare().unwrap_err();
        assert_eq!(error.code(), Code::InvalidSelection);
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Selection(SelectionKind::Security))
        );
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::Selection {
                kind: SelectionKind::Security,
                index: Some(0),
                ..
            })
        ));
        assert!(!format!("{error} {error:?}").contains("SECRET"));
    }
    // A cookie, a field marked sensitive and a credential field refuse too.
    for builder in [
        request().parameter(ParameterLocation::Cookie, "theme", &"dark"),
        request().sensitive_parameter(ParameterLocation::Header, "X-Token", &"SECRET"),
        request().header(Header::sensitive("X-Signature", "SECRET")),
        request().header(Header::new("Authorization", "Bearer SECRET")),
        request().header(Header::new("proxy-authorization", "Basic SECRET")),
        request().header(Header::new("Cookie", "sid=SECRET")),
    ] {
        let error = builder.prepare().unwrap_err();
        assert_eq!(error.code(), Code::InvalidHeader);
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::PreparedRequest)
        ));
        assert!(!format!("{error} {error:?}").contains("SECRET"));
    }
}

#[test]
fn a_trace_request_carries_no_key_fixed_by_the_paths_key() {
    // The parameter `k` is also an API key, so its pair cannot go in TRACE even when the
    // Paths key fixes it and the anonymous alternative is elected. `v` is no key.
    let trace = |path: &str| {
        let document = base_url_document(json!({
            "openapi": "3.1.2",
            "servers": [{"url": "https://api.example"}],
            "paths": {path: {"trace": {
                "operationId": "trace",
                "parameters": [
                    {"name": "k", "in": "query", "schema": {}},
                    {"name": "v", "in": "query", "schema": {}}
                ],
                "security": [{"key": []}, {}]
            }}},
            "components": {"securitySchemes": {
                "key": {"type": "apiKey", "in": "query", "name": "k"}
            }}
        }));
        let operation = document.operation_id("trace").unwrap();
        operation.request().security(1).prepare()
    };
    let sent = trace("/items?v=public").unwrap();
    assert_eq!(sent.target(), "https://api.example/items?v=public");
    let error = trace("/items?k=public").unwrap_err();
    assert_eq!(error.code(), Code::InvalidHeader);
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::PreparedRequest)
    ));
}
