#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::{
    Limits,
    exact::Value,
    form::{FormField, Part},
};
use serde_json::json;
use support::*;
#[test]
fn equivalent_form_media_share_the_representation() {
    let prepare = |list: &str, choice: Option<&str>| {
        let op = form(
            "application/x-www-form-urlencoded",
            json!({"type":"string"}),
            json!({"contentType":list}),
        );
        let mut part = Part::value(Value::parse(r#""x""#, Limits::default()).unwrap());
        if let Some(choice) = choice {
            part = part.media_type(choice);
        }
        op.request()
            .form_fields([FormField::part("icon", part)])
            .prepare()
    };
    assert_eq!(
        prepare("application/json, application/problem+json", None)
            .unwrap()
            .body()
            .unwrap()
            .as_ref(),
        b"icon=%22x%22"
    );
    assert!(prepare("text/plain, application/json", None).is_err());
    assert_eq!(
        prepare("text/plain, application/json", Some("text/plain"))
            .unwrap()
            .body()
            .unwrap()
            .as_ref(),
        b"icon=x"
    );
    assert!(prepare("application/*", None).is_err());
}
