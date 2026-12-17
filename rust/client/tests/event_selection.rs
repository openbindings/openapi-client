use dynamic_openapi_client::{
    Cancellation, Document, Limits, Operation,
    diagnostics::{Code, DiagnosticReason, LimitKind},
    graph::{DocumentBuilder, GraphLimits, ResourceInput},
};
use serde_json::{Value, json};
use std::sync::Arc;

const EVENT: &str = "text/event-stream";

fn operation(responses: Value, components: Value) -> Operation {
    let api = json!({"openapi":"3.2.0","paths":{"/":{"get":{"responses":responses}}},"components":components});
    Document::parse(
        api.to_string(),
        Some("https://example.invalid/root"),
        Limits::default(),
    )
    .unwrap()
    .operations()
    .next()
    .unwrap()
}

fn content(media: Value) -> Value {
    json!({"content":{(EVENT):media}})
}

fn stream(op: &Operation) {
    let field = op.accept(Some(EVENT), &[]).unwrap().unwrap();
    assert_eq!(field.value(), EVENT.as_bytes());
    let prepared = op.request().header(field).prepare().unwrap();
    assert!(
        prepared
            .headers()
            .iter()
            .any(|h| h.name() == "Accept" && h.value() == EVENT.as_bytes())
    );
}

#[test]
fn explicit_selection_does_not_depend_on_optional_schema_annotations_or_spelling() {
    for media in [
        json!({}),
        json!({"schema":{"type":"array"}}),
        json!({"itemSchema":true}),
        json!({"schema":false,"itemSchema":{}}),
        json!({"schema":{"type":"array","minItems":2},"itemSchema":{"type":"string"}}),
    ] {
        for representation in [
            media.clone(),
            json!({"$ref":"#/components/mediaTypes/Entry"}),
        ] {
            let op = operation(
                json!({"200":content(representation)}),
                json!({"mediaTypes":{
                "Entry":{"$ref":"#/components/mediaTypes/Target"},"Target":media}}),
            );
            assert!(op.accept(None, &[]).unwrap().is_none());
            stream(&op);
            assert!(op.accept(None, &[]).unwrap().is_none());
            assert!(
                !op.request()
                    .prepare()
                    .unwrap()
                    .headers()
                    .iter()
                    .any(|h| h.name() == "Accept")
            );
            assert!(op.accept(Some("text/event-stream; q=1"), &[]).is_err());
        }
    }
}

#[test]
fn malformed_media_and_unresolved_refs_cannot_establish_new_selection() {
    let target = json!({"$ref":"#/components/mediaTypes/T"});
    for media in [
        json!(42),
        json!({"$ref":false}),
        json!({"$ref":"bad uri!"}),
        json!({"$ref":"#/components/mediaTypes/Unknown"}),
        json!({"schema":null}),
        json!({"itemSchema":[]}),
        json!({"schema":{},"itemSchema":"no"}),
    ] {
        for entry in [media.clone(), target.clone()] {
            let op = operation(
                json!({"200":content(entry)}),
                json!({"mediaTypes":{"T":media}}),
            );
            assert!(op.accept(Some(EVENT), &[]).is_err(), "{media}");
        }
    }
    let op = operation(
        json!({"200":content(target.clone())}),
        json!({"mediaTypes":{"T":target}}),
    );
    assert_eq!(
        op.accept(Some(EVENT), &[]).unwrap_err().code(),
        Code::ReferenceCycle
    );
}

fn split(add_target: bool, limits: Limits) -> Operation {
    let mut graph = DocumentBuilder::new(limits, GraphLimits::default());
    let mut add = |name: &str, value: Value| {
        let bytes = Arc::<[u8]>::from(value.to_string().into_bytes());
        graph
            .add(ResourceInput::at(&format!("https://example.invalid/{name}"), bytes).unwrap())
            .unwrap()
    };
    let root = add(
        "root",
        json!({"openapi":"3.2.1","paths":{"/":{"get":{"responses":{
        "200":{"$ref":"responses/index#/components/responses/Ok"}}}}}}),
    );
    add(
        "responses/index",
        json!({"openapi":"3.2.1","components":{"responses":{"Ok":{"content":{
            (EVENT):{"$ref":"../media/catalog#/components/mediaTypes/Stream"},
            "application/xml":{"$ref":"missing#/unused"}
        }}}}}),
    );
    add(
        "media/catalog",
        json!({"openapi":"3.2.1","components":{"mediaTypes":{
        "Stream":{"$ref":"entries#/components/mediaTypes/Events"}}}}),
    );
    if add_target {
        add(
            "media/entries",
            json!({"openapi":"3.2.1","components":{"mediaTypes":{
            "Events":{"schema":{"type":"array"},"itemSchema":{"type":"string"}}}}}),
        );
    }
    let doc = graph.build(root).unwrap();
    doc.operations().next().unwrap()
}

