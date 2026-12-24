//! Swagger 2.0 §6.4.9 allowEmptyValue for a declared query parameter that an
//! apiKey Security Scheme of the same name or a literal Paths key pair also
//! fills. Swagger 2.0 does not say whether the Parameter Object governs a
//! credential or literal pair sent under its name. These tests apply the check
//! to each wire pair that supplies the declared parameter, whether a caller
//! value, a credential or a literal pair fills it. A Paths key template
//! follows the declaration of the parameter it names.

use dynamic_openapi_client::{
    Credential, Document, Limits,
    ParameterLocation::{Path, Query},
    diagnostics::{Code, DiagnosticContext},
};
use serde_json::{Value, json};

/// One string query parameter `tag`.
fn tag(required: bool, allow: Option<bool>) -> Value {
    let mut parameter = json!({"name":"tag","in":"query","type":"string","required":required});
    if let Some(allow) = allow {
        parameter["allowEmptyValue"] = json!(allow);
    }
    parameter
}

/// The operation `list` under Paths key `path` declares `parameter`. With
/// `key_name`, the sole security alternative is the query apiKey scheme `key`
/// named `key_name`.
fn swagger(path: &str, parameter: Value, key_name: Option<&str>) -> Document {
    let mut api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
        "paths":{(path):{"get":{"operationId":"list","parameters":[parameter],
        "responses":{"204":{"description":"empty"}}}}}});
    if let Some(name) = key_name {
        api["securityDefinitions"] = json!({"key":{"type":"apiKey","in":"query","name":name}});
        api["security"] = json!([{"key":[]}]);
    }
    Document::parse(
        api.to_string(),
        Some("https://api.example/spec"),
        Limits::default(),
    )
    .unwrap()
}

fn document(key_name: &str, required: bool, allow: Option<bool>) -> Document {
    swagger("/list", tag(required, allow), Some(key_name))
}

fn key(value: &str) -> Credential {
    Credential::api_key(value, vec!["https://api.example".into()])
}

fn declared_at(path: &str) -> String {
    format!("/paths/{}/get/parameters/0", path.replace('/', "~1"))
}

#[test]
fn an_empty_shared_key_needs_allow_empty_value_like_a_supplied_empty_value() {
    for required in [false, true] {
        for allow in [None, Some(false)] {
            let doc = document("tag", required, allow);
            let op = doc.operation_id("list").unwrap();
            let supplied = op
                .request()
                .parameter(Query, "tag", "")
                .prepare()
                .expect_err("a supplied empty value is refused");
            assert_eq!(supplied.code(), Code::UnsupportedValue);
            assert_eq!(supplied.location().unwrap().pointer, declared_at("/list"));
            assert_eq!(
                supplied.context(),
                Some(&DiagnosticContext::Parameter {
                    index: 0,
                    location: Query,
                    name: "tag".into(),
                })
            );
            let granted = op
                .request()
                .credential("key", key(""))
                .prepare()
                .expect_err("an empty key in the declared parameter is refused");
            assert_eq!(granted.code(), Code::UnsupportedValue);
            assert_eq!(granted.location().unwrap().pointer, declared_at("/list"));
            assert_eq!(
                granted.context(),
                Some(&DiagnosticContext::Credential {
                    scheme: "key".into(),
                })
            );
        }
    }
}

#[test]
fn allow_empty_value_true_sends_an_empty_shared_key() {
    for required in [false, true] {
        let doc = document("tag", required, Some(true));
        let op = doc.operation_id("list").unwrap();
        let req = op.request().credential("key", key("")).prepare().unwrap();
        assert_eq!(req.target(), "https://api.example/list?tag=");
        assert_eq!(req.credential_schemes(), ["key"]);
        let req = op.request().parameter(Query, "tag", "").prepare().unwrap();
        assert_eq!(req.target(), "https://api.example/list?tag=");
    }
}

#[test]
fn a_nonempty_shared_key_is_sent_whatever_allow_empty_value_says() {
    for required in [false, true] {
        for allow in [None, Some(false), Some(true)] {
            let doc = document("tag", required, allow);
            let op = doc.operation_id("list").unwrap();
            let req = op.request().credential("key", key("k")).prepare().unwrap();
            assert_eq!(req.target(), "https://api.example/list?tag=k");
            assert_eq!(req.credential_schemes(), ["key"]);
        }
    }
}

