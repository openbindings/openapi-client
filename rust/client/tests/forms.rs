#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{
    diagnostics::*, exact::*, form::*, inspect::*, source::*, transport::*,
};
use request_case::*;
use serde_json::json;
use std::{cell::Cell, sync::Arc};

fn document(
    version: &str,
    media: &str,
    properties: serde_json::Value,
    encoding: serde_json::Value,
    limits: Limits,
) -> Document {
    let spec = if version == "2.0" {
        let parameters: Vec<_> = properties
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, s)| {
                let mut p = s.clone();
                p["name"] = json!(name);
                p["in"] = json!("formData");
                p
            })
            .collect();
        json!({"swagger":version,"host":"api.example","schemes":["https"],"consumes":[media],"paths":{"/send":{"post":{"operationId":"send","parameters":parameters}}}})
    } else {
        json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{media:{"schema":{"type":"object","properties":properties},"encoding":encoding}}}}}}})
    };
    Document::parse(
        spec.to_string(),
        Some("https://api.example/api.json"),
        limits,
    )
    .unwrap()
}
fn content_type(request: &PreparedRequest) -> &str {
    std::str::from_utf8(
        request
            .headers()
            .iter()
            .find(|h| h.name().eq_ignore_ascii_case("content-type"))
            .unwrap()
            .value(),
    )
    .unwrap()
}
#[test]
fn one_consumer_preserves_authored_editions_and_form_utf8_exact_values() {
    for version in [
        "2.0", "3.0.0", "3.0.1", "3.0.2", "3.0.3", "3.0.4", "3.1.0", "3.1.1", "3.1.2", "3.2.0",
        "3.2.1",
    ] {
        let doc = document(
            version,
            "application/x-www-form-urlencoded",
            json!({"message":{"type":"string"},"count":{"type":"integer"}}),
            json!({}),
            Limits::default(),
        );
        let number = Value::parse(b"9007199254740993", Limits::default()).unwrap();
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([
                FormField::value("message", &"caf\u{e9} +&=/%", Limits::default()).unwrap(),
                FormField::exact("count", number.clone()),
            ])
            .prepare()
            .unwrap();
        assert_eq!(doc.version().as_deref(), Some(version));
        assert_eq!(request.body_kind(), "form");
        assert_eq!(
            request.body().map(AsRef::as_ref).unwrap(),
            b"message=caf%C3%A9+%2B%26%3D%2F%25&count=9007199254740993"
        );
        assert_eq!(content_type(&request), "application/x-www-form-urlencoded");
    }
}
#[test]
fn borrowed_shared_files_and_exact_metadata_use_owned_prepared_bytes() {
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        let file_schema = if version == "2.0" {
            json!({"type":"file"})
        } else if version.starts_with("3.0") {
            json!({"type":"string","format":"binary"})
        } else {
            json!({})
        };
        let doc = document(
            version,
            "multipart/form-data",
            json!({"file":file_schema,"label":{"type":"string"}}),
            json!({}),
            Limits::default(),
        );
        let owner: Arc<[u8]> = Arc::from(b"a\0b\xff".as_slice());
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([
                FormField::value("label", &"na\u{ef}ve", Limits::default()).unwrap(),
                FormField::part(
                    "file",
                    Part::bytes(owner.clone()).filename("r\u{e9}sum\u{e9}\\\".bin"),
                ),
            ])
            .prepare()
            .unwrap();
        drop(owner);
        drop(doc);
        let body = request.body().map(AsRef::as_ref).unwrap();
        assert!(body.windows(4).any(|v| v == b"a\0b\xff"));
        let text = String::from_utf8_lossy(body);
        assert!(text.contains("name=\"label\"\r\nContent-Type: text/plain\r\n\r\nna\u{ef}ve"));
        assert!(text.contains("filename=\"r\u{e9}sum\u{e9}\\\".bin\""));
        assert!(text.contains("Content-Type: application/octet-stream"));
        let boundary = content_type(&request).split("boundary=").nth(1).unwrap();
        assert!(body.ends_with(format!("--{boundary}--\r\n").as_bytes()));
    }
}
#[test]
fn a_filename_is_sent_as_given_and_needs_its_own_escaping() {
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"file":{}}),
        json!({}),
        Limits::default(),
    );
    let send = |filename: &str| {
        doc.operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::part(
                "file",
                Part::bytes(b"x").filename(filename),
            )])
            .prepare()
    };
    for filename in [
        "usage.csv",
        "",
        r#"a\"b.csv"#,
        r"a\\b.csv",
        "50%22.csv",
        "\u{e9}.csv",
    ] {
        let request = send(filename).unwrap();
        let body = String::from_utf8_lossy(request.body().unwrap()).into_owned();
        let line = format!("name=\"file\"; filename=\"{filename}\"\r\n");
        assert!(body.contains(&line), "{filename}: {body}");
    }
    for filename in [
        r#"a"b"#, r"a\b", r"a\", r#"a\\"b"#, "a\rb", "a\nb", "a\u{7f}b",
    ] {
        let error = send(filename).unwrap_err();
        assert_eq!(error.code(), Code::InvalidHeader, "{filename}");
        assert!(
            matches!(
                error.reason(),
                Some(DiagnosticReason::Form(FormReason::InvalidMetadata))
            ),
            "{filename}: {error:?}"
        );
    }
}
#[test]
fn multipart_requires_a_part_even_when_the_body_is_required() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        for required in [false, true] {
            let spec = json!({
                "openapi": version,
                "servers": [{"url": "https://api.example"}],
                "paths": {"/send": {"post": {
                    "requestBody": {"required": required, "content": {
                        "multipart/form-data": {"schema": {"type": "object", "properties": {
                            "label": {"type": "string"},
                            "tags": {"type": "array", "items": {"type": "string"}}
                        }}}
                    }},
                    "responses": {"200": {"description": "ok"}}
                }}}
            });
            let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
            let operation = doc.operation("/send", Method::Post).unwrap();

            for prepared in [
                operation.request().form(&json!({})).prepare(),
                operation.request().form(&json!({"tags": []})).prepare(),
                operation.request().form_fields([]).prepare(),
                operation
                    .request()
                    .form_fields([FormField::parts("tags", &[])])
                    .prepare(),
            ] {
                let error = prepared.unwrap_err();
                assert_eq!(error.code(), Code::UnsupportedValue);
                assert_eq!(
                    error.reason(),
                    Some(&DiagnosticReason::Form(FormReason::EmptyMultipart))
                );
                assert_eq!(error.context(), Some(&DiagnosticContext::Body));
                assert!(
                    error
                        .to_string()
                        .contains("multipart/form-data body has no parts")
                );
            }

            let absent = operation.request().prepare();
            if required {
                assert_eq!(absent.unwrap_err().code(), Code::MissingBody);
            } else {
                assert!(absent.unwrap().body().is_none());
            }
            let with_part = operation
                .request()
                .form(&json!({"label": "", "tags": []}))
                .prepare()
                .unwrap();
            let body = std::str::from_utf8(with_part.body().unwrap()).unwrap();
            assert_eq!(body.matches("Content-Disposition: form-data").count(), 1);
            assert!(body.contains("name=\"label\"\r\n"));
        }
    }
}
#[test]
fn multipart_part_media_matches_a_suffix_range() {
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"metadata":{"type":"object"}}),
        json!({"metadata":{"contentType":"application/json, application/*+json"}}),
        Limits::default(),
    );
    let operation = doc.operation_id("send").unwrap();
    let field = operation
        .describe_form_field("multipart/form-data", "metadata")
        .unwrap();
    assert_eq!(
        field.representation.unwrap().media_types,
        ["application/json", "application/*+json"]
    );
    let request = operation
        .request()
        .form_fields([FormField::part(
            "metadata",
            Part::bytes(br#"{"event":"created"}"#.as_slice())
                .media_type("application/vnd.example+json"),
        )])
        .prepare()
        .unwrap();
    let body = std::str::from_utf8(request.body().unwrap()).unwrap();
    assert!(
        body.contains("Content-Type: application/vnd.example+json\r\n\r\n{\"event\":\"created\"}")
    );
}
#[test]
fn arrays_and_media_style_precedence_follow_minor_profiles() {
    let values = [TestValue::String("a"), TestValue::String("b")];
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let doc = document(
            version,
            "multipart/form-data",
            json!({"values":{"type":"array","items":{"type":"string"}}}),
            json!({"values":{"explode":false,"contentType":"application/json"}}),
            Limits::default(),
        );
        let req = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value(
                "values",
                &TestValue::Array(&values),
                Limits::default(),
            )
            .unwrap()])
            .prepare()
            .unwrap();
        let body = std::str::from_utf8(req.body().map(AsRef::as_ref).unwrap()).unwrap();
        if version == "3.0.4" {
            assert_eq!(body.matches("name=\"values\"").count(), 2);
            assert!(body.contains("Content-Type: application/json\r\n\r\n\"a\""));
        } else if version == "3.1.2" {
            assert_eq!(body.matches("name=\"values\"").count(), 1);
            assert!(body.contains("name=\"values\"\r\n\r\na,b\r\n"));
        } else {
            assert_eq!(body.matches("name=\"values\"").count(), 2);
            assert!(body.contains("name=\"values\"\r\n\r\na\r\n"));
        }
    }
}
#[test]
fn strict_header_rules_do_not_drop_supplied_values_or_optional_declarations() {
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"x":{"type":"string"}}),
        json!({"x":{"headers":{"X-Optional":{"schema":{"type":"string"}}}}}),
        Limits::default(),
    );
    let op = doc.operation_id("send").unwrap();
    assert!(
        op.request()
            .form_fields([FormField::value("x", &"ok", Limits::default()).unwrap()])
            .prepare()
            .is_ok()
    );
    // Rejected caller-header routes are compile-fail examples on Part.
    // The scalar and array cases in owned_carriers.rs cover a required header.
}
#[test]
fn explicit_json_cannot_erase_unknown_coding_but_keeps_partial_inventory() {
    let spec = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{"multipart/form-data":{"schema":{"allOf":[{"$ref":"external.json"}],"required":["ignored"],"properties":{"metadata":{"$ref":"other.json"}}},"encoding":{"metadata":{"contentType":"application/json"}}}}}}}}});
    let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    assert!(matches!(
        doc.operation_id("send")
            .unwrap()
            .describe()
            .unwrap()
            .request_body
            .unwrap()
            .media[0]
            .fields,
        BodyFields::Partial { .. }
    ));
    let exact = Value::parse(
        br#"{"large":9007199254740993,"exp":1e+09}"#,
        Limits::default(),
    )
    .unwrap();
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::exact("metadata", exact.clone())])
        .prepare()
        .unwrap_err();
    assert_eq!(error.code(), Code::MissingReference);
    assert_eq!(
        error.location().unwrap().pointer,
        "/paths/~1/post/requestBody/content/multipart~1form-data/schema/allOf/0/$ref"
    );
    assert!(error.context().is_some());
}
#[test]
fn field_iterator_stops_at_first_refusal_and_does_not_convert_later_data() {
    let doc = document(
        "3.1.2",
        "application/x-www-form-urlencoded",
        json!({"x":{"type":"string"}}),
        json!({}),
        Limits {
            form_metadata_bytes: 2,
            ..Limits::default()
        },
    );
    let visits = Cell::new(0);
    let fields = (0..100).map(|i| {
        visits.set(visits.get() + 1);
        FormField::value(format!("x{i}"), &"v", Limits::default()).unwrap()
    });
    let err = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields(fields)
        .prepare()
        .unwrap_err();
    assert_eq!(visits.get(), 2);
    assert_eq!(limit_kind(&err), LimitKind::FormMetadataBytes);
}
#[test]
fn emitted_metadata_and_complete_wire_are_independently_bounded() {
    let base = |limits| {
        document(
            "3.1.2",
            "application/x-www-form-urlencoded",
            json!({"x":{"type":"string"}}),
            json!({}),
            limits,
        )
    };
    let doc = base(Limits {
        body_bytes: 4,
        ..Limits::default()
    });
    let err = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("x", &"+", Limits::default()).unwrap()])
        .prepare()
        .unwrap_err();
    assert_eq!(limit_kind(&err), LimitKind::BodyBytes);
    let doc = base(Limits {
        form_metadata_bytes: 10,
        ..Limits::default()
    });
    let err = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
        .prepare()
        .unwrap_err();
    assert_eq!(limit_kind(&err), LimitKind::FormMetadataBytes);
    let doc = base(Limits {
        form_work: 0,
        ..Limits::default()
    });
    let err = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
        .prepare()
        .unwrap_err();
    assert_eq!(limit_kind(&err), LimitKind::FormWork);
    let doc = base(Limits::default());
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        doc.operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
            .cancellation(cancel.clone())
            .prepare()
            .unwrap_err()
            .code(),
        Code::Cancelled
    );
}

