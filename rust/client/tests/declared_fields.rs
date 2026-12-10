#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::{
    ArrayFormat, Credential, Document, Limits,
    ParameterLocation::Query,
    form::{FormField, Part},
    transport::Header,
};
use serde_json::json;
use support::{form, operation};

#[test]
fn named_form_elects_the_only_form_representation() {
    for media in ["multipart/form-data", "application/x-www-form-urlencoded"] {
        for other in ["application/json", "text/xml"] {
            let op = operation(
                "/",
                json!({"requestBody":{"content":{other:{},media:{"schema":{"properties":{"a":{"type":"string"}}}}}}}),
            );
            let p = op.request().form(&json!({"a":"b"})).prepare().unwrap();
            assert!(
                p.headers()
                    .iter()
                    .any(|h| h.name() == "Content-Type" && h.value().starts_with(media.as_bytes()))
            );
        }
    }
}

#[test]
fn finished_sequence_bytes_can_be_sent() {
    let doc = Document::parse(r#"{"openapi":"3.2.0","servers":[{"url":"https://api.example"}],"paths":{"/":{"post":{"requestBody":{"content":{"application/x-ndjson":{"itemSchema":{}}}}}}}}"#,None,Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    assert_eq!(
        op.request()
            .media("application/x-ndjson")
            .raw_body(b"{}\n".to_vec())
            .prepare()
            .unwrap()
            .body()
            .unwrap()
            .as_ref(),
        b"{}\n"
    );
}

#[test]
fn explicit_accept_skips_response_negotiation() {
    for content in [json!(false), json!({"application/json;q=0.5":{}})] {
        let op = operation(
            "/",
            json!({"responses":{"400":{"description":"failure","content":content}}}),
        );
        let p = op
            .request()
            .header(Header::new("Accept", b"text/plain"))
            .header(Header::new("Extra", b"1"))
            .prepare()
            .unwrap();
        assert_eq!(p.headers()[0].name(), "Accept");
    }
}

#[test]
fn paths_key_uses_the_parameter_representation_and_refuses_partial_pairs() {
    let params = json!([{"in":"query","name":"a","content":{"application/json":{}}},{"in":"query","name":"b","schema":{}}]);
    let op = operation("/?x={a}-{b}", json!({"parameters":params}));
    assert!(
        op.request()
            .parameter(Query, "a", &"one")
            .prepare()
            .is_err()
    );
    assert_eq!(
        op.request()
            .parameter(Query, "a", &"one")
            .parameter(Query, "b", &2)
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/?x=%22one%22-2"
    );
}

#[test]
fn reserved_comma_in_query_is_data() {
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"q","explode":false,"allowReserved":true,"schema":{"type":"array"}}]}),
    );
    assert_eq!(
        op.request()
            .parameter(Query, "q", &["a,b", "c"])
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/?q=a%2Cb,c"
    );
}

#[test]
fn multipart_style_keeps_nested_indices_and_refuses_ambiguous_commas() {
    let op = form(
        "multipart/form-data",
        json!({"type":"array","items":{"type":"array"}}),
        json!({"style":"deepObject"}),
    );
    assert!(
        op.request()
            .form(&json!({"icon":[["a","b"],["c"]]}))
            .prepare()
            .is_err()
    );
    let field = FormField::value("icon", &json!([["a", "b"], ["c"]]), Limits::default())
        .unwrap()
        .array_format(ArrayFormat::Indices);
    let p = op.request().form_fields([field]).prepare().unwrap();
    assert!(
        std::str::from_utf8(p.body().unwrap())
            .unwrap()
            .contains("name=\"icon[1][0]\"")
    );
    let op = form(
        "multipart/form-data",
        json!({"type":"array"}),
        json!({"style":"form","explode":false}),
    );
    assert!(
        op.request()
            .form(&json!({"icon":["a,b","c"]}))
            .prepare()
            .is_err()
    );
}

#[test]
fn identity_coding_accepts_finished_bytes() {
    let op = form(
        "multipart/form-data",
        json!({"type":"string","contentEncoding":"binary"}),
        json!({}),
    );
    let field = FormField::part("icon", Part::bytes(&[0, 255]));
    let req = op.request().form_fields([field]).prepare().unwrap();
    assert!(req.body().unwrap().windows(2).any(|w| w == [0, 255]));
}

#[test]
fn credentials_for_another_origin_do_not_compete() {
    let op = operation("/", json!({"security":[{"login":[],"token":[]}]}));
    let req = op
        .request()
        .credential(
            "login",
            Credential::bearer("good", vec!["https://api.example".into()]),
        )
        .credential(
            "token",
            Credential::bearer("other", vec!["https://else.example".into()]),
        )
        .prepare()
        .unwrap();
    assert!(req.headers().iter().any(|h| h.value() == b"Bearer good"));
}

#[test]
fn a_query_name_can_be_emitted_by_two_fields() {
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"obj","schema":{}},{"in":"query","name":"x","schema":{}}]}),
    );
    assert_eq!(
        op.request()
            .parameter(Query, "obj", &json!({"x":1}))
            .parameter(Query, "x", &2)
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/?x=1&x=2"
    );
}