#[test]
fn an_empty_security_only_key_is_unchanged_by_a_declared_parameter() {
    for allow in [None, Some(false), Some(true)] {
        let doc = document("token", false, allow);
        let op = doc.operation_id("list").unwrap();
        let req = op.request().credential("key", key("")).prepare().unwrap();
        assert_eq!(req.target(), "https://api.example/list?token=");
        assert_eq!(req.credential_schemes(), ["key"]);
    }
}

/// A pair without `=` and a percent-encoded name count as the declared
/// parameter's empty value. One empty pair among duplicates is enough.
const EMPTY_LITERALS: [&str; 4] = [
    "/list?tag=",
    "/list?tag",
    "/list?t%61g=",
    "/list?tag=a&tag=",
];

#[test]
fn an_empty_literal_pair_needs_allow_empty_value() {
    for path in EMPTY_LITERALS {
        for required in [false, true] {
            for allow in [None, Some(false)] {
                let doc = swagger(path, tag(required, allow), None);
                let op = doc.operation_id("list").unwrap();
                let error = op.request().prepare().unwrap_err();
                assert_eq!(error.code(), Code::UnsupportedValue, "{path}");
                assert_eq!(error.location().unwrap().pointer, declared_at(path));
                assert_eq!(error.context(), None);
            }
        }
    }
}

#[test]
fn allow_empty_value_true_sends_an_empty_literal_pair_as_authored() {
    let targets = [
        "https://api.example/list?tag=",
        "https://api.example/list?tag",
        "https://api.example/list?t%61g=",
        "https://api.example/list?tag=a&tag=",
    ];
    for (path, target) in EMPTY_LITERALS.into_iter().zip(targets) {
        for required in [false, true] {
            let doc = swagger(path, tag(required, Some(true)), None);
            let op = doc.operation_id("list").unwrap();
            assert_eq!(op.request().prepare().unwrap().target(), target);
        }
    }
}

#[test]
fn nonempty_and_unrelated_literal_pairs_are_unchanged() {
    for path in [
        "/list?tag=x",
        "/list?tag=%20",
        "/list?tag=+",
        "/list?tag=a&tag=b",
        "/list?other=",
        "/list?other",
    ] {
        for allow in [None, Some(false), Some(true)] {
            let doc = swagger(path, tag(false, allow), None);
            let op = doc.operation_id("list").unwrap();
            let target = format!("https://api.example{path}");
            assert_eq!(op.request().prepare().unwrap().target(), target);
        }
    }
}

#[test]
fn an_empty_literal_pair_under_a_shared_key_name_needs_allow_empty_value() {
    for allow in [None, Some(false)] {
        let doc = swagger("/list?tag=", tag(false, allow), Some("tag"));
        let op = doc.operation_id("list").unwrap();
        let error = op.request().prepare().unwrap_err();
        assert_eq!(error.code(), Code::UnsupportedValue);
        assert_eq!(error.location().unwrap().pointer, declared_at("/list?tag="));
        assert_eq!(error.context(), None);
    }
    let doc = swagger("/list?tag=", tag(false, Some(true)), Some("tag"));
    let req = doc
        .operation_id("list")
        .unwrap()
        .request()
        .prepare()
        .unwrap();
    assert_eq!(req.target(), "https://api.example/list?tag=");
    // The description publishes the pair, so it is no caller's credential.
    assert!(req.credential_schemes().is_empty());
}

#[test]
fn an_empty_literal_pair_for_a_security_only_key_still_collides() {
    for allow in [None, Some(false), Some(true)] {
        let doc = swagger("/list?token=", tag(false, allow), Some("token"));
        let op = doc.operation_id("list").unwrap();
        let error = op
            .request()
            .credential("key", key("k"))
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::CredentialCollision);
    }
}

/// One string array query parameter `tag` in `format`.
fn tags(format: &str, allow: Option<bool>) -> Value {
    let mut parameter = tag(false, allow);
    parameter["type"] = json!("array");
    parameter["items"] = json!({"type":"string"});
    parameter["collectionFormat"] = json!(format);
    parameter
}