fn limit_kind(d: &Diagnostic) -> LimitKind {
    match d.reason().unwrap() {
        DiagnosticReason::Limit { kind, .. } => *kind,
        other => panic!("expected limit: {other:?}"),
    }
}

#[test]
fn media_fields_remain_representation_specific_and_schema_required_is_a_hint() {
    let spec = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{
        "application/x-www-form-urlencoded":{"schema":{"type":"object","properties":{"plain":{"type":"string"}},"required":["plain"]}},
        "multipart/form-data":{"schema":{"type":"object","properties":{"binary":{} }},"encoding":{"binary":{"contentType":"application/octet-stream"}}}
    }}}}}});
    let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let op = doc.operation_id("send").unwrap();
    let body = op.describe().unwrap().request_body.unwrap();
    for media in &body.media {
        let BodyFields::Declared { fields, .. } = &media.fields else {
            panic!("declared")
        };
        if media.media_type.starts_with("application/") {
            assert_eq!(fields[0].name, "plain");
            assert_eq!(fields[0].requirement, FieldRequirement::SchemaRequired);
        } else {
            assert_eq!(fields[0].name, "binary");
            assert_eq!(
                fields[0]
                    .encoding
                    .as_ref()
                    .unwrap()
                    .get("contentType")
                    .unwrap()
                    .as_str(),
                Some("application/octet-stream")
            );
        }
    }
    assert_eq!(
        op.request().form_fields([]).prepare().unwrap_err().code(),
        Code::AmbiguousSelection
    );
    let req = op
        .request()
        .media("application/x-www-form-urlencoded")
        .form_fields([])
        .prepare()
        .unwrap();
    assert_eq!(req.body().map(AsRef::as_ref), Some(b"".as_slice()));
}
#[test]
fn multipart_coding_conflict_keeps_original_yaml_source_and_safe_context() {
    let text = "openapi: 3.1.2\nservers:\n  - url: https://api.example\npaths:\n  /:\n    post:\n      operationId: send\n      requestBody:\n        content:\n          multipart/form-data:\n            schema:\n              type: object\n              properties:\n                message: {type: string, contentEncoding: base64}\n            encoding:\n              message:\n                headers:\n                  Content-Transfer-Encoding:\n                    schema: {enum: [x-private]}\n";
    let doc = Document::parse(text, None, Limits::default()).unwrap();
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("message", &"secret-message", Limits::default()).unwrap()])
        .prepare()
        .unwrap_err();
    let d = &error;
    assert_eq!(
        d.reason(),
        Some(&DiagnosticReason::Form(FormReason::UnsupportedCoding))
    );
    assert!(d.location().unwrap().pointer.ends_with("/encoding/message"));
    assert_eq!(d.source_context().unwrap().origin, SourceOrigin::Authored);
    let location = d.location().unwrap();
    assert!(doc.source()[location.start..location.end].contains("enum: [x-private]"));
    assert!(matches!(
        d.context(),
        Some(DiagnosticContext::FormField {
            index: 0,
            item: None,
            ..
        })
    ));
    assert!(!format!("{error:?}").contains("secret-message"));
    assert!(!format!("{error}").contains("x-private"));
}
#[test]
fn form_preparation_still_requires_scoped_credentials_and_refuses_fixed_boundaries() {
    let mut spec = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"components":{"securitySchemes":{"auth":{"type":"http","scheme":"bearer"}}},"security":[{"auth":[]}],"paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{"multipart/form-data":{"schema":{"type":"object","properties":{"x":{"type":"string"}}}}}}}}}});
    let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let op = doc.operation_id("send").unwrap();
    assert!(
        op.request()
            .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
            .prepare()
            .is_err()
    );
    let credential = Credential::bearer("not-logged", vec!["https://api.example".into()]);
    assert!(
        op.request()
            .credential("auth", credential)
            .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
            .prepare()
            .is_ok()
    );
    spec["security"] = json!([]);
    let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("x", &"v", Limits::default()).unwrap()])
        .media("multipart/form-data; boundary=caller")
        .prepare()
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Form(FormReason::FramingConflict))
    );
}
#[test]
fn admission_precedes_expensive_name_comparisons_and_counts_supplied_parts() {
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"x":{"type":"string"}}),
        json!({}),
        Limits {
            form_metadata_bytes: 8,
            ..Limits::default()
        },
    );
    let long = "x".repeat(5000);
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([
            FormField::value("x", &"v", Limits::default()).unwrap(),
            FormField::value(long.as_str(), &"v", Limits::default()).unwrap(),
        ])
        .prepare()
        .unwrap_err();
    assert_eq!(limit_kind(&error), LimitKind::FormMetadataBytes);
    assert!(error.context_omitted_for_limit());
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"x":{"type":"array","items":{"type":"string"}}}),
        json!({}),
        Limits {
            form_work: 2,
            ..Limits::default()
        },
    );
    let parts = [
        Part::value(Value::from_serializable(&"a", Limits::default()).unwrap()),
        Part::value(Value::from_serializable(&"b", Limits::default()).unwrap()),
    ];
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::parts("x", &parts)])
        .prepare()
        .unwrap_err();
    assert_eq!(limit_kind(&error), LimitKind::FormWork);
}

