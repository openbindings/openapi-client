//! Swagger 2.0 §6.4.9 `allowEmptyValue` for query and formData parameters.
use dynamic_openapi_client::{
    Cancellation, Diagnostic, Document, Limits, ParameterLocation, diagnostics::*, exact::Value,
    form::*, transport::PreparedRequest,
};
use serde_json::json;

const FLAGS: [Option<bool>; 3] = [None, Some(false), Some(true)];
const QUERY: &str = "/paths/~1list/get/parameters/0";
const FIELD: &str = "/paths/~1send/post/parameters/0";
const URLENCODED: &str = "application/x-www-form-urlencoded";
const MULTIPART: &str = "multipart/form-data";
const EMPTY_PART: &str = "name=\"f\"\r\nContent-Type: text/plain\r\n\r\n\r\n";

fn document(value: &serde_json::Value, limits: Limits) -> Document {
    Document::parse(
        value.to_string(),
        Some("https://api.example/spec.json"),
        limits,
    )
    .unwrap()
}

fn flagged(mut parameter: serde_json::Value, flag: Option<bool>) -> serde_json::Value {
    if let Some(flag) = flag {
        parameter["allowEmptyValue"] = json!(flag);
    }
    parameter
}

fn query_api(parameter: serde_json::Value) -> serde_json::Value {
    json!({"swagger":"2.0","host":"api.example","schemes":["https"],
        "paths":{"/list":{"get":{"operationId":"list","parameters":[parameter],
        "responses":{"204":{"description":"empty"}}}}}})
}

fn form_api(fields: serde_json::Value, media: &str) -> serde_json::Value {
    json!({"swagger":"2.0","host":"api.example","schemes":["https"],"consumes":[media],
        "paths":{"/send":{"post":{"operationId":"send","parameters":fields,
        "responses":{"204":{"description":"empty"}}}}}})
}

fn exact_value(raw: &str) -> Value {
    Value::parse(raw, Limits::default()).unwrap()
}

fn target(result: Result<PreparedRequest, Diagnostic>) -> Result<String, Diagnostic> {
    result.map(|request| request.target().to_owned())
}

fn wire(result: Result<PreparedRequest, Diagnostic>) -> Result<String, Diagnostic> {
    let body = result?.body().unwrap().to_vec();
    Ok(String::from_utf8(body).unwrap())
}

fn send_query(doc: &Document, raw: &str) -> Result<String, Diagnostic> {
    let operation = doc.operation_id("list").unwrap();
    let value = exact_value(raw);
    let request = operation
        .request()
        .parameter_exact(ParameterLocation::Query, "q", &value);
    target(request.prepare())
}

fn send_form(doc: &Document, fields: Vec<FormField<'_>>) -> Result<String, Diagnostic> {
    let operation = doc.operation_id("send").unwrap();
    wire(operation.request().form_fields(fields).prepare())
}

fn text(value: &str) -> FormField<'static> {
    FormField::value("f", value, Limits::default()).unwrap()
}

fn assert_query_refused(error: &Diagnostic, pointer: &str) {
    assert_eq!(error.code(), Code::UnsupportedValue, "{error:?}");
    assert_eq!(error.location().unwrap().pointer, pointer);
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::Parameter { index: 0, .. })
    ));
}

fn assert_field_refused(error: &Diagnostic, pointer: &str) {
    assert_eq!(error.code(), Code::UnsupportedValue, "{error:?}");
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Form(FormReason::ValueShape))
    );
    assert_eq!(error.location().unwrap().pointer, pointer);
    assert!(matches!(
        error.context(),
        Some(DiagnosticContext::FormField { index: 0, .. })
    ));
}

