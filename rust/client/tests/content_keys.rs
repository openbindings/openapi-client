#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::{
    Cancellation, Document, Limits, Operation,
    diagnostics::{Code, DiagnosticReason, LimitKind},
};
use serde_json::json;
use support::*;

#[test]
fn caller_supplies_type_for_single_malformed_key() {
    let op = operation(
        "/",
        json!({"requestBody":{"content":{"applicationjson":{}}}}),
    );
    assert!(op.request().json(&1).prepare().is_err());
    let req = op
        .request()
        .media("application/json")
        .json(&1)
        .prepare()
        .unwrap();
    assert_eq!(req.body().unwrap().as_ref(), b"1");
}

#[test]
fn sole_wildcard_elects_json() {
    let op = operation("/", json!({"requestBody":{"content":{"application/*":{}}}}));
    let req = op.request().json(&"x").prepare().unwrap();
    assert!(
        req.headers()
            .iter()
            .any(|h| h.name() == "Content-Type" && h.value() == b"application/json")
    );
}

#[test]
fn ignored_media_and_selected_failure_ranges_are_inspectable() {
    let op = operation(
        "/",
        json!({"requestBody":{"content":{"bad":42,"application/json":{}}},"responses":{
            "2XX":{"description":"Reply","content":{"application/*+json":{},"other":false}},
            "404":{"description":"Reply","content":{"TEXT/PLAIN":{}}},"4XX":{"description":"Reply","content":{"application/problem+json":{}}}
        }}),
    );
    let desc = op.describe().unwrap();
    assert_eq!(desc.request_body.unwrap().ignored_media[0].0, "bad");
    assert!(
        desc.responses
            .iter()
            .any(|r| r.ignored_media.iter().any(|(name, _)| name == "other"))
    );
    let h = op
        .accept(Some("application/vnd.data+json"), &[404])
        .unwrap()
        .unwrap();
    assert_eq!(h.value(), b"application/vnd.data+json, text/plain");
}

fn negotiation_operation(api: &serde_json::Value, limits: Limits) -> Operation {
    Document::parse(api.to_string(), None, limits)
        .unwrap()
        .operations()
        .next()
        .unwrap()
}

#[test]
fn negotiation_uses_resolved_response_keys_without_inspecting_media_references() {
    let mut api = json!({"openapi":"3.2.1","paths":{"/":{"get":{"responses":{
        "200":{"$ref":"#/components/responses/Two"}
    }}}},"components":{"responses":{"Two":{"content":{
        "application/json":{"$ref":"#/components/mediaTypes/Missing"},"text/plain":{}
    }}}}});
    let cancel = Cancellation::default();
    let op = negotiation_operation(&api, Limits::default());
    let full = op.describe().unwrap_err();
    let d = op.describe_for_negotiation(&cancel).unwrap();
    assert_eq!(d.responses[0].0, "200");
    assert_eq!(
        d.responses[0].1.target.location().pointer,
        "/components/responses/Two"
    );
    assert_eq!(
        op.accept(None, &[]).unwrap().unwrap().value(),
        b"application/json, text/plain"
    );
    assert_eq!(op.describe().unwrap_err().location(), full.location());
    cancel.cancel();
    assert_eq!(
        op.describe_for_negotiation(&cancel).unwrap_err().code(),
        Code::Cancelled
    );
    api["components"]["mediaTypes"]["Missing"] = json!({"schema":{"type":"string"}});
    let d = negotiation_operation(&api, Limits::default())
        .describe()
        .unwrap();
    assert!(
        d.responses[0]
            .media
            .iter()
            .any(|m| m.media_type == "application/json" && m.schema.is_some())
    );
}