#[test]
fn swagger_implicit_form_media_preserves_fields_and_requires_a_choice() {
    for yaml in [false, true] {
        for declaration in [
            "absent",
            "root-empty",
            "operation-empty",
            "operation-overrides-root",
        ] {
            let mut value = json!({"swagger":"2.0","host":"api.example","schemes":["https"],"paths":{"/send":{"post":{"operationId":"send","parameters":[{"in":"formData","name":"message","type":"string","required":true}]}}}});
            match declaration {
                "root-empty" => value["consumes"] = json!([]),
                "operation-empty" => value["paths"]["/send"]["post"]["consumes"] = json!([]),
                "operation-overrides-root" => {
                    value["consumes"] = json!(["application/json"]);
                    value["paths"]["/send"]["post"]["consumes"] = json!([]);
                }
                _ => (),
            }
            let source = format!("{}{}", if yaml { "---\n" } else { "" }, value);
            let doc = Document::parse(source, None, Limits::default()).unwrap();
            let op = doc.operation_id("send").unwrap();
            let body = op.describe().unwrap().request_body.unwrap();
            assert!(!body.media_unrestricted);
            assert_eq!(body.media.len(), 2);
            for representation in &body.media {
                let BodyFields::Declared { fields, .. } = &representation.fields else {
                    panic!("known form fields")
                };
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].name, "message");
                assert_eq!(fields[0].requirement, FieldRequirement::ProtocolRequired);
                assert_eq!(
                    representation.authored.source_context(),
                    doc.root().source_context()
                );
            }
            assert_eq!(
                op.request()
                    .form_fields([FormField::value("message", &"a b", Limits::default()).unwrap()])
                    .prepare()
                    .unwrap_err()
                    .code(),
                Code::AmbiguousSelection
            );
            let json_body = Value::parse(br#"{"message":"a b"}"#, Limits::default()).unwrap();
            assert_eq!(
                op.request()
                    .json_exact(&json_body.clone())
                    .prepare()
                    .unwrap_err()
                    .code(),
                Code::UnsupportedMedia
            );
            for media in ["application/x-www-form-urlencoded", "multipart/form-data"] {
                let request = op
                    .request()
                    .media(media)
                    .form_fields([FormField::value("message", &"a b", Limits::default()).unwrap()])
                    .prepare()
                    .unwrap();
                if media.starts_with("application/") {
                    assert_eq!(
                        request.body().map(AsRef::as_ref),
                        Some(b"message=a+b".as_slice())
                    );
                } else {
                    assert!(
                        String::from_utf8_lossy(request.body().map(AsRef::as_ref).unwrap())
                            .contains(
                                "name=\"message\"\r\nContent-Type: text/plain\r\n\r\na b\r\n"
                            )
                    );
                }
                let error = op
                    .request()
                    .media(media)
                    .form_fields(std::iter::empty::<FormField<'static>>())
                    .prepare()
                    .unwrap_err();
                assert_eq!(error.code(), Code::MissingInput);
            }
        }
    }
}

