#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::{
    ArrayFormat, Credential, Document, Limits,
    ParameterLocation::{self, Query},
    diagnostics::{Code, DiagnosticReason},
    form::{FormField, FormReason, Part},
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
fn a_field_for_items_changes_nothing_where_the_body_has_none() {
    let send = |media: &str, declared: serde_json::Value| {
        let doc = json!({"openapi":"3.2.0","servers":[{"url":"https://api.example"}],
            "paths":{"/":{"post":{"requestBody":{"content":{media:declared}}}}}});
        let doc = Document::parse(doc.to_string(), None, Limits::default()).unwrap();
        let op = doc.operations().next().unwrap();
        let request = op.request();
        let request = if media.starts_with("application/json") {
            request.json(&json!({"x":"ok"}))
        } else {
            request.form_fields([FormField::value("x", &"ok", Limits::default()).unwrap()])
        };
        let request = request.prepare().map_err(|e| e.code())?;
        Ok(String::from_utf8(request.body().unwrap().to_vec()).unwrap())
    };
    let items = json!({"itemSchema":{"type":"number"}});
    assert_eq!(
        send("application/json", items.clone()).unwrap(),
        r#"{"x":"ok"}"#
    );
    assert_eq!(
        send("application/x-www-form-urlencoded", items.clone()).unwrap(),
        "x=ok"
    );
    // Named fields are an object, whatever schema a form-data body given as a list has. OAS
    // §4.14.5.2 ignores an Encoding Object without a corresponding item, and an object has none.
    for declared in [
        items.clone(),
        json!({"prefixEncoding":[{"contentType":"application/json"}]}),
        json!({"itemEncoding":{"contentType":"application/json"}}),
    ] {
        let with = |schema: serde_json::Value| {
            let mut declared = declared.clone();
            declared["schema"] = schema;
            send("multipart/form-data", declared)
        };
        for object in [
            json!({"type":"object"}),
            json!({"properties":{"x":{"type":"string"}}}),
            json!({"allOf":[{"type":"object"},{}]}),
            json!({"type":"array"}),
            json!({"type":["array","object"]}),
            json!({}),
        ] {
            let body = with(object).unwrap();
            assert!(
                body.contains("Content-Type: text/plain\r\n\r\nok\r\n"),
                "{body}"
            );
        }
        let body = send("multipart/form-data", declared.clone()).unwrap();
        assert!(
            body.contains("Content-Type: text/plain\r\n\r\nok\r\n"),
            "{body}"
        );
    }
    let both = json!({"encoding":{},"itemEncoding":{}});
    assert_eq!(
        send("multipart/form-data", both),
        Err(Code::InvalidDeclaration)
    );
    assert_eq!(
        send("application/jsonl", items),
        Err(Code::UnsupportedMedia)
    );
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
    let formats = op.parameters().unwrap()[0].array_formats;
    assert!(!formats.required && formats.formats.len() == 4);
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
fn distinct_cookie_parameters_can_emit_the_same_name_in_32() {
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
    let request = op
        .request()
        .parameter(Cookie, "pairs", &json!({"a":"one"}))
        .parameter(Cookie, "a", &"two")
        .prepare()
        .unwrap();
    assert!(
        request
            .headers()
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("cookie") && h.value() == b"a=one; a=two")
    );
}

#[test]
fn a_defective_field_stays_out_of_the_other_fields_inspection() {
    for encoding in [
        json!({"style":"nope"}),
        json!({"style":"form","explode":"yes"}),
    ] {
        let media = "application/x-www-form-urlencoded";
        let op = operation(
            "/",
            json!({"requestBody":{"content":{media:{"schema":{"type":"object","properties":{
                "a":{"type":"string"},"b":{"type":"string"}}},"encoding":{"b":encoding}}}}}),
        );
        let body = op.describe().unwrap().request_body.unwrap();
        let dynamic_openapi_client::inspect::BodyFields::Declared { fields, .. } =
            &body.media[0].fields
        else {
            panic!("declared fields");
        };
        assert_eq!(
            fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        let send = |value| op.request().form(&value).prepare();
        assert_eq!(
            send(json!({"a":"x"})).unwrap().body().unwrap().as_ref(),
            b"a=x"
        );
        assert!(send(json!({"b":"x"})).is_err());
    }
}

#[test]
fn a_heavy_shared_schema_does_not_end_an_inspection() {
    let properties: serde_json::Map<_, _> = (0..1_000)
        .map(|i| (format!("p{i}"), json!({"type":"string"})))
        .collect();
    let parameters: Vec<_> = (0..100)
        .map(|i| json!({"name":format!("q{i}"),"in":"query","schema":{"$ref":"#/components/schemas/S"}}))
        .collect();
    let doc = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],
        "components":{"schemas":{"S":{"type":"object","properties":properties}}},
        "paths":{"/":{"post":{"parameters":parameters}}}});
    let op = Document::parse(doc.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap();
    assert_eq!(op.parameters().unwrap().len(), 100);
    assert_eq!(op.describe().unwrap().parameters.len(), 100);
}

