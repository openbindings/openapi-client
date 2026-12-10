#[path = "support/declared_operation.rs"]
mod support;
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