#[test]
fn swagger_form_parameters_cannot_be_sent_as_json_even_when_consumes_is_invalid() {
    let doc = document(
        "2.0",
        "application/json",
        json!({"message":{"type":"string"}}),
        json!({}),
        Limits::default(),
    );
    let op = doc.operation_id("send").unwrap();
    let payload = Value::parse(br#"{"message":"hi"}"#, Limits::default()).unwrap();
    assert_eq!(
        op.request()
            .json_exact(&payload.clone())
            .prepare()
            .unwrap_err()
            .code(),
        Code::UnsupportedMedia
    );
    assert_eq!(
        op.request()
            .media("application/json")
            .raw_body(b"{}".as_slice())
            .prepare()
            .unwrap_err()
            .code(),
        Code::UnsupportedMedia
    );
}

fn multipart_body(doc: &Document, fields: Vec<FormField<'_>>) -> String {
    let request = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields(fields)
        .prepare()
        .unwrap();
    let boundary = content_type(&request)
        .split_once("boundary=")
        .unwrap()
        .1
        .to_owned();
    let body = std::str::from_utf8(request.body().map(AsRef::as_ref).unwrap()).unwrap();
    body.replace(&boundary, "B")
}

#[test]
fn a_multipart_part_serialized_by_style_carries_no_content_type() {
    for version in ["3.1.2", "3.2.1"] {
        let doc = document(
            version,
            "multipart/form-data",
            json!({
                "styled":{"type":"string"},
                "ignored":{"type":"object"},
                "plain":{"type":"string"}
            }),
            json!({
                "styled":{"style":"form"},
                "ignored":{"explode":true,"contentType":"application/json"}
            }),
            Limits::default(),
        );
        let object = [("k", TestValue::String("v"))];
        let body = multipart_body(
            &doc,
            vec![
                FormField::value("styled", "a b", Limits::default()).unwrap(),
                FormField::value("ignored", &TestValue::Object(&object), Limits::default())
                    .unwrap(),
                FormField::value("plain", "c", Limits::default()).unwrap(),
            ],
        );
        assert_eq!(
            body,
            "--B\r\nContent-Disposition: form-data; name=\"styled\"\r\n\r\na b\r\n\
             --B\r\nContent-Disposition: form-data; name=\"k\"\r\n\r\nv\r\n\
             --B\r\nContent-Disposition: form-data; name=\"plain\"\r\n\
             Content-Type: text/plain\r\n\r\nc\r\n--B--\r\n",
            "{version}"
        );
    }
}

#[test]
fn a_file_cannot_take_a_multipart_style() {
    // A style serializes values; OAS gives a file no style serialization, so a
    // part with bytes and a filename cannot be a styled member.
    for version in ["3.1.2", "3.2.1"] {
        for encoding in [
            json!({"style":"form"}),
            json!({"explode":true}),
            json!({"allowReserved":true}),
        ] {
            let doc = document(
                version,
                "multipart/form-data",
                json!({"styled":{"type":"string"}}),
                json!({ "styled": encoding }),
                Limits::default(),
            );
            let file = || Part::bytes(b"a b").filename("a.txt");
            for field in [
                FormField::part("styled", file()),
                FormField::parts("styled", &[file()]),
            ] {
                let error = doc
                    .operation_id("send")
                    .unwrap()
                    .request()
                    .form_fields([field])
                    .prepare()
                    .unwrap_err();
                assert_eq!(error.code(), Code::InvalidSelection, "{version} {encoding}");
                assert_eq!(
                    error.reason(),
                    Some(&DiagnosticReason::Form(FormReason::ValueShape)),
                    "{version} {encoding}"
                );
            }
            // Bytes without a filename are the styled member's text.
            assert_eq!(
                multipart_body(&doc, vec![FormField::part("styled", Part::bytes(b"a b"))]),
                "--B\r\nContent-Disposition: form-data; name=\"styled\"\r\n\r\na b\r\n--B--\r\n",
                "{version} {encoding}"
            );
        }
    }
}

#[test]
fn a_null_alternative_does_not_block_a_members_default_media() {
    let fields = || {
        let object = [("k", TestValue::String("v"))];
        vec![
            FormField::value("text", "a b", Limits::default()).unwrap(),
            FormField::value("count", &7, Limits::default()).unwrap(),
            FormField::value("object", &TestValue::Object(&object), Limits::default()).unwrap(),
        ]
    };
    for (version, properties) in [
        (
            "3.1.2",
            json!({
                "text":{"type":["string","null"]},
                "count":{"type":["null","integer"]},
                "object":{"type":["object","null"]}
            }),
        ),
        (
            "3.2.1",
            json!({
                "text":{"type":["null","string"]},
                "count":{"type":["integer","null"]},
                "object":{"type":["null","object"]}
            }),
        ),
        (
            "3.0.4",
            json!({
                "text":{"type":"string","nullable":true},
                "count":{"type":"integer","nullable":true},
                "object":{"type":"object","nullable":true}
            }),
        ),
    ] {
        let doc = document(
            version,
            "multipart/form-data",
            properties.clone(),
            json!({}),
            Limits::default(),
        );
        assert_eq!(
            multipart_body(&doc, fields()),
            "--B\r\nContent-Disposition: form-data; name=\"text\"\r\n\
             Content-Type: text/plain\r\n\r\na b\r\n\
             --B\r\nContent-Disposition: form-data; name=\"count\"\r\n\
             Content-Type: text/plain\r\n\r\n7\r\n\
             --B\r\nContent-Disposition: form-data; name=\"object\"\r\n\
             Content-Type: application/json\r\n\r\n{\"k\":\"v\"}\r\n--B--\r\n",
            "{version}"
        );
        let doc = document(
            version,
            "application/x-www-form-urlencoded",
            properties,
            json!({}),
            Limits::default(),
        );
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields(fields())
            .prepare()
            .unwrap();
        assert_eq!(
            request.body().map(AsRef::as_ref).unwrap(),
            b"text=a+b&count=7&object=%7B%22k%22%3A%22v%22%7D",
            "{version}"
        );
        let description = doc
            .operation_id("send")
            .unwrap()
            .describe_form_field("multipart/form-data", "text");
        if let Ok(description) = description {
            assert_eq!(
                description.representation.unwrap().media_types,
                ["text/plain"]
            );
        }
    }
    // A member that can only be null has no row in the default table.
    for ty in [json!("null"), json!(["null"])] {
        let doc = document(
            "3.1.2",
            "multipart/form-data",
            json!({"p":{"type":ty}}),
            json!({}),
            Limits::default(),
        );
        let error = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value("p", "a", Limits::default()).unwrap()])
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedSchema);
    }
    // A null form member emits no part.
    let doc = document(
        "3.1.2",
        "multipart/form-data",
        json!({"p":{"type":["string","null"]}}),
        json!({}),
        Limits::default(),
    );
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("p", &TestValue::Null, Limits::default()).unwrap()])
        .prepare()
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Form(FormReason::EmptyMultipart))
    );
}

