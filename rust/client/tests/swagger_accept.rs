use dynamic_openapi_client::{
    Document, Limits, Operation,
    diagnostics::{Code, DiagnosticReason, LimitKind},
};
use serde_json::{Value, json};

fn operation(root: Value, method: &str, declaration: Value) -> Operation {
    let mut api = json!({"swagger":"2.0","host":"example.invalid","schemes":["https"],
        "paths":{"/test":{(method):declaration}}});
    api.as_object_mut()
        .unwrap()
        .extend(root.as_object().unwrap().clone());
    Document::parse(api.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap()
}
fn rendered(op: &Operation, media: Option<&str>, failures: &[u16]) -> String {
    let field = op.accept(media, failures).unwrap().unwrap();
    assert_eq!(field.name(), "Accept");
    String::from_utf8(field.value().to_vec()).unwrap()
}
fn assert_no_automatic_header(op: &Operation) {
    let request = op.request().prepare().unwrap();
    assert!(
        !request
            .headers()
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("accept"))
    );
}
#[test]
fn explicit_selection_uses_the_effective_list_without_changing_preparation() {
    let base = json!({"produces":["Application/JSON","text/*","application/json"]});
    let mut get = json!({"responses":{"200":{"description":"ok","schema":{}}}});
    let op = operation(base.clone(), "get", get.clone());
    assert_eq!(rendered(&op, None, &[]), "application/json, text/*");
    assert_eq!(rendered(&op, Some("text/csv"), &[]), "text/csv");
    let header = op.accept(Some("application/json"), &[]).unwrap().unwrap();
    let req = op.request().header(header).prepare().unwrap();
    let headers = req
        .headers()
        .iter()
        .filter(|h| h.name().eq_ignore_ascii_case("accept"))
        .collect::<Vec<_>>();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].value(), b"application/json");
    assert_no_automatic_header(&op);
    get["produces"] = json!(["text/plain;Charset=utf-8"]);
    let op = operation(base.clone(), "get", get.clone());
    assert_eq!(rendered(&op, None, &[]), "text/plain; charset=utf-8");
    assert_eq!(
        rendered(&op, Some("text/plain; charset=UTF-8"), &[]),
        "text/plain; charset=utf-8"
    );
    for s in [
        "text/plain; charset=other",
        "application/json",
        "text/*",
        "text/plain;q=0.5",
    ] {
        assert_eq!(
            op.accept(Some(s), &[]).unwrap_err().code(),
            Code::InvalidMedia
        );
    }
    get["produces"] = json!([]);
    let cleared = operation(base, "get", get.clone());
    get.as_object_mut().unwrap().remove("produces");
    for op in [cleared, operation(json!({}), "get", get)] {
        assert!(op.accept(None, &[]).unwrap().is_none());
        assert_eq!(
            op.accept(Some("application/json"), &[]).unwrap_err().code(),
            Code::InvalidMedia
        );
    }
}
#[test]
fn effective_errors_extend_the_header_only_for_responses_with_content() {
    let root = json!({"produces":["application/json","text/plain"],"responses":{"B":{"description":"ok","schema":{}}}});
    let get = json!({"responses":{"200":{"$ref":"#/responses/B"},"default":{"$ref":"#/responses/B"},"404":{"description":"gone"}}});
    let op = operation(root.clone(), "get", get);
    assert_eq!(
        rendered(
            &op,
            Some("text/plain"),
            &[100, 200, 204, 205, 304, 404, 404, 600]
        ),
        "text/plain"
    );
    assert_eq!(
        rendered(&op, Some("text/plain"), &[404, 500]),
        "application/json, text/plain"
    );
    let mut errors = json!({"responses":{"default":{"$ref":"#/responses/B"}}});
    assert_eq!(
        rendered(
            &operation(root.clone(), "get", errors.clone()),
            Some("text/plain"),
            &[]
        ),
        "text/plain"
    );
    for code in 200..300 {
        errors["responses"][code.to_string()] = json!({"description":"empty"});
    }
    let shadowed = operation(root, "get", errors);
    assert_eq!(
        rendered(&shadowed, None, &[]),
        "application/json, text/plain"
    );
    assert_eq!(
        shadowed
            .accept(Some("text/plain"), &[500])
            .unwrap_err()
            .code(),
        Code::InvalidMedia
    );
}
#[test]
fn no_body_or_foreign_content_does_not_establish_a_representation() {
    let root = json!({"produces":["*/*"]});
    let body = json!({"description":"ignored","schema":{}});
    for (method, responses) in [
        ("head", json!({"200":body})),
        ("get", json!({"101":body,"204":body,"205":body,"304":body})),
        (
            "get",
            json!({"200":{"description":"empty","content":{"text/plain":{}}},"2XX":body}),
        ),
    ] {
        let op = operation(root.clone(), method, json!({"responses":responses}));
        assert!(op.accept(None, &[]).unwrap().is_none());
        assert_eq!(
            op.accept(Some("text/plain"), &[]).unwrap_err().code(),
            Code::InvalidMedia
        );
    }
}
#[test]
fn malformed_lists_are_located_and_do_not_change_automatic_requests() {
    for (list, pointer, code) in [
        (json!("text/plain"), "/produces", Code::InvalidDeclaration),
        (
            json!(["text/plain", null]),
            "/produces/1",
            Code::InvalidDeclaration,
        ),
        (json!(["text/plain;q=0"]), "/produces/0", Code::InvalidMedia),
    ] {
        let op = operation(
            json!({"produces":list}),
            "get",
            json!({"responses":{"200":{"description":"ok","schema":{}}}}),
        );
        for media in [None, Some("text/plain")] {
            let error = op.accept(media, &[]).unwrap_err();
            assert_eq!(error.code(), code);
            assert_eq!(error.location().unwrap().pointer, pointer);
        }
        assert_no_automatic_header(&op);
    }
}
#[test]
fn an_entry_that_is_no_media_type_is_left_out() {
    let of = |list| {
        operation(
            json!({"produces": list}),
            "get",
            json!({"responses": {"200": {"description": "ok", "schema": {}}}}),
        )
    };
    let op = of(json!(["broken", "text/plain"]));
    assert_eq!(rendered(&op, None, &[]), "text/plain");
    assert_eq!(rendered(&op, Some("text/plain"), &[]), "text/plain");
    let none = of(json!(["broken"]));
    assert!(none.accept(None, &[]).unwrap().is_none());
    let error = none.accept(Some("text/plain"), &[]).unwrap_err();
    assert_eq!(error.code(), Code::InvalidMedia);
}
#[test]
fn canonical_expansion_and_caller_input_are_bounded() {
    let mut media = "text/plain".to_owned();
    for i in 0..256 {
        media.push_str(&format!(";k{i}=v"));
    }
    let source=json!({"swagger":"2.0","produces":[media],"paths":{"/":{"get":{"responses":{"200":{"description":"ok","schema":{}}}}}}}).to_string();
    let max = source.len();
    let doc = Document::parse(
        &source,
        None,
        Limits {
            document_bytes: max,
            ..Limits::default()
        },
    )
    .unwrap();
    let op = doc.operations().next().unwrap();
    for err in [
        op.accept(None, &[]).unwrap_err(),
        op.accept(Some(&"s".repeat(max + 1)), &[]).unwrap_err(),
        op.accept(Some("text/plain"), &vec![404; max]).unwrap_err(),
    ] {
        assert_eq!(err.code(), Code::Limit);
        assert!(
            matches!(err.reason(),Some(DiagnosticReason::Limit {kind:LimitKind::InputBytes,maximum,actual}) if *maximum==max && *actual>max)
        );
    }
    assert_eq!(rendered(&op, Some("text/plain"), &[]), "text/plain");
}
