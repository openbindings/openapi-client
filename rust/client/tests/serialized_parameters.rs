//! Content a parameter carries whole: a whole query as text (OAS 3.2 §4.12.8), content the caller
//! has serialized, and a whole query that is already percent-encoded (§4.12.4).
use dynamic_openapi_client::{
    Credential, Diagnostic, Document, Limits, ParameterLocation, ParameterLocation::*,
    RequestBuilder, diagnostics::*, transport::PreparedRequest,
};
use serde_json::json;

fn document(location: &str, media: &str, limits: Limits) -> Document {
    let path = if location == "path" { "/a/{p}" } else { "/a" };
    let api = json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],
        "components":{"securitySchemes":{"key":{"type":"apiKey","name":"k","in":"query"}}},
        "paths":{(path):{"get":{"security":[{},{"key":[]}],"parameters":[
            {"name":"p","in":location,"required":true,"content":{(media):{}}}]}}}});
    Document::parse(api.to_string(), None, limits).unwrap()
}

fn prepare(
    location: ParameterLocation,
    media: &str,
    supply: impl FnOnce(RequestBuilder) -> RequestBuilder,
) -> Result<PreparedRequest, Diagnostic> {
    let name = format!("{location:?}").to_ascii_lowercase();
    let doc = document(&name, media, Limits::default());
    let request = doc.operations().next().unwrap().request().security(0);
    supply(request).prepare()
}

fn query(request: &PreparedRequest) -> &str {
    request
        .target()
        .strip_prefix("https://api.example/a")
        .unwrap()
}

#[test]
fn a_whole_query_of_text_is_percent_encoded_once() {
    for media in ["text/plain", "text/plain;charset=utf-8", "text/*", "*/*"] {
        for (text, sent) in [
            ("a=b", "?a%3Db"),
            ("a[0]=b&c=%2F é", "?a%5B0%5D%3Db%26c%3D%252F%20%C3%A9"),
            ("", "?"),
        ] {
            let request = prepare(QueryString, media, |r| r.parameter(QueryString, "p", text));
            assert_eq!(query(&request.unwrap()), sent, "{media}");
        }
    }
    // A pair beside the text would change it.
    let error = prepare(QueryString, "text/plain", |r| {
        r.parameter(QueryString, "p", "a").security(1).credential(
            "key",
            Credential::api_key("v", vec!["https://api.example".into()]),
        )
    });
    assert_eq!(error.unwrap_err().code(), Code::InvalidSelection);
}

#[test]
fn content_the_caller_serialized_is_encoded_for_its_place() {
    let supply = |location, media, content: &[u8]| {
        prepare(location, media, |r| {
            r.serialized_parameter(location, "p", content)
        })
    };
    let lines = b"1\n2\n";
    for (location, media, content, sent) in [
        (
            QueryString,
            "application/cbor",
            &b"\xA1aa\x01"[..],
            "?%A1aa%01",
        ),
        (
            QueryString,
            "application/jsonpath",
            b"$.a[1:1]",
            "?%24.a%5B1%3A1%5D",
        ),
        (QueryString, "application/cbor", b"", "?"),
        (Query, "application/jsonl", lines, "?p=1%0A2%0A"),
        (Query, "text/csv", b"a b*~", "?p=a+b*%7E"),
        (Path, "text/csv", b"a/b c", "/a%2Fb%20c"),
        // The caller can also serialize a type this client writes.
        (Query, "application/json", b"{ }", "?p=%7B+%7D"),
    ] {
        assert_eq!(
            query(&supply(location, media, content).unwrap()),
            sent,
            "{media}"
        );
    }
    for (location, content, field) in [
        (Header, &b"a, \"b\""[..], ("p", &b"a, \"b\""[..])),
        (Cookie, b"a/b", ("Cookie", &b"p=a/b"[..])),
    ] {
        let request = supply(location, "text/csv", content).unwrap();
        let header = request.headers().iter().find(|h| h.name() == field.0);
        assert_eq!(header.unwrap().value(), field.1);
        // The client does not read the content, so it may be a secret.
        assert!(header.unwrap().is_sensitive());
    }
    for (location, content) in [
        (Header, &lines[..]),
        (Header, b" a"),
        (Header, b"\xff"),
        (Cookie, b"a b"),
        (Cookie, b"\xff"),
    ] {
        let error = supply(location, "text/csv", content).unwrap_err();
        assert_eq!(
            error.code(),
            Code::InvalidHeader,
            "{location:?} {content:?}"
        );
    }
    // Without the caller's bytes this client has nothing to write under such a type.
    for location in [Path, Query, QueryString, Header, Cookie] {
        let error = prepare(location, "text/csv", |r| r.parameter(location, "p", "a"));
        assert_eq!(
            error.unwrap_err().code(),
            Code::UnsupportedParameter,
            "{location:?}"
        );
    }
}

