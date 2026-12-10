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
