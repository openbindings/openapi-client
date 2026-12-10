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