#[test]
fn only_a_content_parameter_takes_serialized_content() {
    let api = json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],
        "paths":{"/a":{"get":{"parameters":[
            {"name":"s","in":"query","schema":{"type":"string"}},
            {"name":"none","in":"query"},
            {"name":"Accept","in":"header","content":{"text/csv":{}}}]}}}});
    let doc = Document::parse(api.to_string(), None, Limits::default()).unwrap();
    let request = || doc.operations().next().unwrap().request();
    let code = |request: RequestBuilder| request.prepare().unwrap_err().code();
    for (location, name, expected) in [
        (Query, "s", Code::InvalidSelection),
        (Query, "none", Code::UnsupportedParameter),
        (Header, "Accept", Code::UnsupportedParameter),
        (Query, "unknown", Code::InvalidSelection),
    ] {
        let request = request().serialized_parameter(location, name, *b"a");
        assert_eq!(code(request), expected, "{name}");
    }
    let twice = request().parameter(Query, "s", "a");
    assert_eq!(
        code(twice.serialized_parameter(Query, "s", *b"a")),
        Code::InvalidSelection
    );
}

#[test]
fn an_encoded_whole_query_is_sent_as_it_is_or_not_at_all() {
    let supply = |text: &str| {
        prepare(QueryString, "text/plain", |r| {
            r.encoded_querystring("p", text)
        })
    };
    for (text, sent) in [
        ("a%5B0%5D=b&c=d", "?a%5B0%5D=b&c=d"),
        (
            "$filter=a%20eq%20'b'&x=/?:@!()*+,;-._~",
            "?$filter=a%20eq%20%27b%27&x=/?:@!()*+,;-._~",
        ),
        ("%2f", "?%2f"),
        ("", "?"),
    ] {
        assert_eq!(query(&supply(text).unwrap()), sent);
    }
    // The last triplet here begins in one checked piece and ends in the next.
    let long = "a".repeat(4095);
    assert_eq!(query(&supply(&format!("{long}%41")).unwrap()).len(), 4099);
    let split = format!("{long}%4 ");
    for text in [
        "a b", "a#b", "a=5%", "%4", "%G1", "%1G", "%%41", "a[0]", "\"", "<", "é", "a\n", "a|b",
        "a\\b", "a^b", "a`b", "{}", "\0", "\u{7f}", &split,
    ] {
        assert_eq!(
            supply(text).unwrap_err().code(),
            Code::UnsupportedValue,
            "{text:?}"
        );
    }
    let beside = prepare(QueryString, "text/plain", |r| {
        r.encoded_querystring("p", "a=b").security(1).credential(
            "key",
            Credential::api_key("v", vec!["https://api.example".into()]),
        )
    });
    assert_eq!(beside.unwrap_err().code(), Code::InvalidSelection);
}

#[test]
fn content_counts_against_the_target_as_it_is_sent() {
    type Supply = fn(RequestBuilder) -> RequestBuilder;
    let supplies: [(&str, Supply); 3] = [
        ("%C3%A9", |r| r.parameter(QueryString, "p", "é")),
        ("%FF", |r| {
            r.serialized_parameter(QueryString, "p", *b"\xff")
        }),
        ("a%27", |r| r.encoded_querystring("p", "a'")),
    ];
    for (sent, supply) in supplies {
        let expected = format!("https://api.example/a?{sent}");
        for target_bytes in [expected.len(), expected.len() - 1] {
            let limits = Limits {
                target_bytes,
                ..Limits::default()
            };
            let doc = document("querystring", "text/plain", limits);
            let result = supply(doc.operations().next().unwrap().request().security(0)).prepare();
            if target_bytes == expected.len() {
                assert_eq!(result.unwrap().target(), expected);
            } else {
                assert!(matches!(
                    result.unwrap_err().reason(),
                    Some(DiagnosticReason::Limit {
                        kind: LimitKind::TargetBytes,
                        ..
                    })
                ));
            }
        }
    }
}