#[test]
fn a_members_value_decides_its_media_when_no_declared_type_does() {
    // OAS bases a part's default contentType on the property's type (3.0.4
    // Encoding Object, 3.1.2 §4.8.15.1.1). With no property schema, no type, or
    // types that disagree, the supplied value's JSON type is the only evidence.
    let object = [("k", TestValue::String("v"))];
    let nested = [TestValue::String("y")];
    let items = [
        TestValue::String("x"),
        TestValue::Object(&object),
        TestValue::Null,
        TestValue::Array(&nested),
    ];
    let fields = |file: bool| {
        let mut fields = vec![
            FormField::value("o", &TestValue::Object(&object), Limits::default()).unwrap(),
            FormField::value("s", "a b", Limits::default()).unwrap(),
            FormField::value("n", &7, Limits::default()).unwrap(),
            FormField::value("t", &true, Limits::default()).unwrap(),
            FormField::value("a", &TestValue::Array(&items), Limits::default()).unwrap(),
            FormField::value("z", &TestValue::Null, Limits::default()).unwrap(),
        ];
        if file {
            fields.push(FormField::part("f", Part::bytes(b"\x00a")));
        }
        fields
    };
    for (version, schema) in [
        ("3.0.4", None),
        ("3.0.4", Some(json!({}))),
        ("3.0.4", Some(json!({"description":"any"}))),
        ("3.1.2", None),
        ("3.1.2", Some(json!({"type":["string","object"]}))),
        ("3.1.2", Some(json!({"type":["object","null","integer"]}))),
        ("3.2.1", Some(json!({"type":["boolean","object"]}))),
    ] {
        let properties = schema.map_or(
            json!({}),
            |s| json!({"o":s,"s":s,"n":s,"t":s,"a":s,"z":s,"f":s}),
        );
        let doc = document(
            version,
            "multipart/form-data",
            properties.clone(),
            json!({}),
            Limits::default(),
        );
        // An array is one part per item, and a null is no part at all. Bytes
        // have no JSON type and take application/octet-stream.
        assert_eq!(
            multipart_body(&doc, fields(true)),
            "--B\r\nContent-Disposition: form-data; name=\"o\"\r\n\
             Content-Type: application/json\r\n\r\n{\"k\":\"v\"}\r\n\
             --B\r\nContent-Disposition: form-data; name=\"s\"\r\n\
             Content-Type: text/plain\r\n\r\na b\r\n\
             --B\r\nContent-Disposition: form-data; name=\"n\"\r\n\
             Content-Type: text/plain\r\n\r\n7\r\n\
             --B\r\nContent-Disposition: form-data; name=\"t\"\r\n\
             Content-Type: text/plain\r\n\r\ntrue\r\n\
             --B\r\nContent-Disposition: form-data; name=\"a\"\r\n\
             Content-Type: text/plain\r\n\r\nx\r\n\
             --B\r\nContent-Disposition: form-data; name=\"a\"\r\n\
             Content-Type: application/json\r\n\r\n{\"k\":\"v\"}\r\n\
             --B\r\nContent-Disposition: form-data; name=\"a\"\r\n\
             Content-Type: application/json\r\n\r\n[\"y\"]\r\n\
             --B\r\nContent-Disposition: form-data; name=\"f\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n\u{0}a\r\n--B--\r\n",
            "{version} {properties}"
        );
        // Static inspection has no value, so it names no default media.
        let description = doc
            .operation_id("send")
            .unwrap()
            .describe_form_field("multipart/form-data", "o")
            .unwrap();
        assert!(
            description.representation.unwrap().media_types.is_empty(),
            "{version} {properties}"
        );
        let doc = document(
            version,
            "application/x-www-form-urlencoded",
            properties.clone(),
            json!({}),
            Limits::default(),
        );
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields(fields(false))
            .prepare()
            .unwrap();
        assert_eq!(
            request.body().map(AsRef::as_ref).unwrap(),
            b"o=%7B%22k%22%3A%22v%22%7D&s=a+b&n=7&t=true&a=x&a=%7B%22k%22%3A%22v%22%7D&a=%5B%22y%22%5D",
            "{version} {properties}"
        );
        // A declared contentType still decides.
        let doc = document(
            version,
            "multipart/form-data",
            properties.clone(),
            json!({"s":{"contentType":"application/json"}}),
            Limits::default(),
        );
        assert_eq!(
            multipart_body(
                &doc,
                vec![FormField::value("s", "a b", Limits::default()).unwrap()]
            ),
            "--B\r\nContent-Disposition: form-data; name=\"s\"\r\n\
             Content-Type: application/json\r\n\r\n\"a b\"\r\n--B--\r\n",
            "{version} {properties}"
        );
    }
}