#[test]
fn each_emitted_pair_of_a_supplied_array_counts() {
    let cases: [(&str, &[&str], &str); 3] = [
        ("multi", &[""], "https://api.example/list?tag="),
        ("multi", &["", "x"], "https://api.example/list?tag=&tag=x"),
        ("csv", &[""], "https://api.example/list?tag="),
    ];
    for (format, items, allowed) in cases {
        for allow in [None, Some(false)] {
            let doc = swagger("/list", tags(format, allow), None);
            let op = doc.operation_id("list").unwrap();
            let error = op
                .request()
                .parameter(Query, "tag", items)
                .prepare()
                .unwrap_err();
            assert_eq!(error.code(), Code::UnsupportedValue, "{format} {items:?}");
        }
        let doc = swagger("/list", tags(format, Some(true)), None);
        let op = doc.operation_id("list").unwrap();
        let req = op
            .request()
            .parameter(Query, "tag", items)
            .prepare()
            .unwrap();
        assert_eq!(req.target(), allowed);
    }
    for allow in [None, Some(false), Some(true)] {
        let doc = swagger("/list", tags("csv", allow), None);
        let op = doc.operation_id("list").unwrap();
        let req = op
            .request()
            .parameter(Query, "tag", &["", "x"])
            .prepare()
            .unwrap();
        assert_eq!(req.target(), "https://api.example/list?tag=,x");
    }
}

#[test]
fn a_missing_parameter_is_unchanged_by_allow_empty_value() {
    let doc = swagger("/list", tag(false, Some(true)), None);
    let op = doc.operation_id("list").unwrap();
    assert_eq!(
        op.request().prepare().unwrap().target(),
        "https://api.example/list"
    );
    let doc = swagger("/list", tag(true, Some(true)), None);
    let op = doc.operation_id("list").unwrap();
    assert_eq!(
        op.request().prepare().unwrap_err().code(),
        Code::MissingInput
    );
}

/// A Paths key template follows the declaration of the parameter it names
/// (OA31-091). The check reads that parameter's own pairs before they are
/// placed under their own name or an alias.
#[test]
fn a_template_is_checked_by_the_parameter_it_names() {
    for (path, target) in [
        ("/list?tag={tag}", "https://api.example/list?tag="),
        ("/list?t={tag}", "https://api.example/list?t="),
    ] {
        for allow in [None, Some(false)] {
            let doc = swagger(path, tag(false, allow), None);
            let op = doc.operation_id("list").unwrap();
            let error = op
                .request()
                .parameter(Query, "tag", "")
                .prepare()
                .unwrap_err();
            assert_eq!(error.code(), Code::UnsupportedValue, "{path}");
            assert_eq!(error.location().unwrap().pointer, declared_at(path));
        }
        let doc = swagger(path, tag(false, Some(true)), None);
        let op = doc.operation_id("list").unwrap();
        let req = op.request().parameter(Query, "tag", "").prepare().unwrap();
        assert_eq!(req.target(), target);
        assert_eq!(
            op.request().prepare().unwrap().target(),
            "https://api.example/list"
        );
    }
    // A path parameter in the query keeps its path declaration. The flag of the
    // query parameter its pair name matches does not apply.
    for allow in [None, Some(false), Some(true)] {
        let id = json!({"name":"id","in":"path","required":true,"type":"string"});
        let api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
            "paths":{"/list?tag={id}":{"get":{"operationId":"list",
            "parameters":[id, tag(false, allow)],
            "responses":{"204":{"description":"empty"}}}}}});
        let doc = Document::parse(api.to_string(), None, Limits::default()).unwrap();
        let op = doc.operation_id("list").unwrap();
        let req = op.request().parameter(Path, "id", "").prepare().unwrap();
        assert_eq!(req.target(), "https://api.example/list?tag=");
    }
}

#[test]
fn openapi_3_literal_pairs_are_unchanged() {
    for allow in [None, Some(false)] {
        let mut parameter = json!({"name":"tag","in":"query","schema":{"type":"string"}});
        if let Some(allow) = allow {
            parameter["allowEmptyValue"] = json!(allow);
        }
        let api = json!({"openapi":"3.0.3","info":{"title":"t","version":"1"},
            "servers":[{"url":"https://api.example"}],
            "paths":{"/list?tag=":{"get":{"operationId":"list","parameters":[parameter],
            "responses":{"204":{"description":"empty"}}}}}});
        let doc = Document::parse(api.to_string(), None, Limits::default()).unwrap();
        let op = doc.operation_id("list").unwrap();
        assert_eq!(
            op.request().prepare().unwrap().target(),
            "https://api.example/list?tag="
        );
    }
}
