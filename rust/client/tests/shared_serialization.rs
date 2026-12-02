use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, form::*, source::*};
use serde_json::{Value as Json, json};

const VERSIONS: &[&str] = &["3.0.0", "3.0.4", "3.1.0", "3.1.2", "3.2.0", "3.2.1"];
fn exact(s: &str) -> Value {
    Value::parse(s, Limits::default()).unwrap()
}
fn parameter_doc(
    version: &str,
    location: &str,
    name: &str,
    config: Json,
    limits: Limits,
    key: Option<&str>,
) -> Document {
    let mut p = config;
    p["name"] = json!(name);
    p["in"] = json!(location);
    p["schema"] = json!({});
    let path = if location == "path" {
        p["required"] = json!(true);
        format!("/{{{name}}}")
    } else {
        "/send".into()
    };
    let mut d = json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{path:{"get":{"operationId":"send","parameters":[p]}}}});
    if let Some(key) = key {
        d["components"] =
            json!({"securitySchemes":{"Key":{"type":"apiKey","in":"query","name":key}}});
        d["security"] = json!([{"Key":[]}]);
    }
    Document::parse(d.to_string(), Some("https://api.example/spec"), limits).unwrap()
}
fn form_doc(version: &str, media: &str, schema: Json, encoding: Json, limits: Limits) -> Document {
    let d = json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{media:{"schema":{"type":"object","properties":{"p":schema}},"encoding":{"p":encoding}}}}}}}});
    Document::parse(d.to_string(), None, limits).unwrap()
}
fn query(version: &str, config: Json, value: &str) -> String {
    parameter_doc(version, "query", "p", config, Limits::default(), None)
        .operation_id("send")
        .unwrap()
        .request()
        .parameter_exact(ParameterLocation::Query, "p", &exact(value))
        .prepare()
        .unwrap()
        .target()
        .split_once('?')
        .unwrap()
        .1
        .into()
}
#[test]
fn shared_query_atoms_separate_names_data_delimiters_and_percent_domains() {
    for version in VERSIONS {
        for (config, value, expected) in [
            (
                json!({"style":"form","explode":false}),
                r#"["a,b","c d"]"#,
                "p=a%2Cb,c%20d",
            ),
            (
                json!({"style":"form","explode":false}),
                r#"{"x":1,"y":"a b"}"#,
                "p=x,1,y,a%20b",
            ),
            (
                json!({"style":"form","explode":true}),
                r#"{"x":1,"y":"a b"}"#,
                "x=1&y=a%20b",
            ),
            (
                json!({"style":"deepObject","explode":true}),
                r#"{"order":"o 7","source":"web"}"#,
                "p%5Border%5D=o%207&p%5Bsource%5D=web",
            ),
            (
                json!({"style":"deepObject","explode":true,"allowReserved":true}),
                r#"{"café +":"é"}"#,
                "p%5Bcaf%C3%A9%20%2B%5D=%C3%A9",
            ),
            (
                json!({"allowReserved":true}),
                r#""x=1&admin=true+#[]""#,
                "p=x%3D1%26admin%3Dtrue%2B%23%5B%5D",
            ),
            (
                json!({"allowReserved":true}),
                r#""%2f%2F%26%GG%""#,
                "p=%2f%2F%26%25GG%25",
            ),
            (json!({}), r#""%2F""#, "p=%252F"),
            (json!({"allowReserved":true}), r#""a\r\nb""#, "p=a%0D%0Ab"),
            (json!({"allowReserved":true}), r#""a%0d%0Ab""#, "p=a%0d%0Ab"),
            (
                json!({"explode":true,"allowReserved":true}),
                r#"{"x&token":"attacker"}"#,
                "x%26token=attacker",
            ),
            (
                json!({"explode":true,"allowReserved":true}),
                r#"{"%74oken":"attacker"}"#,
                "%2574oken=attacker",
            ),
            (
                json!({"explode":false,"allowReserved":true}),
                r#"{"a,b":1,"k":"x=y&z"}"#,
                "p=a%2Cb,1,k,x%3Dy%26z",
            ),
            (
                json!({"explode":false,"allowReserved":true}),
                r#"["a,b","c/d"]"#,
                "p=a%2Cb,c/d",
            ),
        ] {
            assert_eq!(
                query(version, config, value),
                expected,
                "{version}: {value}"
            );
        }
    }
}
#[test]
fn deep_object_refusals_retain_source_and_caller_context() {
    for version in VERSIONS {
        for (value, reason) in [
            (r#"["x"]"#, DiagnosticReason::UnsupportedStyleValue),
            (r#"{"x":{"y":1}}"#, DiagnosticReason::UnsupportedStyleValue),
            (r#"{"x[y]":1}"#, DiagnosticReason::AmbiguousStyleDelimiter),
        ] {
            let doc = parameter_doc(
                version,
                "query",
                "p",
                json!({"style":"deepObject","explode":true}),
                Limits::default(),
                None,
            );
            let error = doc
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, "p", &exact(value))
                .prepare()
                .unwrap_err();
            assert_eq!(error.reason(), Some(&reason));
            assert!(error.location().is_some());
            assert!(
                matches!(error.context(),Some(DiagnosticContext::Parameter { name,.. }) if name=="p")
            );
        }
        let doc = parameter_doc(
            version,
            "query",
            "p",
            json!({"style":"deepObject","explode":false}),
            Limits::default(),
            None,
        );
        let result = doc
            .operation_id("send")
            .unwrap()
            .request()
            .parameter_exact(ParameterLocation::Query, "p", &exact(r#"{"x":1}"#))
            .prepare();
        if version.starts_with("3.2") {
            assert!(result.unwrap().target().ends_with("p%5Bx%5D=1"));
        } else {
            assert_eq!(
                result.unwrap_err().reason(),
                Some(&DiagnosticReason::UnsupportedStyleCombination)
            );
        }
    }
}
#[test]
fn path_reserved_applicability_and_literal_header_atoms() {
    for version in VERSIONS {
        let d = parameter_doc(
            version,
            "path",
            "p",
            json!({"allowReserved":true}),
            Limits::default(),
            None,
        );
        let r = d
            .operation_id("send")
            .unwrap()
            .request()
            .parameter(ParameterLocation::Path, "p", &"a/b?c#d:~")
            .prepare()
            .unwrap();
        assert_eq!(
            r.target(),
            if version.starts_with("3.2") {
                "https://api.example/a%2Fb%3Fc%23d:~"
            } else {
                "https://api.example/a%2Fb%3Fc%23d%3A~"
            }
        );
        for (value, explode, expected) in [
            (r#"["a b","c%20d"]"#, false, "a b,c%20d"),
            (r#"{"x":1,"y":"a b"}"#, true, "x=1,y=a b"),
        ] {
            let d = parameter_doc(
                version,
                "header",
                "p",
                json!({"explode":explode}),
                Limits::default(),
                None,
            );
            let r = d
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Header, "p", &exact(value))
                .prepare()
                .unwrap();
            assert_eq!(r.headers()[0].value(), expected.as_bytes());
        }
        let d = parameter_doc(version, "header", "p", json!({}), Limits::default(), None);
        assert!(
            d.operation_id("send")
                .unwrap()
                .request()
                .parameter(
                    ParameterLocation::Header,
                    "p",
                    &"x\r\nAuthorization: stolen"
                )
                .prepare()
                .is_err()
        );
    }
}
#[test]
fn form_style_and_content_profiles_keep_32_outer_array_expansion() {
    for version in VERSIONS {
        for (encoding, input, schema, expected) in [
            (json!({}), r#""~* ""#, json!({"type":"string"}), "p=%7E*+"),
            (
                json!({"style":"form"}),
                r#""~* ""#,
                json!({"type":"string"}),
                "p=~%2A%20",
            ),
            (
                json!({"allowReserved":true}),
                r#""/?:@!$'()*+,;""#,
                json!({"type":"string"}),
                "p=/?:@!$'()*%2B,;",
            ),
            (
                json!({"style":"deepObject","explode":true}),
                r#"{"x":1,"label":"a b"}"#,
                json!({"type":"object"}),
                "p%5Bx%5D=1&p%5Blabel%5D=a%20b",
            ),
            (
                json!({"style":"form","explode":false}),
                r#"["a,b","c d"]"#,
                json!({"type":"array","items":{"type":"string"}}),
                if version.starts_with("3.2") {
                    "p=a%2Cb&p=c%20d"
                } else {
                    "p=a%2Cb,c%20d"
                },
            ),
        ] {
            let d = form_doc(
                version,
                "application/x-www-form-urlencoded",
                schema,
                encoding,
                Limits::default(),
            );
            let r = d
                .operation_id("send")
                .unwrap()
                .request()
                .form_fields([FormField::exact("p", exact(input))])
                .prepare()
                .unwrap();
            assert_eq!(
                r.body().map(AsRef::as_ref).unwrap(),
                expected.as_bytes(),
                "{version}"
            );
        }
    }
}
#[test]
fn multipart_style_is_literal_and_30_ignores_style_fields() {
    for version in VERSIONS {
        let d = form_doc(
            version,
            "multipart/form-data",
            json!({"type":"object"}),
            json!({"style":"deepObject","explode":true,"allowReserved":true}),
            Limits::default(),
        );
        let r = d
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::exact("p", exact(r#"{"x":"a%2F&=+é"}"#))])
            .prepare()
            .unwrap();
        let body = std::str::from_utf8(r.body().map(AsRef::as_ref).unwrap()).unwrap();
        if version.starts_with("3.0") {
            assert!(body.contains(
                "name=\"p\"\r\nContent-Type: application/json\r\n\r\n{\"x\":\"a%2F&=+é\"}"
            ));
        } else {
            assert!(body.contains("name=\"p[x]\"\r\n\r\na%2F&=+é\r\n"));
        }
    }
}
fn key() -> Credential {
    Credential::api_key("dummy-token", vec!["https://api.example".into()])
}
#[test]
fn security_compares_final_names_and_preserves_namespace_separation() {
    for version in VERSIONS {
        for (style, credential_name, value) in [
            ("form", "token", r#"{"token":"attacker"}"#),
            ("deepObject", "p[x]", r#"{"x":1}"#),
        ] {
            let d = parameter_doc(
                version,
                "query",
                "p",
                json!({"style":style,"explode":true}),
                Limits::default(),
                Some(credential_name),
            );
            let e = d
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, "p", &exact(value))
                .credential("Key", key())
                .prepare()
                .unwrap_err();
            assert_eq!(e.code(), Code::CredentialCollision);
        }
        let d = parameter_doc(
            version,
            "query",
            "p",
            json!({"explode":true,"allowReserved":true}),
            Limits::default(),
            Some("token"),
        );
        let r = d
            .operation_id("send")
            .unwrap()
            .request()
            .parameter_exact(
                ParameterLocation::Query,
                "p",
                &exact(r#"{"x&token":"attacker","%74oken":"attacker"}"#),
            )
            .credential("Key", key())
            .prepare()
            .unwrap();
        assert!(
            r.target()
                .ends_with("x%26token=attacker&%2574oken=attacker&token=dummy-token")
        );
        let source = json!({"openapi":version,"servers":[{"url":"https://api.example"}],"security":[{"Key":[]}],"components":{"securitySchemes":{"Key":{"type":"apiKey","in":"query","name":"token"}}},"paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{"application/x-www-form-urlencoded":{"schema":{"type":"object","properties":{"token":{"type":"string"}}}}}}}}}});
        let d = Document::parse(source.to_string(), None, Limits::default()).unwrap();
        let r = d
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value("token", &"body-value", Limits::default()).unwrap()])
            .credential("Key", key())
            .prepare()
            .unwrap();
        assert_eq!(r.body().map(AsRef::as_ref).unwrap(), b"token=body-value");
        assert!(r.target().ends_with("?token=dummy-token"));
    }
}
#[test]
fn transformed_growth_is_admitted_before_output_and_form_limits_do_not_cap_parameters() {
    let limits = Limits {
        target_bytes: 64,
        form_work: 0,
        form_fields: 0,
        ..Limits::default()
    };
    let d = parameter_doc(
        "3.2.1",
        "query",
        "p",
        json!({"style":"deepObject"}),
        limits.clone(),
        None,
    );
    let op = d.operation_id("send").unwrap();
    assert!(
        op.request()
            .parameter_exact(ParameterLocation::Query, "p", &exact(r#"{"x":"ok"}"#))
            .prepare()
            .is_ok()
    );
    let big = "é".repeat(5000);
    let v = Value::from_serializable(&json!({"x":big}), Limits::default()).unwrap();
    let e = op
        .request()
        .parameter_exact(ParameterLocation::Query, "p", &v.clone())
        .prepare()
        .unwrap_err();
    assert!(matches!(
        e.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::TargetBytes,
            ..
        })
    ));
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        op.request()
            .parameter(ParameterLocation::Query, "p", &"x")
            .cancellation(cancel.clone())
            .prepare()
            .unwrap_err()
            .code(),
        Code::Cancelled
    );
    let d = form_doc(
        "3.2.1",
        "application/x-www-form-urlencoded",
        json!({"type":"object"}),
        json!({"style":"deepObject"}),
        Limits {
            form_metadata_bytes: 4,
            ..Limits::default()
        },
    );
    let e = d
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::exact("p", exact(r#"{"long":1}"#))])
        .prepare()
        .unwrap_err();
    assert!(matches!(
        e.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::FormMetadataBytes,
            ..
        })
    ));
}

#[test]
fn chunk_boundaries_keep_unicode_and_percent_triplets_and_exact_numbers() {
    let input = format!("{}é%2f%GG", "x".repeat(3071));
    let d = parameter_doc(
        "3.2.1",
        "query",
        "p",
        json!({"allowReserved":true}),
        Limits::default(),
        None,
    );
    let r = d
        .operation_id("send")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Query, "p", &input.as_str())
        .prepare()
        .unwrap();
    assert_eq!(
        r.target().split_once('?').unwrap().1,
        format!("p={}%C3%A9%2f%25GG", "x".repeat(3071))
    );
    let input = format!("{}é", "x".repeat(4095));
    let d = parameter_doc("3.2.1", "header", "p", json!({}), Limits::default(), None);
    let r = d
        .operation_id("send")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Header, "p", &input.as_str())
        .prepare()
        .unwrap();
    assert_eq!(r.headers()[0].value(), input.as_bytes());
    assert_eq!(
        query(
            "3.2.1",
            json!({"style":"deepObject"}),
            r#"{"n":9007199254740993,"exponent":1.2300e+8}"#
        ),
        "p%5Bn%5D=9007199254740993&p%5Bexponent%5D=1.2300e%2B8"
    );
}

#[test]
fn yaml_declaration_refusal_retains_authored_location_and_ignored_boolean_is_typed() {
    let source = "openapi: 3.1.2\nservers:\n- url: https://api.example\npaths:\n  /send:\n    get:\n      operationId: send\n      parameters:\n      - name: p\n        in: query\n        style: deepObject\n        explode: false\n        schema: {}\n";
    let d = Document::parse(
        source,
        Some("https://api.example/spec.yaml"),
        Limits::default(),
    )
    .unwrap();
    let e = d
        .operation_id("send")
        .unwrap()
        .request()
        .parameter_exact(ParameterLocation::Query, "p", &exact(r#"{"x":1}"#))
        .prepare()
        .unwrap_err();
    assert_eq!(
        e.reason(),
        Some(&DiagnosticReason::UnsupportedStyleCombination)
    );
    let location = e.location().unwrap();
    assert!(source[location.start..location.end].contains("style: deepObject"));
    assert_eq!(e.source_context().unwrap().origin, SourceOrigin::Authored);
    let d = parameter_doc(
        "3.2.1",
        "query",
        "p",
        json!({"style":"deepObject","explode":"false"}),
        Limits::default(),
        None,
    );
    let e = d
        .operation_id("send")
        .unwrap()
        .request()
        .parameter_exact(ParameterLocation::Query, "p", &exact(r#"{"x":1}"#))
        .prepare()
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidDeclaration);
    let d = parameter_doc(
        "3.2.1",
        "query",
        "p[x]",
        json!({"style":"deepObject"}),
        Limits::default(),
        None,
    );
    let e = d
        .operation_id("send")
        .unwrap()
        .request()
        .parameter_exact(ParameterLocation::Query, "p[x]", &exact(r#"{"x":1}"#))
        .prepare()
        .unwrap_err();
    assert_eq!(e.reason(), Some(&DiagnosticReason::AmbiguousStyleDelimiter));
}

fn cookie_header(request: &transport::PreparedRequest) -> String {
    let field = request
        .headers()
        .iter()
        .find(|h| h.name().eq_ignore_ascii_case("cookie"))
        .unwrap();
    String::from_utf8(field.value().to_vec()).unwrap()
}
fn cookie_document(version: &str, parameter: Json) -> Document {
    let d = json!({"openapi":version,"servers":[{"url":"https://api.example"}],
        "paths":{"/send":{"get":{"operationId":"send","parameters":[parameter]}}}});
    Document::parse(d.to_string(), None, Limits::default()).unwrap()
}
fn send_cookie(document: &Document, name: &str, value: &str) -> Result<String, Diagnostic> {
    document
        .operation_id("send")
        .unwrap()
        .request()
        .parameter_exact(ParameterLocation::Cookie, name, &exact(value))
        .prepare()
        .map(|request| cookie_header(&request))
}
#[test]
fn cookie_names_are_sent_unchanged_and_values_follow_the_style() {
    for version in VERSIONS {
        // A cookie name is a token (RFC 6265 §4.1.1) the server matches as it
        // is. form style percent-encodes the value, as RFC 6570 does.
        for (name, config, value, expected) in [
            ("a+b!", json!({}), r#""x y""#, "a+b!=x%20y"),
            ("__Host-id", json!({}), r#""v""#, "__Host-id=v"),
            ("p", json!({}), r#""a+b/c""#, "p=a%2Bb%2Fc"),
            (
                "p",
                json!({"explode":true}),
                r#"{"k+1":"v w"}"#,
                "k+1=v%20w",
            ),
            // An exploded object writes only its members' names.
            (
                "user prefs",
                json!({}),
                r#"{"theme":"dark","k+1":"v"}"#,
                "theme=dark; k+1=v",
            ),
        ] {
            let mut parameter = config;
            parameter["name"] = json!(name);
            parameter["in"] = json!("cookie");
            parameter["schema"] = json!({});
            let document = cookie_document(version, parameter);
            assert_eq!(
                send_cookie(&document, name, value).unwrap(),
                expected,
                "{version}: {name}"
            );
        }
        // A name that is not a token cannot be a cookie name at all.
        for (name, config, value) in [
            ("a b", json!({}), r#""v""#),
            ("a=b", json!({}), r#""v""#),
            ("caf\u{e9}", json!({}), r#""v""#),
            ("a b", json!({"explode":true}), r#"["v","w"]"#),
            ("p", json!({"explode":true}), r#"{"a b":"v"}"#),
            ("p", json!({"explode":true}), r#"{"a;b":"v"}"#),
            ("p", json!({"explode":true}), r#"{"":"v"}"#),
        ] {
            let mut parameter = config;
            parameter["name"] = json!(name);
            parameter["in"] = json!("cookie");
            parameter["schema"] = json!({});
            let document = cookie_document(version, parameter);
            let error = send_cookie(&document, name, value).unwrap_err();
            assert_eq!(
                error.code(),
                Code::InvalidHeader,
                "{version}: {name} {value}"
            );
            assert!(error.location().is_some(), "{version}: {name} {value}");
        }
    }
}
#[test]
fn cookie_content_is_its_representation_unchanged() {
    for version in VERSIONS {
        // OAS recommends content for a cookie whose value percent-encoding does
        // not suit (§4.8.12.2.3, Appendix D.1): the representation is the value.
        for (media, value, expected) in [
            ("text/plain", r#""a+b/c=d%20!""#, "c=a+b/c=d%20!"),
            ("text/plain", "7", "c=7"),
            ("application/json", "42", "c=42"),
            ("application/json", "true", "c=true"),
            ("application/json", r#""abc""#, r#"c="abc""#),
        ] {
            let document = cookie_document(
                version,
                json!({"name":"c","in":"cookie","content":{media:{}}}),
            );
            assert_eq!(
                send_cookie(&document, "c", value).unwrap(),
                expected,
                "{version}: {media} {value}"
            );
        }
        // A representation outside cookie-octets cannot be sent unchanged.
        for (media, value) in [
            ("text/plain", r#""a b""#),
            ("text/plain", r#""a;b""#),
            ("text/plain", r#""a,b""#),
            ("text/plain", r#""a\\b""#),
            ("text/plain", r#""café""#),
            ("application/json", r#"{"a":1}"#),
            ("application/json", "[1,2]"),
            ("application/json", r#""a b""#),
        ] {
            let document = cookie_document(
                version,
                json!({"name":"c","in":"cookie","content":{media:{}}}),
            );
            let error = send_cookie(&document, "c", value).unwrap_err();
            assert_eq!(
                error.code(),
                Code::InvalidHeader,
                "{version}: {media} {value}"
            );
            assert!(error.location().is_some(), "{version}: {media} {value}");
        }
    }
}

#[test]
fn a_query_key_collides_with_a_parameter_of_the_same_decoded_name() {
    // The content parameter's name is spelled `a+b*%7E` and the key's `a%20b%2A~`;
    // a server decodes both to `a b*~`, so sending both would repeat the name.
    for version in VERSIONS {
        for (parameter, value) in [
            (json!({"content":{"text/plain":{}}}), r#""x""#),
            (json!({"schema":{}}), r#""x""#),
            (
                json!({"schema":{},"style":"form","explode":true}),
                r#"{"a b*~":"x"}"#,
            ),
        ] {
            let name = if value.starts_with('{') { "p" } else { "a b*~" };
            let mut parameter = parameter;
            parameter["name"] = json!(name);
            parameter["in"] = json!("query");
            let source = json!({"openapi":version,"servers":[{"url":"https://api.example"}],
                "components":{"securitySchemes":{"Key":{"type":"apiKey","in":"query","name":"a b*~"}}},
                "security":[{"Key":[]}],
                "paths":{"/send":{"get":{"operationId":"send","parameters":[parameter]}}}});
            let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
            let error = document
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, name, &exact(value))
                .credential("Key", key())
                .prepare()
                .unwrap_err();
            assert_eq!(error.code(), Code::CredentialCollision, "{version} {value}");
        }
    }
}

#[test]
fn a_content_query_name_is_form_urlencoded_with_its_value() {
    // A content query parameter is one form-urlencoded pair: RFC 1866 §8.2.1
    // escapes the name and the value alike (OAS 3.1.2 Appendix E.4). A style
    // name is an RFC 6570 variable name and keeps its RFC 3986 spelling.
    for version in VERSIONS {
        for (parameter, expected) in [
            (json!({"content":{"text/plain":{}}}), "a+b*%7E=a+b*%7E"),
            (json!({"schema":{}}), "a%20b%2A~=a%20b%2A~"),
        ] {
            let mut parameter = parameter;
            parameter["name"] = json!("a b*~");
            parameter["in"] = json!("query");
            let source = json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/send":{"get":{"operationId":"send","parameters":[parameter]}}}});
            let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
            let request = document
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, "a b*~", &exact(r#""a b*~""#))
                .prepare()
                .unwrap();
            assert_eq!(
                request.target(),
                format!("https://api.example/send?{expected}"),
                "{version}"
            );
        }
    }
}

fn location(name: &str) -> ParameterLocation {
    match name {
        "path" => ParameterLocation::Path,
        "query" => ParameterLocation::Query,
        "header" => ParameterLocation::Header,
        "cookie" => ParameterLocation::Cookie,
        _ => unreachable!(),
    }
}
#[test]
fn an_undefined_style_value_is_left_out_and_a_required_one_is_missing() {
    // RFC 6570 §2.3 calls null, an empty list and an empty object undefined, and an
    // expansion leaves an undefined variable out (§3.2.1).
    for version in VERSIONS {
        for (place, config) in [
            ("query", json!({})),
            ("query", json!({"explode":false})),
            ("query", json!({"style":"deepObject","explode":true})),
            ("query", json!({"style":"pipeDelimited"})),
            ("header", json!({})),
            ("header", json!({"explode":true})),
            ("cookie", json!({})),
        ] {
            let d = parameter_doc(version, place, "p", config, Limits::default(), None);
            let operation = d.operation_id("send").unwrap();
            let at = location(place);
            for value in ["null", "[]", "{}", " { } "] {
                let request = operation
                    .request()
                    .parameter_exact(at, "p", &exact(value))
                    .prepare()
                    .unwrap();
                assert_eq!(
                    request.target(),
                    "https://api.example/send",
                    "{version} {place} {value}"
                );
                assert!(request.headers().is_empty(), "{version} {place} {value}");
            }
            // The ordinary route reaches the same values.
            let none: Option<u8> = None;
            for request in [
                operation.request().parameter(at, "p", &none).prepare(),
                operation
                    .request()
                    .parameter(at, "p", &Vec::<u8>::new())
                    .prepare(),
            ] {
                assert_eq!(request.unwrap().target(), "https://api.example/send");
            }
        }
        // An empty string is a defined value, and is sent.
        let d = parameter_doc(version, "query", "p", json!({}), Limits::default(), None);
        let request = d
            .operation_id("send")
            .unwrap()
            .request()
            .parameter_exact(ParameterLocation::Query, "p", &exact(r#""""#))
            .prepare()
            .unwrap();
        assert_eq!(request.target(), "https://api.example/send?p=");
        // A collection holding null is defined; its null member has no expansion.
        let error = d
            .operation_id("send")
            .unwrap()
            .request()
            .parameter_exact(ParameterLocation::Query, "p", &exact("[null]"))
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedValue);
        // A required parameter with an undefined value is missing.
        for (place, config) in [
            ("path", json!({})),
            ("query", json!({"required":true})),
            ("header", json!({"required":true})),
            ("cookie", json!({"required":true})),
        ] {
            let d = parameter_doc(version, place, "p", config, Limits::default(), None);
            for value in ["null", "[]", "{}"] {
                let error = d
                    .operation_id("send")
                    .unwrap()
                    .request()
                    .parameter_exact(location(place), "p", &exact(value))
                    .prepare()
                    .unwrap_err();
                assert_eq!(
                    error.code(),
                    Code::MissingInput,
                    "{version} {place} {value}"
                );
                assert_eq!(error.source_context(), Some(d.root().source_context()));
                assert!(matches!(
                    error.context(),
                    Some(DiagnosticContext::Parameter { name, .. }) if name == "p"
                ));
            }
        }
        // A content parameter has no RFC 6570 expansion: its value is a representation.
        let d = cookie_document(
            version,
            json!({"name":"p","in":"query","content":{"application/json":{}}}),
        );
        for (value, query) in [("null", "p=null"), ("{}", "p=%7B%7D"), ("[]", "p=%5B%5D")] {
            let request = d
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, "p", &exact(value))
                .prepare()
                .unwrap();
            assert_eq!(
                request.target().split_once('?').unwrap().1,
                query,
                "{version} {value}"
            );
        }
    }
}
#[test]
fn header_values_are_sent_unchanged_in_every_3_x_edition() {
    // OAS 3.1.2 forbids percent-encoding a header value (§4.8.12.2.2), and its
    // Appendix D.1 records that percent-encoding was never intended for headers, so
    // `simple` header values are written as they are under 3.0 as well. A value
    // must still be a valid field value (RFC 9110 §5.5).
    for version in VERSIONS {
        let d = parameter_doc(version, "header", "X-P", json!({}), Limits::default(), None);
        let operation = d.operation_id("send").unwrap();
        for (value, wire) in [
            (
                r#""Tue, 01 Dec 2026 10:00:00 GMT""#,
                "Tue, 01 Dec 2026 10:00:00 GMT",
            ),
            (r#""W/\"a+b=\"""#, r#"W/"a+b=""#),
            (r#""abc/+=%20é""#, "abc/+=%20é"),
            (r#"["a b","c/d"]"#, "a b,c/d"),
        ] {
            let request = operation
                .request()
                .parameter_exact(ParameterLocation::Header, "X-P", &exact(value))
                .prepare()
                .unwrap();
            assert_eq!(
                request.headers()[0].value(),
                wire.as_bytes(),
                "{version} {value}"
            );
        }
        for value in [r#""a\r\nX-Injected: 1""#, r#""a\u0000b""#, r#""a\nb""#] {
            let error = operation
                .request()
                .parameter_exact(ParameterLocation::Header, "X-P", &exact(value))
                .prepare()
                .unwrap_err();
            assert_eq!(error.code(), Code::InvalidHeader, "{version} {value}");
        }
    }
}
