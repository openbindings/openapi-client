#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::Credential;
use serde_json::json;
use support::*;
#[test]
fn related_bearer_schemes_send_one_header() {
    let op = operation("/", json!({"security":[{"login":[],"token":[]}]}));
    for name in ["login", "token"] {
        let req = op
            .request()
            .credential(
                name,
                Credential::bearer("tok", vec!["https://api.example".into()]),
            )
            .prepare()
            .unwrap();
        assert_eq!(
            req.headers()
                .iter()
                .filter(|h| h.name().eq_ignore_ascii_case("authorization"))
                .count(),
            1
        );
    }
}

#[test]
fn conflicting_tokens_name_both_schemes() {
    let op = operation("/", json!({"security":[{"token":[],"login":[]}]}));
    assert_eq!(
        op.describe().unwrap().security[0].credential_groups(),
        [["login", "token"]]
    );
    let message = op
        .request()
        .credential(
            "login",
            Credential::bearer("first-secret", vec!["https://api.example".into()]),
        )
        .credential(
            "token",
            Credential::bearer("second-secret", vec!["https://api.example".into()]),
        )
        .prepare()
        .unwrap_err()
        .to_string();
    assert!(message.contains("login") && message.contains("token"));
    assert!(!message.contains("secret"));
}