#[test]
fn negotiation_preserves_response_shape_and_required_request_checks() {
    let missing = json!({"$ref":"#/components/mediaTypes/Missing"});
    let cancel = Cancellation::default();
    for (version, method) in [
        (
            "3.2.1",
            json!({"responses":{"200":{"$ref":"#/components/responses/Missing"}}}),
        ),
        ("3.2.1", json!({"responses":{"200":{"description":42}}})),
        ("3.2.1", json!({"responses":{"200":{"content":[]}}})),
        (
            "3.2.1",
            json!({"responses":{"200":{"content":{"application/json":42}}}}),
        ),
        (
            "3.2.1",
            json!({"responses":{"200":{"content":{"application/json":{"$ref":42}}}}}),
        ),
        (
            "3.2.1",
            json!({"requestBody":{"required":true,"content":{"application/json":missing}}}),
        ),
        (
            "3.2.1",
            json!({"parameters":[{"in":"query","name":"p","content":{"application/json":missing}}]}),
        ),
        (
            "3.1.2",
            json!({"responses":{"200":{"description":"ok","content":{"application/json":missing}}}}),
        ),
        (
            "3.0.4",
            json!({"responses":{"200":{"description":"ok","content":{"application/json":missing}}}}),
        ),
    ] {
        let api = json!({"openapi":version,"paths":{"/":{"post":method}}});
        let op = negotiation_operation(&api, Limits::default());
        let full = op.describe().unwrap_err();
        let negotiation = op.describe_for_negotiation(&cancel).unwrap_err();
        assert_eq!(negotiation.code(), full.code(), "{api}");
        assert_eq!(negotiation.location(), full.location(), "{api}");
    }
}

#[test]
fn negotiation_charges_repeated_keys_and_response_references() {
    let key = format!("application/{}", "a".repeat(750));
    let repeated = json!({"$ref":"#/components/responses/Body"});
    let api = json!({"openapi":"3.2.1","paths":{"/":{"get":{"responses":{
        "200":repeated,"201":repeated,"default":repeated
    }}}},"components":{"responses":{"Body":{"content":{key:{}}}}}});
    let cancel = Cancellation::default();
    for (limits, expected) in [
        (
            Limits {
                document_bytes: api.to_string().len(),
                ..Limits::default()
            },
            LimitKind::DescriptorBytes,
        ),
        (
            Limits {
                descriptor_work: 1,
                ..Limits::default()
            },
            LimitKind::DescriptorWork,
        ),
    ] {
        let op = negotiation_operation(&api, limits);
        let err = op.describe_for_negotiation(&cancel).unwrap_err();
        assert!(
            matches!(err.reason(), Some(DiagnosticReason::Limit {kind,..}) if *kind==expected),
            "{err:?}"
        );
    }
}

#[test]
fn negotiation_retains_raw_status_targets_and_does_not_select_for_the_caller() {
    let api = json!({"openapi":"3.2.0","paths":{"/":{"get":{"responses":{
        "200":{"content":{"bad-key":42,"application/json":{},"text/event-stream":{"itemSchema":{"type":"string"}}}},
        "2XX":{"content":{"application/xml":{"$ref":"#/components/mediaTypes/Missing"}}},
        "404":{"content":{"text/plain":{}}},
        "4XX":{"content":{"application/problem+json":{}}},
        "default":{"content":{"application/octet-stream":{}}}
    }}}}});
    let op = negotiation_operation(&api, Limits::default());
    let selected = || {
        op.accept(Some("application/json"), &[404])
            .unwrap()
            .unwrap()
    };
    assert_eq!(selected().value(), b"application/json, text/plain");
    let d = op
        .describe_for_negotiation(&Cancellation::default())
        .unwrap();
    let target = |key: &str| {
        d.responses
            .iter()
            .find(|(status, _)| status == key)
            .unwrap()
            .1
            .target
            .get("content")
            .unwrap()
    };
    assert_eq!(d.responses.len(), 5);
    assert!(target("200").get("bad-key").is_some());
    assert!(
        target("200")
            .get("text/event-stream")
            .unwrap()
            .get("itemSchema")
            .is_some()
    );
    assert!(
        target("2XX")
            .get("application/xml")
            .unwrap()
            .get("$ref")
            .is_some()
    );
    assert!(target("4XX").get("application/problem+json").is_some());
    assert!(target("default").get("application/octet-stream").is_some());
    assert_eq!(selected().value(), b"application/json, text/plain");
    assert!(op.describe().is_err());
}

#[test]
fn negotiation_accounts_for_unusable_keys_repeated_by_reference() {
    let key = "x".repeat(750);
    let repeated = json!({"$ref":"#/components/responses/Body"});
    let api = json!({"openapi":"3.2.0","paths":{"/":{"get":{"responses":{
        "200":repeated,"201":repeated,"default":repeated
    }}}},"components":{"responses":{"Body":{"content":{key:42}}}}});
    let op = negotiation_operation(
        &api,
        Limits {
            document_bytes: api.to_string().len(),
            ..Limits::default()
        },
    );
    let err = op
        .describe_for_negotiation(&Cancellation::default())
        .unwrap_err();
    assert!(matches!(
        err.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::DescriptorBytes,
            ..
        })
    ));
}