#[test]
fn a_response_content_that_is_no_object_matches_nothing() {
    let op = operation(
        "/",
        json!({"responses":{"200":{"description":"x","content":{"application/json":{}}},
            "default":{"description":"x","content":[]}}}),
    );
    let request = op.request().prepare().unwrap();
    assert_eq!(request.headers()[0].value(), b"application/json");
}

#[test]
fn a_whole_query_is_supplied_as_fields() {
    let doc = Document::parse(r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/":{"get":{"parameters":[{"name":"filter","in":"querystring","content":{"application/x-www-form-urlencoded":{}}}]}}}}"#, None, Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    assert!(
        op.request()
            .parameter(ParameterLocation::QueryString, "filter", &json!({"a":1}))
            .prepare()
            .is_err()
    );
}

/// OpenAPI 3.2 writes a whole query as it writes a form body.
#[test]
fn a_whole_query_sorts_its_members_and_needs_one_type_for_each() {
    let doc = Document::parse(json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],
        "paths":{"/":{"get":{"parameters":[{"name":"filter","in":"querystring","content":{
            "application/x-www-form-urlencoded":{"schema":{
                "allOf":[{"properties":{"both":{"type":"string"}}},{"properties":{"both":{"type":"number"}}}],
                "properties":{"never":false}
            }}}}]}}}}).to_string(), None, Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    let prepare = |names: &[&str]| {
        let fields = names.iter().map(|name| {
            FormField::value(*name, &"x", Limits::default())
                .unwrap()
                .named_properties()
        });
        op.request().querystring_fields("filter", fields).prepare()
    };
    assert_eq!(
        prepare(&["z", "a"]).unwrap().target(),
        "https://api.example/?a=x&z=x"
    );
    for name in ["both", "never"] {
        assert_eq!(
            prepare(&[name]).unwrap_err().reason(),
            Some(&DiagnosticReason::Form(FormReason::TypeIntersection)),
            "{name}"
        );
    }
}

/// A key's own query parameter can send it as several bracketed pairs.
#[test]
fn a_supplied_key_parameter_sends_bracketed_pairs() {
    let doc = Document::parse(
        json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],
        "components":{"securitySchemes":{"a":{"type":"apiKey","in":"query","name":"key"}}},
        "security":[{"a":[]}],
        "paths":{"/":{"get":{"parameters":[{"name":"key","in":"query","style":"deepObject",
            "explode":true,"schema":{"type":"object"}}]}}}})
        .to_string(),
        None,
        Limits::default(),
    )
    .unwrap();
    let request = doc
        .operations()
        .next()
        .unwrap()
        .request()
        .parameter(Query, "key", &json!({"id":"1","part":"2"}))
        .credential(
            "a",
            Credential::api_key("held", vec!["https://api.example".into()]),
        )
        .prepare()
        .unwrap();
    assert_eq!(
        request.target(),
        "https://api.example/?key%5Bid%5D=1&key%5Bpart%5D=2"
    );
}