fn composed_form(schema: serde_json::Value, media: &str, edition: &str) -> Document {
    let spec = json!({"openapi":edition,"servers":[{"url":"https://api.example"}],
        "components":{"schemas":{"Root":schema}},
        "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{media:{"schema":{"$ref":"#/components/schemas/Root"}}}}}}}});
    Document::parse(spec.to_string(), None, Limits::default()).unwrap()
}

#[test]
fn composed_forms_use_all_contributing_declarations() {
    let doc = composed_form(
        json!({"properties":{"file":{"type":"string"}},
        "allOf":[{"allOf":[{"properties":{"file":{"format":"binary"}}}]},
                 {"$ref":"#/components/schemas/Root"}]}),
        "multipart/form-data",
        "3.0.4",
    );
    let bytes = multipart_body(&doc, vec![FormField::part("file", Part::bytes(b"abc"))]);
    assert!(bytes.contains("Content-Type: application/octet-stream\r\n\r\nabc"));
    for operator in ["anyOf", "oneOf"] {
        let doc = composed_form(
            json!({operator:[
                {"properties":{"p":{"type":"array","items":{"type":"object"}}}},
                {"properties":{"p":{"type":"array","items":{"type":"object"}}}},
                {"properties":{"other":{"contentEncoding":"base64"}}}
            ]}),
            "application/x-www-form-urlencoded",
            "3.1.2",
        );
        let value = Value::parse(r#"[{"x":42}]"#, Limits::default()).unwrap();
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::exact("p", value)])
            .prepare()
            .unwrap();
        assert_eq!(request.body().unwrap().as_ref(), b"p=%7B%22x%22%3A42%7D");
    }
}

#[test]
fn composed_forms_disclose_conflicts_and_use_the_whole_body_to_select() {
    for operator in ["oneOf", "anyOf"] {
        let doc = composed_form(
            json!({operator:[
                {"required":["plain"],"properties":{"p":{"type":"string"}}},
                {"required":["file"],"properties":{"p":{"type":"string","format":"binary"}}}
            ]}),
            "multipart/form-data",
            "3.0.4",
        );
        let p = || FormField::part("p", Part::bytes(b"data"));
        let flag = |n| FormField::value(n, &true, Limits::default()).unwrap();
        let wire = multipart_body(&doc, vec![p(), flag("file")]);
        assert!(wire.contains("Content-Type: application/octet-stream\r\n\r\ndata"));
        let wire = multipart_body(&doc, vec![p(), flag("plain")]);
        assert!(wire.contains("Content-Type: text/plain\r\n\r\ndata"));
        for fields in [vec![p()], vec![p(), flag("plain"), flag("file")]] {
            let error = doc
                .operation_id("send")
                .unwrap()
                .request()
                .form_fields(fields)
                .prepare()
                .unwrap_err();
            let message = error.display_with_location().to_string();
            for expected in [
                format!("{operator}/0"),
                format!("{operator}/1"),
                "application/octet-stream".into(),
                "text/plain".into(),
                r#"form field 0 "p""#.into(),
                "supply a body that satisfies one of the listed branches".into(),
            ] {
                assert!(message.contains(&expected), "{message}");
            }
            assert!(!message.contains("select one explicitly"), "{message}");
        }
        let wire = multipart_body(&doc, vec![flag("unrelated")]);
        assert!(wire.contains("\r\ntrue\r\n"));
    }
}

#[test]
fn composed_forms_compare_codings_item_types_and_edition_media() {
    let text = json!({"properties":{"mode":{"type":"array","items":{"type":"integer"}},"data":{"type":"string","contentMediaType":"image/png"}}});
    let coded = json!({"properties":{"mode":{"type":"array","items":{"type":"string"}},"data":{"type":"string","contentEncoding":"base64"}}});
    for edition in ["3.1.2", "3.2.1"] {
        let doc = composed_form(
            json!({"anyOf":[text,coded]}),
            "multipart/form-data",
            edition,
        );
        let fields = |items: &str| {
            vec![
                FormField::exact("mode", Value::parse(items, Limits::default()).unwrap()),
                FormField::value("data", "original", Limits::default()).unwrap(),
            ]
        };
        assert!(
            multipart_body(&doc, fields("[1e2]"))
                .contains("Content-Type: text/plain\r\n\r\noriginal")
        );
        let op = doc.operation_id("send").unwrap();
        let request = op
            .request()
            .form_fields(fields(r#"["a"]"#))
            .prepare()
            .unwrap();
        assert!(
            std::str::from_utf8(request.body().unwrap())
                .unwrap()
                .contains("Content-Transfer-Encoding: base64\r\n\r\noriginal\r\n")
        );
        let error = op
            .request()
            .form_fields(fields("[0.25]"))
            .prepare()
            .unwrap_err();
        assert!(error.display_with_location().to_string().contains("base64"));
    }
}

#[test]
fn only_openapi_30_ignores_a_missing_required_read_only_member_for_requests() {
    for edition in ["3.0.4", "3.1.2", "3.2.1"] {
        let doc = composed_form(
            json!({"properties":{"idDefinition":{"type":"integer","readOnly":true}},"oneOf":[
                {"allOf":[
                    {"required":["id","kind"],"properties":{"kind":{"enum":["text"]}}},
                    {"properties":{"id":{"$ref":"#/components/schemas/Root/properties/idDefinition"},
                                   "note":{"type":"string"}}}
                ]},
                {"properties":{"kind":{"enum":["file"]},"note":{"type":"object"}}}
            ]}),
            "multipart/form-data",
            edition,
        );
        let fields = vec![
            FormField::value("kind", "text", Limits::default()).unwrap(),
            FormField::part("note", Part::bytes(b"hi")),
        ];
        if edition == "3.0.4" {
            let wire = multipart_body(&doc, fields);
            assert!(wire.contains("name=\"note\"\r\nContent-Type: text/plain\r\n\r\nhi"));
        } else {
            let error = doc
                .operation_id("send")
                .unwrap()
                .request()
                .form_fields(fields)
                .prepare()
                .unwrap_err();
            assert!(matches!(
                error.reason(),
                Some(DiagnosticReason::FormBranchConflict { .. })
            ));
        }
    }
}

#[test]
fn bytes_keep_their_wire_meaning_in_composed_forms() {
    let first = json!({"properties":{"meta":{"type":"object"},"p":{"type":"string"}}});
    let other = json!({"required":["file"],
        "properties":{"meta":{"type":"string"},"p":{"type":"string","format":"binary"}}});
    let fields = || {
        vec![
            FormField::part("meta", Part::bytes(br#"{"a":1}"#)),
            FormField::part("p", Part::bytes(b"hi")),
        ]
    };
    let media = "multipart/form-data";
    let flat = composed_form(first.clone(), media, "3.0.4");
    let composed = composed_form(json!({"oneOf":[first,other]}), media, "3.0.4");
    let wire = multipart_body(&flat, fields());
    assert!(wire.contains("Content-Type: application/json\r\n\r\n{\"a\":1}"));
    assert_eq!(multipart_body(&composed, fields()), wire);

    let doc = composed_form(
        json!({"anyOf":[
            first,
            {"properties":{"meta":{"allOf":[false]},"p":{"type":"object"}}}
        ]}),
        media,
        "3.1.2",
    );
    assert_eq!(multipart_body(&doc, fields()), wire);
}

#[test]
fn only_satisfied_form_combinations_decide_and_appear_in_conflicts() {
    let doc = composed_form(
        json!({"allOf":[
            {"oneOf":[
                {"required":["plain"],"properties":{"p":{"type":"string"}}},
                {"required":["file"],"properties":{"p":{"type":"string","format":"binary"}}}
            ]},
            {"anyOf":[{"required":["x"]},{"required":["y"]},{"required":["z"]}]}
        ]}),
        "multipart/form-data",
        "3.0.4",
    );
    let fields = |names: &[&'static str]| {
        let mut fields = vec![FormField::part("p", Part::bytes(b"hi"))];
        fields.extend(
            names
                .iter()
                .map(|name| FormField::value(*name, &true, Limits::default()).unwrap()),
        );
        fields
    };
    let wire = multipart_body(&doc, fields(&["plain", "x", "y"]));
    assert!(wire.contains("Content-Type: text/plain\r\n\r\nhi"));

    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields(fields(&["plain", "file", "x", "y"]))
        .prepare()
        .unwrap_err();
    let Some(DiagnosticReason::FormBranchConflict { branches }) = error.reason() else {
        panic!("{error}");
    };
    assert_eq!(branches.len(), 4);
    assert!(branches.iter().all(|branch| branch.sources.len() == 2));
    let message = error.display_with_location().to_string();
    for evidence in [
        "oneOf/0",
        "oneOf/1",
        "anyOf/0",
        "anyOf/1",
        "text/plain",
        "application/octet-stream",
    ] {
        assert!(message.contains(evidence), "{message}");
    }
    assert!(!message.contains("anyOf/2"), "{message}");
}

#[test]
fn flat_and_composed_forms_use_the_same_null_and_empty_collection_rules() {
    for (member, raw, expected) in [
        (json!({}), "null", "other=data"),
        (json!({"type":"array"}), "[]", "other=data"),
        (
            json!({"type":"array"}),
            r#"["keep",null]"#,
            "other=data&p=keep",
        ),
        (
            json!({"type":"array","items":{"type":["object","null"]}}),
            "[null]",
            "other=data",
        ),
    ] {
        for schema in [
            json!({"properties":{"p":member}}),
            json!({"properties":{"p":{"allOf":[member]}}}),
            json!({"allOf":[{"properties":{"p":member}}]}),
        ] {
            let doc = composed_form(schema.clone(), "application/x-www-form-urlencoded", "3.1.2");
            let request = doc
                .operation_id("send")
                .unwrap()
                .request()
                .form_fields([
                    FormField::value("other", "data", Limits::default()).unwrap(),
                    FormField::exact("p", Value::parse(raw, Limits::default()).unwrap()),
                ])
                .prepare()
                .unwrap_or_else(|error| panic!("{schema}: {error}"));
            assert_eq!(
                request.body().unwrap().as_ref(),
                expected.as_bytes(),
                "{schema}"
            );
        }
    }
}

#[test]
fn empty_form_collections_do_not_need_a_branch_to_choose_item_coding() {
    let doc = composed_form(
        json!({"anyOf":[
            {"properties":{"p":{"type":"array","items":{"type":"string"}}}},
            {"properties":{"p":{"type":"array","items":{"type":"string","contentEncoding":"base64"}}}}
        ]}),
        "application/x-www-form-urlencoded",
        "3.1.2",
    );
    for field in [
        FormField::exact("p", Value::parse("[]", Limits::default()).unwrap()),
        FormField::parts("p", &[]),
    ] {
        let request = doc
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([
                FormField::value("other", "data", Limits::default()).unwrap(),
                field,
            ])
            .prepare()
            .unwrap();
        assert_eq!(request.body().unwrap().as_ref(), b"other=data");
    }
}

#[test]
fn unrelated_alternatives_do_not_multiply_form_choices() {
    let mut branches = vec![json!({"oneOf":[
        {"required":["url"],"properties":{"p":{"type":"string"}}},
        {"required":["upload"],"properties":{"p":{"type":"string","format":"binary"}}}
    ]})];
    for i in 0..25 {
        branches
            .push(json!({"anyOf":[{},{"properties":{format!("unused{i}"):{"type":"string"}}}]}));
    }
    let doc = composed_form(json!({"allOf":branches}), "multipart/form-data", "3.0.4");
    let body = multipart_body(
        &doc,
        vec![
            FormField::part("p", Part::bytes(b"abc")),
            FormField::value("upload", &true, Limits::default()).unwrap(),
        ],
    );
    assert!(body.contains("Content-Type: application/octet-stream\r\n\r\nabc"));
}

#[test]
fn named_properties_only_read_applicable_dynamic_declarations() {
    let doc = composed_form(
        json!({
            "properties":{"fixed":{"type":"object"}},
            "patternProperties":{"^dynamic":{"type":"object"}},
            "additionalProperties":{"type":"string","contentEncoding":"base64"}
        }),
        "multipart/form-data",
        "3.2.1",
    );
    // The same JSON string becomes JSON text for the exact and pattern entries,
    // and decoded octets for the additional schema.
    let fields = ["fixed", "dynamic1", "other"].map(|name| {
        FormField::value(name, &"YWJj", Limits::default())
            .unwrap()
            .named_properties()
    });
    let body = multipart_body(&doc, fields.into());
    for name in ["fixed", "dynamic1"] {
        assert!(
            body.contains(&format!(
                "name=\"{name}\"\r\nContent-Type: application/json\r\n\r\n\"YWJj\""
            )),
            "{body}"
        );
    }
    assert!(body.contains(
        "name=\"other\"; filename=\"blob\"\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\n\r\nYWJj"
    ), "{body}");
}

#[test]
fn property_patterns_stay_within_the_work_of_one_form() {
    let prepare_all = |patterns: Vec<String>, names: &[String]| {
        let entries = patterns
            .into_iter()
            .map(|pattern| (pattern, json!({"type":"string"})));
        let schema = json!({"patternProperties":serde_json::Map::from_iter(entries)});
        let doc = composed_form(schema, "application/x-www-form-urlencoded", "3.2.1");
        let fields = names.iter().map(|name| {
            let field = FormField::value(name, &"x", Limits::default()).unwrap();
            field.named_properties()
        });
        let request = doc.operation_id("send").unwrap().request();
        request.form_fields(fields).prepare()
    };
    let prepare = |patterns| prepare_all(patterns, &["name".to_owned()]);
    let simple = (0..10).map(|i| format!("^custom_.*{i}$")).collect();
    let names: Vec<_> = (0..1000)
        .map(|i| format!("custom_reference_{i:03}"))
        .collect();
    prepare_all(simple, &names).unwrap();
    let wide = |most: usize| format!(r"^[\p{{L}}\p{{N}}_.-]{{1,{most}}}$");
    // The step limit of a backtracking engine does not stop the second of these.
    for pattern in [wide(255), r"^(((\b){1000}){1000}){1000}a".to_owned()] {
        assert_eq!(
            prepare(vec![pattern]).unwrap().body().unwrap().as_ref(),
            b"name=x"
        );
    }
    let error = prepare((200..232).map(wide).collect()).unwrap_err();
    assert!(
        matches!(
            error.reason(),
            Some(DiagnosticReason::Limit {
                kind: LimitKind::SchemaFactWork,
                maximum: 500_000,
                ..
            })
        ),
        "{error:?}"
    );
    // A lookaround and a backreference take more than linear time.
    for (pattern, code) in [
        ("^(?!x-)", Code::UnsupportedSchema),
        (r"^(a)\1", Code::UnsupportedSchema),
        ("[", Code::InvalidDeclaration),
    ] {
        let error = prepare(vec![pattern.to_owned()]).unwrap_err();
        assert_eq!(error.code(), code, "{pattern}");
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Form(FormReason::PropertyPattern))
        );
    }
}

#[test]
fn form_pair_visitor_agrees_with_the_prepared_body() {
    let schema = json!({"page":{"type":"object","properties":{"sort":{"type":"array","items":{"type":"string"}}}}});
    let encoding = json!({"page":{"style":"form","explode":true}});
    let doc = document(
        "3.1.2",
        "application/x-www-form-urlencoded",
        schema,
        encoding.clone(),
        Limits::default(),
    );
    let value = Value::parse(r#"{"sort":["a","b"]}"#, Limits::default()).unwrap();
    let field = FormField::exact("page", value.clone())
        .array_format(dynamic_openapi_client::ArrayFormat::Brackets);
    let request = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([field])
        .prepare()
        .unwrap();
    assert_eq!(
        request.body().unwrap().as_ref(),
        b"sort%5B%5D=a&sort%5B%5D=b"
    );
    let mut pairs = Vec::new();
    let mut current = String::new();
    dynamic_openapi_client::visit_form_pairs(
        "page",
        &value,
        &Value::from_serializable(&encoding["page"], Limits::default()).unwrap(),
        false,
        Some(dynamic_openapi_client::ArrayFormat::Brackets),
        4096,
        |ev| {
            use dynamic_openapi_client::PairEvent;
            match ev {
                PairEvent::Start(n, k) => {
                    current.push_str(n);
                    if let Some(k) = k {
                        current.push('[');
                        current.push_str(k);
                        current.push(']');
                    }
                    current.push('=');
                }
                PairEvent::Text(v, _) | PairEvent::Delimiter(v) => current.push_str(v),
                PairEvent::End => pairs.push(std::mem::take(&mut current)),
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(pairs, ["sort[]=a", "sort[]=b"]);
}

#[test]
fn an_exploded_item_that_changes_the_pair_name_identifies_the_item_shape() {
    let doc = document(
        "3.2.1",
        "application/x-www-form-urlencoded",
        json!({"p":{"type":"array","items":{"type":"object","properties":{"k":{"type":"string"}}}}}),
        json!({"p":{"style":"form"}}),
        Limits::default(),
    );
    let field = FormField::value("p", &json!([{"k":"v"}]), Limits::default()).unwrap();
    let error = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([field])
        .prepare()
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Form(FormReason::ItemPair))
    );
}

#[test]
fn named_nested_url_forms_repeat_with_outer_items_and_use_one_shared_budget() {
    let encode = |limit| {
        let limits = Limits {
            form_parts: limit,
            ..Limits::default()
        };
        let doc = document(
            "3.2.1",
            "multipart/form-data",
            json!({"entry":{"type":"array","items":{"type":"object","properties":{"q":{"type":"string"}}}}}),
            json!({"entry":{"contentType":"application/x-www-form-urlencoded","encoding":{"q":{"contentType":"text/plain"}}}}),
            limits,
        );
        doc.operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value(
                "entry",
                &json!([{"q":"a & b"},null,{"q":"c+d"}]),
                Limits::default(),
            )
            .unwrap()
            .named_properties()])
            .prepare()
    };
    let request = encode(4).unwrap();
    let wire = std::str::from_utf8(request.body().unwrap()).unwrap();
    assert_eq!(wire.matches("name=\"entry\"").count(), 2, "{wire}");
    assert!(wire.contains("\r\n\r\nq=a+%26+b\r\n"), "{wire}");
    assert!(wire.contains("\r\n\r\nq=c%2Bd\r\n"), "{wire}");
    assert!(!wire.contains("filename"));
    assert_eq!(limit_kind(&encode(3).unwrap_err()), LimitKind::FormParts);
}

/// The body of a form with one nested `multipart/mixed` part that holds `text` under `media`.
fn nested_text(media: &str, text: &str) -> Result<String, Code> {
    let doc = document(
        "3.2.1",
        "multipart/form-data",
        json!({"file":{"type":"array","items":{"type":"array","items":{"type":"string"}}}}),
        json!({"file":{"contentType":"multipart/mixed","itemEncoding":{"contentType":media}}}),
        Limits::default(),
    );
    let file = FormField::value("file", &json!([[text]]), Limits::default()).unwrap();
    let request = doc.operation_id("send").unwrap().request();
    let request = request.form_fields([file.named_properties()]).prepare();
    let request = request.map_err(|error| error.code())?;
    Ok(String::from_utf8(request.body().unwrap().to_vec()).unwrap())
}
/// Every byte of that body where the inner part is labelled `media`.
fn nested_text_bytes(media: &str, text: &str) -> String {
    format!(
        "--openapi-boundary-0000000000000000\r\n\
         Content-Disposition: form-data; name=\"file\"\r\n\
         Content-Type: multipart/mixed; boundary=openapi-inner-0000000000000000\r\n\r\n\
         --openapi-inner-0000000000000000\r\n\
         Content-Type: {media}\r\n\r\n\
         {text}\r\n\
         --openapi-inner-0000000000000000--\r\n\r\n\
         --openapi-boundary-0000000000000000--\r\n"
    )
}

#[test]
fn nested_text_that_its_label_already_describes_keeps_that_label() {
    for (media, text) in [
        ("text/plain", "cafe"),
        ("text/plain; charset=utf-8", "cafe"),
        ("text/plain; charset=utf-8", "caf\u{e9}"),
        ("text/plain; charset=UTF-8", "caf\u{e9}"),
    ] {
        assert_eq!(
            nested_text(media, text).unwrap(),
            nested_text_bytes(media, text),
            "{media} {text}"
        );
    }
    // Another charset that the description names is neither replaced nor written.
    for text in ["cafe", "caf\u{e9}"] {
        assert_eq!(
            nested_text("text/plain; charset=iso-8859-1", text),
            Err(Code::UnsupportedMedia),
            "{text}"
        );
    }
}

#[test]
fn a_part_declared_us_ascii_sends_us_ascii_text_as_declared() {
    let ascii = "text/plain; charset=us-ascii";
    assert_eq!(
        nested_text(ascii, "cafe").unwrap(),
        nested_text_bytes(ascii, "cafe")
    );
    assert_eq!(nested_text(ascii, "caf\u{e9}"), Err(Code::UnsupportedValue));
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let send = |media: &str, part: Part<'static>| {
            let doc = document(
                version,
                "multipart/form-data",
                json!({"a":{"type":"string"}}),
                json!({}),
                Limits::default(),
            );
            let part = FormField::part("a", part.media_type(media.to_owned()));
            let request = doc.operation_id("send").unwrap().request();
            let request = request.form_fields([part]).prepare();
            let request = request.map_err(|error| (error.code(), error.reason().cloned()))?;
            Ok(String::from_utf8(request.body().unwrap().to_vec()).unwrap())
        };
        let text =
            |text: &str| Part::value(Value::from_serializable(&text, Limits::default()).unwrap());
        assert_eq!(
            send(ascii, text("cafe")).unwrap(),
            "--openapi-boundary-0000000000000000\r\n\
                 Content-Disposition: form-data; name=\"a\"\r\n\
                 Content-Type: text/plain; charset=us-ascii\r\n\r\ncafe\r\n\
                 --openapi-boundary-0000000000000000--\r\n",
            "{version}"
        );
        let refused = Err((
            Code::UnsupportedValue,
            Some(DiagnosticReason::Form(FormReason::UnsupportedCoding)),
        ));
        assert_eq!(send(ascii, text("caf\u{e9}")), refused, "{version}");
        for media in [
            "text/plain; charset=iso-8859-1",
            "application/json; charset=us-ascii",
        ] {
            assert!(send(media, text("cafe")).is_err(), "{version} {media}");
        }
    }
}

#[test]
fn nested_text_outside_us_ascii_names_its_charset() {
    // RFC 2046 §4.1.2 reads text/plain without a charset as US-ASCII.
    assert_eq!(
        nested_text("text/plain", "caf\u{e9}").unwrap(),
        nested_text_bytes("text/plain; charset=utf-8", "caf\u{e9}")
    );
}

#[test]
fn mixed_positions_charge_the_enclosing_parts_and_boundary_limits() {
    let prepare = |form_parts, boundary_attempts, text: &str| {
        let limits = Limits {
            form_parts,
            boundary_attempts,
            ..Limits::default()
        };
        let doc = document(
            "3.2.1",
            "multipart/form-data",
            json!({"file":{"type":"array","items":{"type":"array","prefixItems":[{"type":"string"}],"items":{"type":"integer"}}}}),
            json!({"file":{"contentType":"multipart/mixed","prefixEncoding":[{"contentType":"text/plain"}],"itemEncoding":{"contentType":"application/json"}}}),
            limits,
        );
        doc.operation_id("send")
            .unwrap()
            .request()
            .form_fields([
                FormField::value("file", &json!([[text, 1, 2]]), Limits::default())
                    .unwrap()
                    .named_properties(),
            ])
            .prepare()
    };
    let req = prepare(4, 1, "hello").unwrap();
    let body = std::str::from_utf8(req.body().unwrap()).unwrap();
    assert_eq!(body.matches("Content-Disposition:").count(), 1);
    assert_eq!(body.matches("Content-Type: application/json").count(), 2);
    assert_eq!(
        limit_kind(&prepare(3, 1, "hello").unwrap_err()),
        LimitKind::FormParts
    );
    for collision in [
        "openapi-inner-0000000000000000",
        "openapi-boundary-0000000000000000",
    ] {
        assert_eq!(
            limit_kind(&prepare(4, 1, collision).unwrap_err()),
            LimitKind::BoundaryAttempts
        );
    }
}

#[test]
fn nested_long_names_respect_the_emitted_metadata_budget() {
    let doc = document(
        "3.2.1",
        "multipart/form-data",
        json!({"inner":{"type":"object"}}),
        json!({"inner":{"contentType":"application/x-www-form-urlencoded","encoding":{}}}),
        Limits {
            form_metadata_bytes: 96,
            ..Limits::default()
        },
    );
    let mut input = json!({});
    for i in 0..100 {
        input[format!("{i:03}{}", "k".repeat(4093))] = json!("x");
    }
    let prepared = doc
        .operation_id("send")
        .unwrap()
        .request()
        .form_fields([FormField::value("inner", &input, Limits::default())
            .unwrap()
            .named_properties()])
        .prepare();
    let d = prepared.unwrap_err();

    assert_eq!(limit_kind(&d), LimitKind::FormMetadataBytes);
}
