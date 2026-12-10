use dynamic_openapi_client::{Document, Limits};
use serde_json::{Value as Json, json};
pub fn operation(path: &str, method: Json) -> dynamic_openapi_client::Operation {
    let doc = json!({"openapi":"3.1.2","servers":[{"url":"https://api.example"}],
        "components":{"securitySchemes":{"token":{"type":"http","scheme":"bearer"},
        "login":{"type":"openIdConnect","openIdConnectUrl":"https://api.example/auth"}}},
        "paths":{path:{"post":method}}});
    Document::parse(doc.to_string(), None, Limits::default())
        .unwrap()
        .operations()
        .next()
        .unwrap()
}
#[allow(dead_code)]
pub fn form(media: &str, schema: Json, encoding: Json) -> dynamic_openapi_client::Operation {
    operation(
        "/",
        json!({"requestBody":{"content":{media:{"schema":{"type":"object","properties":{"icon":schema}},"encoding":{"icon":encoding}}}}}),
    )
}
