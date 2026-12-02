#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, form::*, source::*, transport::*};
use request_case::*;
use serde_json::json;

fn parameter_document(
    version: &str,
    yaml: bool,
    name: &str,
    location: &str,
    style: Option<&str>,
    explode: bool,
    reserved: bool,
) -> Document {
    let source = if yaml {
        format!(
            "openapi: {version}\nservers: [{{url: 'https://api.example'}}]\npaths:\n  /send:\n    get:\n      operationId: send\n      parameters:\n      - name: '{name}'\n        in: {location}\n{}        explode: {explode}\n        allowReserved: {reserved}\n        schema: {{type: object}}\n",
            style.map_or(String::new(), |s| format!("        style: {s}\n"))
        )
    } else {
        let mut parameter = json!({"name":name,"in":location,"explode":explode,"allowReserved":reserved,"schema":{"type":"object"}});
        if let Some(style) = style {
            parameter["style"] = json!(style);
        }
        json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/send":{"get":{"operationId":"send","parameters":[parameter]}}}}).to_string()
    };
    Document::parse(source, Some("https://api.example/spec"), Limits::default()).unwrap()
}
fn exact(text: &str) -> Value {
    Value::parse(text, Limits::default()).unwrap()
}
fn direct(
    operation: &Operation,
    location: ParameterLocation,
    name: &str,
    value: Value,
) -> Result<PreparedRequest, Diagnostic> {
    operation.prepare_case(&CaseInput {
        parameters: vec![CaseParameter {
            location,
            name: name.into(),
            value,
        }],
        ..CaseInput::default()
    })
}
fn check_value_error(error: &Diagnostic, value: &Value, child: &str, reason: DiagnosticReason) {
    let selected = value
        .pointer(child.strip_prefix("/0").unwrap_or(child))
        .unwrap();
    assert_eq!(error.code(), Code::UnsupportedValue);
    assert_eq!(error.reason(), Some(&reason));
    assert_eq!(error.source_context(), Some(selected.source_context()));
    assert_eq!(error.location(), Some(&selected.location()));
}
#[test]
fn deep_object_errors_point_to_exact_and_generated_caller_values() {
    for version in ["3.0.0", "3.0.4", "3.1.0", "3.1.2", "3.2.0", "3.2.1"] {
        for yaml in [false, true] {
            let d =
                parameter_document(version, yaml, "p", "query", Some("deepObject"), true, false);
            let op = d.operation_id("send").unwrap();
            for (text, child, reason) in [
                (r#"["x"]"#, "", DiagnosticReason::UnsupportedStyleValue),
                (r#""scalar""#, "", DiagnosticReason::UnsupportedStyleValue),
                (
                    r#"{"x[y]":1}"#,
                    "/x[y]",
                    DiagnosticReason::AmbiguousStyleDelimiter,
                ),
                (
                    r#"{"x":{"y":1}}"#,
                    "/x",
                    DiagnosticReason::UnsupportedStyleValue,
                ),
            ] {
                let value = exact(text);
                let error = direct(&op, ParameterLocation::Query, "p", value.clone()).unwrap_err();
                check_value_error(&error, &value, child, reason.clone());
                let error = op
                    .request()
                    .parameter_exact(ParameterLocation::Query, "p", &value.clone())
                    .prepare()
                    .unwrap_err();
                check_value_error(&error, &value, child, reason);
                assert!(
                    matches!(error.context(),Some(DiagnosticContext::Parameter {index:0,location:ParameterLocation::Query,name}) if name=="p")
                );
            }
            let array = [TestValue::String("x")];
            let members = [("x[y]", TestValue::U64(1))];
            for (value, child, reason) in [
                (
                    TestValue::Array(&array),
                    "/0",
                    DiagnosticReason::UnsupportedStyleValue,
                ),
                (
                    TestValue::Object(&members),
                    "/x[y]",
                    DiagnosticReason::AmbiguousStyleDelimiter,
                ),
            ] {
                let error = op
                    .request()
                    .parameter(ParameterLocation::Query, "p", &value)
                    .prepare()
                    .unwrap_err();
                assert_eq!(error.code(), Code::UnsupportedValue);
                assert_eq!(error.reason(), Some(&reason));
                assert_eq!(
                    error.source_context().unwrap().origin,
                    SourceOrigin::Constructed
                );
                assert_ne!(error.source_context(), Some(d.root().source_context()));
                assert_eq!(
                    error.location().unwrap().pointer,
                    child.strip_prefix("/0").unwrap_or(child)
                );
                let equivalent = Value::from_serializable(&value, Limits::default()).unwrap();
                assert_eq!(
                    error.location(),
                    Some(
                        &equivalent
                            .clone()
                            .pointer(child.strip_prefix("/0").unwrap_or(child))
                            .unwrap()
                            .location()
                    )
                );
            }
        }
    }
}
#[test]
fn authored_deep_object_configuration_stays_at_the_declaration() {
    for yaml in [false, true] {
        for (version, name, explode, reason) in [
            (
                "3.1.2",
                "p",
                false,
                DiagnosticReason::UnsupportedStyleCombination,
            ),
            (
                "3.2.1",
                "p[x]",
                true,
                DiagnosticReason::AmbiguousStyleDelimiter,
            ),
        ] {
            let d = parameter_document(
                version,
                yaml,
                name,
                "query",
                Some("deepObject"),
                explode,
                false,
            );
            let error = d
                .operation_id("send")
                .unwrap()
                .request()
                .parameter_exact(ParameterLocation::Query, name, &exact(r#"{"x":1}"#))
                .prepare()
                .unwrap_err();
            assert_eq!(error.code(), Code::UnsupportedParameter);
            assert_eq!(error.reason(), Some(&reason));
            assert_eq!(
                error.source_context(),
                Some(d.root().source_trace().authored.unwrap().context())
            );
            assert_eq!(
                error.location().unwrap().pointer,
                "/paths/~1send/get/parameters/0"
            );
        }
    }
}
#[test]
fn cookie_false_explosion_refuses_before_values_for_all_32_schema_cookie_styles() {
    let array = [TestValue::String("a"), TestValue::String("b")];
    let object = [("x", TestValue::String("a"))];
    for version in ["3.2.0", "3.2.1"] {
        for yaml in [false, true] {
            for style in [None, Some("form"), Some("cookie")] {
                for reserved in [false, true] {
                    let d =
                        parameter_document(version, yaml, "p", "cookie", style, false, reserved);
                    let op = d.operation_id("send").unwrap();
                    for (text, ordinary) in [
                        (r#""a""#, TestValue::String("a")),
                        (r#"["a","b"]"#, TestValue::Array(&array)),
                        (r#"{"x":"a"}"#, TestValue::Object(&object)),
                    ] {
                        let direct =
                            direct(&op, ParameterLocation::Cookie, "p", exact(text)).unwrap_err();
                        let fluent = op
                            .request()
                            .parameter_exact(ParameterLocation::Cookie, "p", &exact(text))
                            .prepare()
                            .unwrap_err();
                        let generated = op
                            .request()
                            .parameter(ParameterLocation::Cookie, "p", &ordinary)
                            .prepare()
                            .unwrap_err();
                        for error in [&direct, &fluent, &generated] {
                            assert_eq!(
                                error.code(),
                                Code::InvalidDeclaration,
                                "{version} {yaml} {style:?} {reserved}"
                            );
                            assert_eq!(
                                error.reason(),
                                Some(&DiagnosticReason::UnsupportedStyleCombination)
                            );
                            assert_eq!(
                                error.source_context(),
                                Some(d.root().source_trace().authored.unwrap().context())
                            );
                            let at = error.location().unwrap();
                            assert_eq!(at.pointer, "/paths/~1send/get/parameters/0/explode");
                            assert_eq!(&d.source()[at.start..at.end], "false");
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn exploded_cookies_keep_their_pairs_and_comma_joined_cookie_values_refuse() {
    let cookie = |r: &PreparedRequest| {
        r.headers()
            .iter()
            .find(|h| h.name().eq_ignore_ascii_case("Cookie"))
            .unwrap()
            .value()
            .to_vec()
    };
    for version in ["3.0.4", "3.1.2", "3.2.0", "3.2.1"] {
        let d = parameter_document(version, false, "p", "cookie", Some("form"), true, true);
        let r = d
            .operation_id("send")
            .unwrap()
            .request()
            .parameter_exact(ParameterLocation::Cookie, "p", &exact(r#"["a","b"]"#))
            .prepare()
            .unwrap();
        assert_eq!(cookie(&r), b"p=a; p=b");
        if !version.starts_with("3.2") {
            // `form` without explosion joins members with commas, which a cookie
            // value cannot carry (RFC 6265 §4.1.1), so the value is refused.
            let d = parameter_document(version, false, "p", "cookie", Some("form"), false, false);
            let op = d.operation_id("send").unwrap();
            // An object joins each name to its value with a comma as well.
            for text in [r#"["a","b"]"#, r#"{"a":"x"}"#, r#"{"a":"x","b":"y"}"#] {
                let value = exact(text);
                for error in [
                    op.request()
                        .parameter_exact(ParameterLocation::Cookie, "p", &value)
                        .prepare()
                        .unwrap_err()
                        .clone(),
                    direct(&op, ParameterLocation::Cookie, "p", value.clone()).unwrap_err(),
                ] {
                    assert_eq!(error.code(), Code::InvalidHeader, "{version} {text}");
                    assert_eq!(error.location(), Some(&value.location()));
                    assert_eq!(error.source_context(), Some(value.source_context()));
                }
            }
            // A list of one member has no comma and stays a cookie value; a comma
            // inside data is percent-encoded.
            for (text, wire) in [(r#"["a"]"#, b"p=a".as_slice()), (r#""a,b""#, b"p=a%2Cb")] {
                let r = op
                    .request()
                    .parameter_exact(ParameterLocation::Cookie, "p", &exact(text))
                    .prepare()
                    .unwrap();
                assert_eq!(cookie(&r), wire, "{text}");
            }
        }
    }
}
#[test]
fn form_member_ambiguity_retains_the_caller_owner_and_form_context() {
    for version in ["3.1.2", "3.2.1"] {
        let d=Document::parse(json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{"application/x-www-form-urlencoded":{"schema":{"type":"object","properties":{"p":{"type":"object"}}},"encoding":{"p":{"style":"deepObject","explode":true}}}}}}}}}).to_string(),None,Limits::default()).unwrap();
        let op = d.operation_id("send").unwrap();
        let value = exact(r#"{"x[y]":1}"#);
        let error = op
            .request()
            .form_fields([FormField::exact("p", value.clone())])
            .prepare()
            .unwrap_err();
        check_value_error(
            &error,
            &value,
            "/x[y]",
            DiagnosticReason::AmbiguousStyleDelimiter,
        );
        assert!(matches!(
            error.context(),
            Some(DiagnosticContext::FormField { index: 0, .. })
        ));
        let members = [("x[y]", TestValue::String("a"))];
        let error = op
            .request()
            .form_fields([
                FormField::value("p", &TestValue::Object(&members), Limits::default()).unwrap(),
            ])
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedValue);
        assert_eq!(
            error.source_context().unwrap().origin,
            SourceOrigin::Constructed
        );
        assert_eq!(error.location().unwrap().pointer, "/x[y]");
    }
}