#[test]
fn required_query_key_uses_the_parameter_representation() {
    let doc=Document::parse(r#"{"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"components":{"securitySchemes":{"api":{"type":"apiKey","in":"query","name":"key"}}},"security":[{"api":[]}],"paths":{"/":{"get":{"parameters":[{"in":"query","name":"key","required":true,"content":{"application/json":{}}}]}}}}"#,None,Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    let cred = || Credential::api_key("hello", vec!["https://api.example".into()]);
    for request in [
        op.request().credential("api", cred()),
        op.request().parameter(Query, "key", &"hello"),
        op.request()
            .parameter(Query, "key", &"hello")
            .credential("api", Credential::api_key("ignored", vec![])),
    ] {
        assert_eq!(
            request.prepare().unwrap().target(),
            "https://api.example/?key=%22hello%22"
        );
    }
    assert!(op.request().prepare().is_err());
}

#[test]
fn a_relative_server_can_contain_an_absolute_url_in_its_path() {
    let doc=Document::parse(r#"{"openapi":"3.1.2","servers":[{"url":"/proxy/https://up.example/v1"}],"paths":{"/x":{"get":{}}}}"#,Some("https://api.example/doc"),Limits::default()).unwrap();
    assert_eq!(
        doc.operations()
            .next()
            .unwrap()
            .request()
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/proxy/https://up.example/v1/x"
    );
}

#[test]
fn an_exploded_root_key_can_contain_brackets_beside_a_nested_field() {
    let op = operation(
        "/",
        json!({"parameters":[{"name":"p","in":"query","schema":{}}]}),
    );
    let req = op
        .request()
        .parameter(Query, "p", &json!({"a[b]":1,"c":{"d":2}}))
        .array_format(ArrayFormat::Brackets)
        .prepare()
        .unwrap();
    assert_eq!(req.target(), "https://api.example/?a%5Bb%5D=1&c%5Bd%5D=2");
}

#[test]
fn referenced_transfer_header_accepts_bytes_and_base64_text() {
    let doc = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],
        "components":{"schemas":{"Coding":{"const":"8bit"}}},
        "paths":{"/":{"post":{"requestBody":{"content":{"multipart/form-data":{
            "schema":{"type":"object","properties":{"icon":{"type":"string"}}},
            "encoding":{"icon":{"headers":{"Content-Transfer-Encoding":{"required":true,
            "schema":{"$ref":"#/components/schemas/Coding"}}}}}}}}}}}});
    let op = Document::parse(doc.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap();
    for f in [
        FormField::part("icon", Part::bytes(b"hello")),
        FormField::value("icon", &"aGVsbG8=", Limits::default()).unwrap(),
    ] {
        let req = op.request().form_fields([f]).prepare().unwrap();
        let body = std::str::from_utf8(req.body().unwrap()).unwrap();
        assert!(body.contains("Content-Type: application/octet-stream"));
        assert!(body.contains("hello"));
    }
}
#[test]
fn a_concrete_part_type_can_add_a_charset() {
    let op = form(
        "multipart/form-data",
        json!({"type":"string"}),
        json!({"contentType":"text/plain, application/json"}),
    );
    let field = FormField::part(
        "icon",
        Part::value(
            dynamic_openapi_client::exact::Value::parse(r#""hello""#, Limits::default()).unwrap(),
        )
        .media_type("text/plain; charset=utf-8"),
    );
    let req = op.request().form_fields([field]).prepare().unwrap();
    assert!(
        std::str::from_utf8(req.body().unwrap())
            .unwrap()
            .contains("text/plain; charset=utf-8")
    );
}

#[test]
fn an_unreadable_shape_leaves_the_format_open() {
    let op = operation(
        "/",
        json!({"parameters":[{"name":"q","in":"query","schema":{"type":"object","properties":false}}]}),
    );
    assert_eq!(
        op.parameters().unwrap()[0].array_formats.need,
        dynamic_openapi_client::ArrayFormatNeed::Optional
    );
    assert_eq!(
        op.request()
            .parameter(Query, "q", &"ok")
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/?q=ok"
    );
}

#[test]
fn generated_accept_skips_weighted_ranges() {
    let op = operation(
        "/",
        json!({"responses":{"200":{"description":"ok","content":{"application/xml;q=0.5":{}, "text/plain":{}}}}}),
    );
    let p = op.request().prepare().unwrap();
    assert_eq!(
        p.headers()
            .iter()
            .find(|h| h.name() == "Accept")
            .unwrap()
            .value(),
        b"text/plain"
    );
}

#[test]
fn limit_diagnostics_keep_the_configured_maximum() {
    use dynamic_openapi_client::diagnostics::{DiagnosticReason, LimitKind};
    let path = format!("/?a=1234567890&b={}", " ".repeat(12));
    let doc = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"paths":{path:{"get":{}}}});
    let limits = Limits {
        target_bytes: 32,
        ..Limits::default()
    };
    let op = Document::parse(doc.to_string(), None, limits)
        .unwrap()
        .operations()
        .next()
        .unwrap();
    let err = op.request().prepare().unwrap_err();
    assert!(
        matches!(err.reason(),Some(DiagnosticReason::Limit{kind:LimitKind::TargetBytes,maximum:32,actual}) if *actual>32)
    );
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"q","schema":{"type":"number"}}]}),
    );
    let n =
        dynamic_openapi_client::exact::Value::parse("1e99999999999999999999999", Limits::default())
            .unwrap();
    let err = op
        .request()
        .parameter_exact(Query, "q", &n)
        .prepare()
        .unwrap_err();
    assert!(
        matches!(err.reason(),Some(DiagnosticReason::Limit{maximum,actual,..}) if *actual==maximum.saturating_add(1))
    );
}

#[test]
fn distinct_cookie_parameters_cannot_emit_the_same_name_in_32() {
    use dynamic_openapi_client::ParameterLocation::Cookie;
    let doc = json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/":{"get":{"parameters":[
        {"name":"pairs","in":"cookie","style":"cookie","schema":{"type":"object"}},
        {"name":"a","in":"cookie","style":"cookie","schema":{"type":"string"}}
    ]}}}});
    let op = Document::parse(doc.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap();
    assert!(
        op.request()
            .parameter(Cookie, "pairs", &json!({"a":"one"}))
            .parameter(Cookie, "a", &"two")
            .prepare()
            .is_err()
    );
}