#[test]
fn an_empty_query_value_needs_explicit_permission() {
    for flag in FLAGS {
        let parameter = flagged(json!({"name":"q","in":"query","type":"string"}), flag);
        let doc = document(&query_api(parameter), Limits::default());
        let operation = doc.operation_id("list").unwrap();
        // Ordinary, exact and custom-transport preparation share one check.
        let ordinary = operation
            .request()
            .parameter(ParameterLocation::Query, "q", &"");
        let empty = exact_value(r#""""#);
        let builder = operation
            .request()
            .parameter_exact(ParameterLocation::Query, "q", &empty);
        let (advanced, _) = dynamic_openapi_client::advanced::prepare(builder);
        for result in [
            target(ordinary.prepare()),
            send_query(&doc, r#""""#),
            target(advanced),
        ] {
            if flag == Some(true) {
                assert_eq!(result.unwrap(), "https://api.example/list?q=");
            } else {
                assert_query_refused(&result.unwrap_err(), QUERY);
            }
        }
        // Blank and falsy values are not empty.
        for (raw, expected) in [(r#"" ""#, "q=%20"), ("false", "q=false"), ("0", "q=0")] {
            let expected = format!("https://api.example/list?{expected}");
            assert_eq!(send_query(&doc, raw).unwrap(), expected);
        }
        // Omission stays absent, and null and [] keep their own refusal.
        assert_eq!(
            target(operation.request().prepare()).unwrap(),
            "https://api.example/list"
        );
        for raw in ["null", "[]"] {
            let code = send_query(&doc, raw).unwrap_err().code();
            assert_eq!(code, Code::UnsupportedValue);
        }
    }
}

#[test]
fn each_emitted_query_pair_is_checked() {
    for format in [
        None,
        Some("csv"),
        Some("ssv"),
        Some("tsv"),
        Some("pipes"),
        Some("multi"),
    ] {
        for flag in FLAGS {
            let mut parameter =
                json!({"name":"q","in":"query","type":"array","items":{"type":"string"}});
            if let Some(format) = format {
                parameter["collectionFormat"] = json!(format);
            }
            let doc = document(&query_api(flagged(parameter, flag)), Limits::default());
            let allowed = flag == Some(true);
            // One empty item is one empty pair in every format.
            let single = send_query(&doc, r#"[""]"#);
            if allowed {
                assert_eq!(single.unwrap(), "https://api.example/list?q=");
            } else {
                assert_query_refused(&single.unwrap_err(), QUERY);
            }
            // A real separator makes a joined value nonempty. Multi sends the
            // empty item as its own pair.
            let pair = send_query(&doc, r#"["","x"]"#);
            let joined = match format {
                Some("multi") => "q=&q=x",
                Some("ssv") => "q=%20x",
                Some("tsv") => "q=%09x",
                Some("pipes") => "q=%7Cx",
                _ => "q=,x",
            };
            if format == Some("multi") && !allowed {
                assert_query_refused(&pair.unwrap_err(), QUERY);
            } else {
                assert_eq!(pair.unwrap(), format!("https://api.example/list?{joined}"));
            }
            let code = send_query(&doc, "[]").unwrap_err().code();
            assert_eq!(code, Code::UnsupportedValue);
        }
    }
}

#[test]
fn permission_changes_neither_omission_nor_requirement() {
    for required in [false, true] {
        for flag in FLAGS {
            let parameter = json!({"name":"q","in":"query","type":"string","required":required});
            let doc = document(&query_api(flagged(parameter, flag)), Limits::default());
            let absent = doc.operation_id("list").unwrap().request().prepare();
            if required {
                assert_eq!(absent.unwrap_err().code(), Code::MissingInput);
            } else {
                assert_eq!(absent.unwrap().target(), "https://api.example/list");
            }
            let empty = send_query(&doc, r#""""#);
            if flag == Some(true) {
                assert_eq!(empty.unwrap(), "https://api.example/list?q=");
            } else {
                assert_query_refused(&empty.unwrap_err(), QUERY);
            }
        }
    }
}

#[test]
fn the_effective_declaration_decides() {
    let declared = |flag| flagged(json!({"name":"q","in":"query","type":"string"}), flag);
    let allow = declared(Some(true));
    let plain = declared(None);
    let deny = declared(Some(false));
    let inherited = Some("/paths/~1list/parameters/0");
    for (path, operation, refused) in [
        (vec![allow.clone()], vec![plain.clone()], Some(QUERY)),
        (vec![plain.clone()], vec![allow.clone()], None),
        (vec![allow.clone()], vec![], None),
        (vec![plain.clone()], vec![], inherited),
        (vec![allow.clone()], vec![deny], Some(QUERY)),
    ] {
        let api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
            "paths":{"/list":{"parameters":path,"get":{"operationId":"list",
            "parameters":operation,"responses":{"204":{"description":"empty"}}}}}});
        let result = send_query(&document(&api, Limits::default()), r#""""#);
        match refused {
            Some(pointer) => assert_query_refused(&result.unwrap_err(), pointer),
            None => assert_eq!(result.unwrap(), "https://api.example/list?q="),
        }
    }
    // A referenced declaration supplies its own flag.
    for (flag, refused) in [(Some(true), false), (None, true)] {
        let mut api = query_api(json!({"$ref":"#/parameters/Q"}));
        api["parameters"] = json!({"Q": declared(flag)});
        let result = send_query(&document(&api, Limits::default()), r#""""#);
        if refused {
            assert_query_refused(&result.unwrap_err(), "/parameters/Q");
        } else {
            assert_eq!(result.unwrap(), "https://api.example/list?q=");
        }
    }
}

#[test]
fn a_malformed_flag_refuses_only_an_empty_query_value() {
    let parameter = json!({"name":"q","in":"query","type":"string","allowEmptyValue":"true"});
    let doc = document(&query_api(parameter), Limits::default());
    let error = send_query(&doc, r#""""#).unwrap_err();
    assert_eq!(error.code(), Code::InvalidDeclaration);
    assert_eq!(
        error.location().unwrap().pointer,
        format!("{QUERY}/allowEmptyValue")
    );
    assert_eq!(
        send_query(&doc, r#""x""#).unwrap(),
        "https://api.example/list?q=x"
    );
}

#[test]
fn path_and_header_parameters_ignore_the_flag() {
    let outcome = |flag| {
        let id = json!({"name":"id","in":"path","required":true,"type":"string"});
        let tag = json!({"name":"X-Tag","in":"header","type":"string"});
        let parameters = [flagged(id, flag), flagged(tag, flag)];
        let api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
            "paths":{"/items/{id}":{"get":{"operationId":"item","parameters":parameters,
            "responses":{"204":{"description":"empty"}}}}}});
        let doc = document(&api, Limits::default());
        let request = doc
            .operation_id("item")
            .unwrap()
            .request()
            .parameter(ParameterLocation::Path, "id", &"")
            .parameter(ParameterLocation::Header, "X-Tag", &"");
        match request.prepare() {
            Ok(prepared) => {
                let values = prepared.headers().iter().map(|h| h.value().to_vec());
                Ok((prepared.target().to_owned(), values.collect::<Vec<_>>()))
            }
            Err(error) => Err(error.code()),
        }
    };
    for flag in [Some(false), Some(true)] {
        assert_eq!(outcome(flag), outcome(None));
    }
}

#[test]
fn openapi_3_query_parameters_are_unchanged() {
    for version in [
        "3.0.0", "3.0.1", "3.0.2", "3.0.3", "3.0.4", "3.1.0", "3.1.1", "3.1.2", "3.2.0", "3.2.1",
    ] {
        for flag in FLAGS {
            let parameter = flagged(
                json!({"name":"q","in":"query","schema":{"type":"string"}}),
                flag,
            );
            let api = json!({"openapi":version,"servers":[{"url":"https://api.example"}],
                "paths":{"/list":{"get":{"operationId":"list","parameters":[parameter],
                "responses":{"204":{"description":"empty"}}}}}});
            let doc = document(&api, Limits::default());
            let result = send_query(&doc, r#""""#);
            assert_eq!(
                result.unwrap(),
                "https://api.example/list?q=",
                "{version} {flag:?}"
            );
        }
    }
}

#[test]
fn an_empty_form_field_needs_explicit_permission_on_every_route() {
    for media in [URLENCODED, MULTIPART] {
        for flag in FLAGS {
            let field = flagged(json!({"name":"f","in":"formData","type":"string"}), flag);
            let doc = document(&form_api(json!([field]), media), Limits::default());
            let operation = doc.operation_id("send").unwrap();
            let reused = FormField::exact("f", exact_value(r#""""#));
            let part = FormField::part("f", Part::value(exact_value(r#""""#)));
            // Zero octets are an empty value for a field that is not a file.
            let bytes = FormField::part("f", Part::bytes(b""));
            for result in [
                send_form(&doc, vec![text("")]),
                send_form(&doc, vec![reused.clone()]),
                send_form(&doc, vec![reused.clone()]),
                send_form(&doc, vec![part]),
                send_form(&doc, vec![bytes]),
                wire(operation.request().form(&json!({"f": ""})).prepare()),
            ] {
                if flag == Some(true) {
                    let body = result.unwrap();
                    if media == URLENCODED {
                        assert_eq!(body, "f=");
                    } else {
                        assert!(body.contains(EMPTY_PART), "{body}");
                    }
                } else {
                    assert_field_refused(&result.unwrap_err(), FIELD);
                }
            }
            // Blank, falsy and nonempty bytes payloads are sent as supplied.
            let number = FormField::value("f", &0, Limits::default()).unwrap();
            let boolean = FormField::value("f", &false, Limits::default()).unwrap();
            for (field, encoded, part) in [
                (text(" "), "f=+", " "),
                (boolean, "f=false", "false"),
                (number, "f=0", "0"),
                (FormField::part("f", Part::bytes(b"x")), "f=x", "x"),
            ] {
                let body = send_form(&doc, vec![field]).unwrap();
                if media == URLENCODED {
                    assert_eq!(body, encoded);
                } else {
                    assert!(body.contains(&format!("text/plain\r\n\r\n{part}\r\n")));
                }
            }
            if media == URLENCODED {
                // Omission and null send no field, and permission adds none.
                assert_eq!(send_form(&doc, vec![]).unwrap(), "");
                let null = FormField::exact("f", exact_value("null"));
                assert_eq!(send_form(&doc, vec![null]).unwrap(), "");
            }
        }
    }
}

#[test]
fn each_emitted_form_field_is_checked() {
    for media in [URLENCODED, MULTIPART] {
        for format in ["csv", "pipes", "multi"] {
            for flag in FLAGS {
                let field = json!({"name":"f","in":"formData","type":"array",
                    "items":{"type":"string"},"collectionFormat":format});
                let api = form_api(json!([flagged(field, flag)]), media);
                let doc = document(&api, Limits::default());
                let allowed = flag == Some(true);
                let send = |raw| send_form(&doc, vec![FormField::exact("f", exact_value(raw))]);
                let count = |body: &str| {
                    if media == URLENCODED {
                        body.matches("f=").count()
                    } else {
                        body.matches("name=\"f\"").count()
                    }
                };
                // One empty item joins to one empty field.
                let single = send(r#"[""]"#);
                if allowed {
                    let body = single.unwrap();
                    assert_eq!(count(&body), 1);
                    assert!(media == MULTIPART || body == "f=", "{body}");
                } else {
                    assert_field_refused(&single.unwrap_err(), FIELD);
                }
                // A real separator makes a joined field nonempty. Multi sends the
                // empty item as its own field.
                let pair = send(r#"["","x"]"#);
                if format == "multi" && !allowed {
                    assert_field_refused(&pair.unwrap_err(), FIELD);
                } else {
                    let body = pair.unwrap();
                    assert_eq!(count(&body), if format == "multi" { 2 } else { 1 });
                    assert!(body.ends_with('x') || body.contains("x\r\n--"));
                }
                if media == URLENCODED {
                    assert_eq!(send("[]").unwrap(), "");
                }
            }
        }
    }
}

#[test]
fn form_permission_changes_neither_omission_nor_requirement() {
    let other = json!({"name":"other","in":"formData","type":"string"});
    for required in [false, true] {
        for flag in FLAGS {
            let field = json!({"name":"f","in":"formData","type":"string","required":required});
            let api = form_api(json!([flagged(field, flag), other.clone()]), URLENCODED);
            let doc = document(&api, Limits::default());
            let x = FormField::value("other", "x", Limits::default()).unwrap();
            let omitted = send_form(&doc, vec![x]);
            if required {
                assert_eq!(omitted.unwrap_err().code(), Code::MissingInput);
            } else {
                assert_eq!(omitted.unwrap(), "other=x");
            }
            let empty = send_form(&doc, vec![text("")]);
            if flag == Some(true) {
                assert_eq!(empty.unwrap(), "f=");
            } else {
                assert_field_refused(&empty.unwrap_err(), FIELD);
            }
        }
    }
    // An operation declaration replaces the path declaration of the same field.
    let declared = |flag| flagged(json!({"name":"f","in":"formData","type":"string"}), flag);
    for (path, operation, allowed) in [
        (declared(Some(true)), declared(None), false),
        (declared(None), declared(Some(true)), true),
    ] {
        let mut api = form_api(json!([operation]), URLENCODED);
        api["paths"]["/send"]["parameters"] = json!([path]);
        let result = send_form(&document(&api, Limits::default()), vec![text("")]);
        if allowed {
            assert_eq!(result.unwrap(), "f=");
        } else {
            assert_field_refused(&result.unwrap_err(), FIELD);
        }
    }
}

#[test]
fn files_raw_bodies_and_body_parameters_are_not_inspected() {
    for flag in FLAGS {
        let file = flagged(json!({"name":"file","in":"formData","type":"file"}), flag);
        let doc = document(
            &form_api(json!([file.clone()]), MULTIPART),
            Limits::default(),
        );
        let field = FormField::part("file", Part::bytes(b"").filename("empty.bin"));
        let body = send_form(&doc, vec![field]).unwrap();
        assert!(body.contains(
            "filename=\"empty.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n"
        ));
        // An empty string is still no file, even with permission.
        let string = FormField::value("file", "", Limits::default()).unwrap();
        assert_field_refused(&send_form(&doc, vec![string]).unwrap_err(), FIELD);
        // A URL-encoded body still carries no file content, with or without the flag.
        let doc = document(&form_api(json!([file]), URLENCODED), Limits::default());
        let field = FormField::part("file", Part::bytes(b""));
        let error = send_form(&doc, vec![field]).unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedMedia, "{error:?}");
        // Raw form bytes are sent unchanged.
        let field = flagged(json!({"name":"f","in":"formData","type":"string"}), flag);
        let doc = document(&form_api(json!([field]), URLENCODED), Limits::default());
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .raw_body(b"f=".as_slice());
        assert_eq!(wire(request.prepare()).unwrap(), "f=");
        // A body parameter is neither a query nor a formData parameter.
        let payload = json!({"name":"payload","in":"body","schema":{"type":"string"}});
        let api = form_api(json!([flagged(payload, flag)]), "application/json");
        let doc = document(&api, Limits::default());
        let request = doc.operation_id("send").unwrap().request();
        let prepared = request.json_exact(&exact_value(r#""""#)).prepare();
        assert_eq!(wire(prepared).unwrap(), r#""""#);
    }
}

#[test]
fn permission_keeps_cancellation_and_limits() {
    let parameter = json!({"name":"q","in":"query","type":"array","items":{"type":"string"},
        "collectionFormat":"multi","allowEmptyValue":true});
    let expected = "https://api.example/list?q=&q=&q=&q=";
    for maximum in [expected.len(), expected.len() - 1] {
        let limits = Limits {
            target_bytes: maximum,
            ..Limits::default()
        };
        let doc = document(&query_api(parameter.clone()), limits);
        let result = send_query(&doc, r#"["","","",""]"#);
        if maximum == expected.len() {
            assert_eq!(result.unwrap(), expected);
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
    let field = json!({"name":"f","in":"formData","type":"array","items":{"type":"string"},
        "collectionFormat":"multi","allowEmptyValue":true});
    for maximum in [8, 7] {
        let limits = Limits {
            body_bytes: maximum,
            ..Limits::default()
        };
        let doc = document(&form_api(json!([field.clone()]), URLENCODED), limits);
        let items = FormField::exact("f", exact_value(r#"["","",""]"#));
        let result = send_form(&doc, vec![items]);
        if maximum == 8 {
            assert_eq!(result.unwrap(), "f=&f=&f=");
        } else {
            assert!(matches!(
                result.unwrap_err().reason(),
                Some(DiagnosticReason::Limit {
                    kind: LimitKind::BodyBytes,
                    ..
                })
            ));
        }
    }
    let cancel = Cancellation::default();
    cancel.cancel();
    let parameter = json!({"name":"q","in":"query","type":"string"});
    let doc = document(&query_api(parameter), Limits::default());
    let empty = exact_value(r#""""#);
    let request = doc
        .operation_id("list")
        .unwrap()
        .request()
        .cancellation(cancel)
        .parameter_exact(ParameterLocation::Query, "q", &empty);
    assert_eq!(request.prepare().unwrap_err().code(), Code::Cancelled);
}
