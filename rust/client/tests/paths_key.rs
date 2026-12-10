#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::ParameterLocation;
use serde_json::json;
use support::*;
#[test]
fn path_query_supplies_and_places_parameters() {
    let op = operation(
        "/my files?view=full&q={q}#details",
        json!({"parameters":[
        {"in":"query","name":"view","required":true,"schema":{"type":"string"}},
        {"in":"query","name":"end","schema":{"type":"integer"}},
        {"in":"query","name":"q","schema":{"type":"string"}}]}),
    );
    let req = op
        .request()
        .parameter(ParameterLocation::Query, "end", &1)
        .parameter(ParameterLocation::Query, "q", &"a&b")
        .prepare()
        .unwrap();
    assert_eq!(
        req.target(),
        "https://api.example/my%20files?view=full&q=a%26b&end=1"
    );
}

#[test]
fn fixed_pairs_are_visible_and_cannot_be_overwritten() {
    let op = operation(
        "/?vi%65w=full",
        json!({"parameters":[{"in":"query","name":"view","required":true,"schema":{"type":"string"}}]}),
    );
    assert!(op.parameters().unwrap()[0].supplied_by_key());
    assert!(
        op.request()
            .parameter(ParameterLocation::Query, "view", &"other")
            .prepare()
            .is_err()
    );
}

#[test]
fn concrete_precedence_uses_the_destination_server() {
    use dynamic_openapi_client::{Document, Limits, inspect::Method};
    let doc=Document::parse(r#"{"openapi":"3.1.2","paths":{"/{id}":{"get":{"servers":[{"url":"https://first.example"},{"url":"https://shared.example"}],"parameters":[{"name":"id","in":"path","required":true,"schema":{}}]}},"/fixed":{"post":{"servers":[{"url":"https://shared.example"}]},"get":{"servers":[{"url":"https://first.example"}]}}}}"#,None,Limits::default()).unwrap();
    let op = doc.operation("/{id}", Method::Get).unwrap();
    let request = |index| {
        op.request()
            .server(index)
            .parameter(ParameterLocation::Path, "id", &"fixed")
            .prepare()
    };
    assert_eq!(request(1).unwrap().target(), "https://shared.example/fixed");
    let error = request(0).unwrap_err();
    assert!(
        matches!(error.reason(), Some(dynamic_openapi_client::diagnostics::DiagnosticReason::ConcretePath { template, concrete })
        if template == "/{id}" && concrete == "/fixed")
    );
    assert_eq!(
        error.code(),
        dynamic_openapi_client::diagnostics::Code::InvalidDestination
    );
}