/// One field declared as a parameter and as an API key: the request is the same from
/// either source, and a supplied value leaves the held key unsent.
#[test]
fn a_parameter_and_an_api_key_share_one_field() {
    const AWAY: &str = "https://other.example";
    const HERE: &str = "https://api.example";
    let build = |location: &str, required: bool, method: &str| {
        let doc = json!({"openapi":"3.1.2","servers":[{"url":HERE}],
            "components":{"securitySchemes":{
                "a":{"type":"apiKey","in":location,"name":"key"},
                "b":{"type":"apiKey","in":location,"name":"key"},
                "other":{"type":"http","scheme":"bearer"}}},
            "security":[{"a":[],"b":[]},{"other":[]}],
            "paths":{"/":{method:{"parameters":[
                {"name":"key","in":location,"required":required,"schema":{"type":"string"}}]}}}});
        Document::parse(doc.to_string(), None, Limits::default())
            .unwrap()
            .operations()
            .next()
            .unwrap()
    };
    let held = |value: &str, origin: &str| Credential::api_key(value, vec![origin.into()]);
    for (name, location) in [
        ("query", Query),
        ("header", ParameterLocation::Header),
        ("cookie", ParameterLocation::Cookie),
    ] {
        for required in [true, false] {
            let op = build(name, required, "get");
            // The alternative, the caller's value, the keys held for a and b, and the key sent.
            let rows = [
                (0, Some(json!("v")), None, None, Some("v")),
                (0, None, Some(("k", HERE)), None, Some("k")),
                (0, None, None, Some(("k", HERE)), Some("k")),
                (0, None, Some(("k", HERE)), Some(("k", HERE)), Some("k")),
                (0, None, Some(("k", HERE)), Some(("z", HERE)), None),
                (
                    0,
                    Some(json!("v")),
                    Some(("k", HERE)),
                    Some(("z", HERE)),
                    Some("v"),
                ),
                (0, Some(json!("v")), Some(("k", AWAY)), None, Some("v")),
                (0, None, Some(("k", AWAY)), None, None),
                (0, Some(json!(null)), None, None, None),
                (0, None, None, None, None),
            ];
            for (security, value, a, b, sent) in rows {
                let mut request = op.request().security(security);
                if let Some(value) = &value {
                    request = request.parameter(location, "key", value);
                }
                for (scheme, key) in [("a", a), ("b", b)] {
                    if let Some((key, origin)) = key {
                        request = request.credential(scheme, held(key, origin));
                    }
                }
                let context = format!("{name} {required} {value:?} {a:?} {b:?}");
                let result = request.prepare();
                let Some(sent) = sent else {
                    let error = result.expect_err(&context);
                    for text in [error.to_string(), format!("{error:?}")] {
                        assert!(!text.contains("\"k\"") && !text.contains("\"z\""), "{text}");
                    }
                    continue;
                };
                let request = result.unwrap_or_else(|e| panic!("{context}: {e}"));
                let field = |name: &str| {
                    request
                        .headers()
                        .iter()
                        .filter(|h| h.name().eq_ignore_ascii_case(name))
                        .map(|h| String::from_utf8(h.value().to_vec()).unwrap())
                        .collect::<Vec<_>>()
                };
                let (target, header, cookie) = match location {
                    Query => (format!("{HERE}/?key={sent}"), vec![], vec![]),
                    ParameterLocation::Header => {
                        (format!("{HERE}/"), vec![sent.to_owned()], vec![])
                    }
                    _ => (format!("{HERE}/"), vec![], vec![format!("key={sent}")]),
                };
                assert_eq!(request.target(), target, "{context}");
                assert_eq!(field("key"), header, "{context}");
                assert_eq!(field("cookie"), cookie, "{context}");
            }
            // Another alternative is elected, so the held key stays unsent. A required parameter
            // then lacks a value.
            let request = op
                .request()
                .security(1)
                .credential("a", held("k", HERE))
                .credential("other", Credential::bearer("t", vec![HERE.into()]))
                .prepare();
            let request = match request {
                Err(error) if required => {
                    assert_eq!(error.code(), Code::MissingInput);
                    continue;
                }
                request => request.unwrap(),
            };
            assert!(!required, "{name}");
            assert_eq!(request.target(), format!("{HERE}/"));
            assert_eq!(request.credential_schemes(), ["other"]);
            let names: Vec<_> = request.headers().iter().map(|h| h.name()).collect();
            assert!(
                !names
                    .iter()
                    .any(|n| ["key", "cookie"].contains(&n.to_ascii_lowercase().as_str())),
                "{names:?}"
            );
        }
        let op = build(name, false, "trace");
        for request in [
            op.request().security(0).parameter(location, "key", &"v"),
            op.request().security(0).credential("a", held("k", HERE)),
        ] {
            assert!(request.prepare().is_err(), "TRACE {name}");
        }
    }
}

#[test]
fn complete_json_sequence_media_participate_in_accept() {
    let doc=Document::parse(r#"{"openapi":"3.2.1","paths":{"/":{"get":{"responses":{"200":{"description":"ok","content":{"application/jsonl":{},"application/x-ndjson":{},"application/json-seq":{},"application/geo+json-seq":{},"multipart/mixed":{},"text/event-stream":{}}}}}}}}"#,None,Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    assert_eq!(
        op.accept(None, &[]).unwrap().unwrap().value(),
        b"application/geo+json-seq, application/json-seq, application/jsonl, application/x-ndjson"
    );
    for m in [
        "application/jsonl",
        "application/x-ndjson",
        "application/json-seq",
        "application/geo+json-seq",
    ] {
        assert_eq!(
            op.accept(Some(m), &[]).unwrap().unwrap().value(),
            m.as_bytes()
        );
    }
}

#[test]
fn json_whole_query_rejects_competing_query_pairs() {
    for path in ["/", "/?fixed=one"] {
        let doc = Document::parse(json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{(path):{"get":{"parameters":[{"name":"filter","in":"querystring","content":{"application/json":{}}}]}}}}).to_string(),None,Limits::default()).unwrap();
        let op = doc.operations().next().unwrap();
        let prepared = op
            .request()
            .parameter(ParameterLocation::QueryString, "filter", &json!({"a":1}))
            .prepare();
        if path == "/" {
            assert_eq!(
                prepared.unwrap().target(),
                "https://api.example/?%7B%22a%22%3A1%7D"
            );
        } else {
            assert!(prepared.is_err());
        }
    }
}