#[test]
fn split_response_and_two_media_hops_use_each_owners_base() {
    let op = split(true, Limits::default());
    assert!(op.describe().is_err()); // The unrelated XML target is absent.
    stream(&op);
    assert_eq!(
        op.accept(None, &[]).unwrap().unwrap().value(),
        b"application/xml"
    );
    let missing = split(false, Limits::default());
    let error = missing.accept(Some(EVENT), &[]).unwrap_err();
    assert_eq!(error.code(), Code::ResourceUnavailable);
    assert!(error.resource_need().is_some());
    assert_eq!(
        error.location().unwrap().pointer,
        "/components/mediaTypes/Stream/$ref"
    );
    let limited = split(
        true,
        Limits {
            reference_steps: 1,
            ..Limits::default()
        },
    );
    let error = limited.accept(Some(EVENT), &[]).unwrap_err();
    assert!(
        matches!(
            error.reason(),
            Some(DiagnosticReason::Limit {
                kind: LimitKind::ReferenceDepth,
                ..
            })
        ),
        "{error:?}"
    );
}

#[test]
fn status_and_parameter_precedence_limit_which_entries_are_resolved() {
    let missing = json!({"$ref":"#/components/mediaTypes/Unknown"});
    let op = operation(
        json!({"2XX":{"content":{
        (EVENT):missing,"Text/Event-Stream; Charset=UTF-8":{"itemSchema":{}}
    }},"default":content(missing.clone()),"404":{"content":{"text/plain":{}}}}),
        json!({}),
    );
    let selected = op
        .accept(Some("text/event-stream; charset=utf-8"), &[404])
        .unwrap()
        .unwrap();
    assert_eq!(
        selected.value(),
        b"text/event-stream; charset=utf-8, text/plain"
    );
    assert!(op.accept(Some(EVENT), &[]).is_err());
    let tied = operation(
        json!({"200":{"content":{(EVENT):{},"Text/Event-Stream":{}}}}),
        json!({}),
    );
    assert_eq!(
        tied.accept(Some(EVENT), &[]).unwrap_err().code(),
        Code::AmbiguousSelection
    );
    let mixed = operation(
        json!({"200":content(json!({})),"201":content(missing)}),
        json!({}),
    );
    assert!(mixed.accept(Some(EVENT), &[]).is_err());
    stream(&operation(json!({"default":content(json!({}))}), json!({})));
    for status in ["204", "205", "400"] {
        let op = operation(json!({(status):content(json!({}))}), json!({}));
        assert!(op.accept(Some(EVENT), &[]).is_err());
    }
}

#[test]
fn explicit_wildcard_behavior_and_preparation_cancellation_stay_independent() {
    let op = operation(json!({"200":{"content":{"text/*":{}}}}), json!({}));
    stream(&op);
    let token = Cancellation::default();
    token.cancel();
    assert_eq!(
        op.request()
            .cancellation(token)
            .prepare()
            .unwrap_err()
            .code(),
        Code::Cancelled
    );
    assert_eq!(op.accept(None, &[]).unwrap().unwrap().value(), b"text/*");
}

#[test]
fn repeated_chains_share_the_selection_work_limit() {
    let media = json!({"$ref":"#/components/mediaTypes/A"});
    let api = json!({"openapi":"3.2.1","paths":{"/":{"get":{"responses":{
        "200":content(media.clone()),"201":content(media)
    }}}},"components":{"mediaTypes":{
        "A":{"$ref":"#/components/mediaTypes/B"},"B":{"itemSchema":{}}
    }}});
    let op = Document::parse(
        api.to_string(),
        None,
        Limits {
            descriptor_work: 5,
            ..Limits::default()
        },
    )
    .unwrap()
    .operations()
    .next()
    .unwrap();
    assert!(op.accept(None, &[]).unwrap().is_none());
    let err = op.accept(Some(EVENT), &[]).unwrap_err();
    assert!(
        matches!(
            err.reason(),
            Some(DiagnosticReason::Limit {
                kind: LimitKind::DescriptorWork,
                ..
            })
        ),
        "{err:?}"
    );
}

#[test]
fn older_editions_and_preexisting_choices_do_not_need_stream_metadata() {
    for version in ["3.0.4", "3.1.2"] {
        let api = json!({"openapi":version,"paths":{"/":{"get":{"responses":{"200":{"description":"ok","content":{
            (EVENT):{},"application/json":{}
        }}}}}}});
        let op = Document::parse(
            api.to_string(),
            Some("https://example.invalid/"),
            Limits::default(),
        )
        .unwrap()
        .operations()
        .next()
        .unwrap();
        stream(&op);
        assert_eq!(
            op.accept(None, &[]).unwrap().unwrap().value(),
            b"application/json, text/event-stream"
        );
    }
    let missing = json!({"$ref":"#/components/mediaTypes/Unknown"});
    let op = operation(
        json!({"200":{"content":{(EVENT):missing,"application/json":{}}}}),
        json!({}),
    );
    assert_eq!(
        op.accept(Some("application/json"), &[])
            .unwrap()
            .unwrap()
            .value(),
        b"application/json"
    );
    assert_eq!(
        op.accept(None, &[]).unwrap().unwrap().value(),
        b"application/json"
    );
}
