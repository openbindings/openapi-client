#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, inspect::*};
use request_case::*;
use serde_json::json;

fn parameter(version: &str, location: &str, name: &str) -> serde_json::Value {
    if version == "2.0" {
        json!({"in":location,"name":name,"type":"string"})
    } else {
        json!({"in":location,"name":name,"schema":{"type":"string"}})
    }
}

fn document(
    version: &str,
    path_parameters: Vec<serde_json::Value>,
    operation_parameters: Vec<serde_json::Value>,
    limits: Limits,
) -> Document {
    let mut source = json!({"paths":{"/":{"parameters":path_parameters,"get":{
        "operationId":"read","parameters":operation_parameters
    }}}});
    if version == "2.0" {
        source["swagger"] = json!(version);
        source["host"] = json!("api.example");
        source["schemes"] = json!(["https"]);
    } else {
        source["openapi"] = json!(version);
        source["servers"] = json!([{"url":"https://api.example"}]);
    }
    Document::parse(source.to_string(), None, limits).unwrap()
}

#[test]
fn overrides_keep_source_order_provenance_and_location_identity() {
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        let doc = document(
            version,
            vec![
                parameter(version, "query", "first"),
                parameter(version, "header", "X-Trace"),
                parameter(version, "query", "keep"),
                parameter(version, "query", "Case"),
            ],
            vec![
                parameter(version, "query", "new"),
                parameter(version, "header", "x-TRACE"),
                parameter(version, "query", "first"),
                parameter(version, "query", "case"),
                parameter(version, "header", "first"),
            ],
            Limits::default(),
        );
        let op = doc.operation_id("read").unwrap();
        for parameters in [op.parameters().unwrap(), op.describe().unwrap().parameters] {
            let names: Vec<_> = parameters.iter().map(Parameter::name).collect();
            assert_eq!(
                names,
                ["first", "x-TRACE", "keep", "Case", "new", "case", "first"]
            );
            assert_eq!(
                parameters[0].authored().location().pointer,
                "/paths/~1/get/parameters/2"
            );
            assert_eq!(
                parameters[1].authored().location().pointer,
                "/paths/~1/get/parameters/1"
            );
            assert_eq!(
                parameters[2].authored().location().pointer,
                "/paths/~1/parameters/2"
            );
            assert_eq!(parameters[6].location(), ParameterLocation::Header);
        }
        let prepared = op.prepare_case(&CaseInput::default()).unwrap();
        assert_eq!(prepared.target(), "https://api.example/");
        assert_eq!(op.parameters().unwrap().len(), 7);
    }
}

#[test]
fn duplicate_identity_in_either_list_is_still_refused() {
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        for location in ["query", "header"] {
            for at_operation in [false, true] {
                let duplicates = vec![
                    parameter(version, location, "X-Trace"),
                    parameter(
                        version,
                        location,
                        if location == "header" {
                            "x-TRACE"
                        } else {
                            "X-Trace"
                        },
                    ),
                ];
                let (path, operation) = if at_operation {
                    // Also exercises a repeated operation override of a path entry.
                    (vec![parameter(version, location, "X-Trace")], duplicates)
                } else {
                    (duplicates, vec![parameter(version, location, "X-Trace")])
                };
                let doc = document(version, path, operation, Limits::default());
                let op = doc.operation_id("read").unwrap();
                let expected = if at_operation {
                    "/paths/~1/get/parameters/1"
                } else {
                    "/paths/~1/parameters/1"
                };
                for error in [
                    op.parameters().unwrap_err(),
                    op.describe().unwrap_err(),
                    op.prepare_case(&CaseInput::default()).unwrap_err(),
                ] {
                    assert_eq!(error.code(), Code::InvalidDeclaration);
                    assert_eq!(error.location().unwrap().pointer, expected);
                }
            }
        }
    }
}

#[test]
fn resolved_overrides_retain_the_operation_use_site_and_target() {
    let doc = Document::parse(json!({"openapi":"3.1.2","paths":{"/":{"parameters":[{"$ref":"#/components/parameters/path"}],"get":{"operationId":"read","parameters":[{"$ref":"#/components/parameters/operation"}]}}},"components":{"parameters":{
        "path":{"in":"header","name":"X-Trace","schema":{"type":"string"}},
        "operation":{"in":"header","name":"x-TRACE","schema":{"type":"integer"}}
    }}}).to_string(), None, Limits::default()).unwrap();
    let op = doc.operation_id("read").unwrap();
    let parameters = op.parameters().unwrap();
    assert_eq!(parameters.len(), 1);
    let p = parameters.first().unwrap();
    assert_eq!(
        p.authored().location().pointer,
        "/paths/~1/get/parameters/0"
    );
    assert_eq!(
        p.resolved().target.location().pointer,
        "/components/parameters/operation"
    );
    assert_eq!(
        p.schema_description()
            .map(|s| s.value)
            .unwrap()
            .get("type")
            .unwrap()
            .as_str(),
        Some("integer")
    );
}

#[test]
fn optional_parameters_without_value_descriptions_can_only_be_omitted() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let doc = Document::parse(
            json!({
                "openapi": version,
                "servers": [{"url": "https://api.example"}],
                "components": {"parameters": {"session": {"name": "session", "in": "cookie"}}},
                "paths": {"/": {
                    "parameters": [
                        {"name": "q", "in": "query", "required": true, "schema": {}},
                        {"name": "X-Filter", "in": "header"},
                        {"name": "limit", "in": "query"}
                    ],
                    "get": {
                        "operationId": "read",
                        "parameters": [
                            {"name": "q", "in": "query", "type": "string", "required": false},
                            {"name": "limit", "in": "query", "schema": {"type": "integer"}},
                            {"$ref": "#/components/parameters/session"},
                            {"name": "other", "in": "query", "schema": {}, "style": "matrix"}
                        ],
                        "responses": {"200": {"description": "OK"}}
                    }
                }}
            })
            .to_string(),
            None,
            Limits::default(),
        )
        .unwrap();
        let op = doc.operation_id("read").unwrap();
        let missing = DiagnosticReason::MissingParameterValueDescription;
        for parameters in [op.parameters().unwrap(), op.describe().unwrap().parameters] {
            let reasons: Vec<_> = parameters
                .iter()
                .map(|p| (p.name(), p.unsupported_reason()))
                .collect();
            assert_eq!(
                reasons,
                [
                    ("q", Some(&missing)),
                    ("X-Filter", Some(&missing)),
                    ("limit", None),
                    ("session", Some(&missing)),
                    (
                        "other",
                        Some(&DiagnosticReason::UnsupportedStyleCombination)
                    ),
                ]
            );
            assert!(!parameters[0].required());
            assert!(parameters[0].schema_description().is_none());
        }
        let prepared = op
            .request()
            .parameter(ParameterLocation::Query, "limit", &7)
            .prepare()
            .unwrap();
        assert_eq!(prepared.target(), "https://api.example/?limit=7");
        assert!(
            prepared
                .headers()
                .iter()
                .all(|header| !header.name().eq_ignore_ascii_case("X-Filter")
                    && !header.name().eq_ignore_ascii_case("Cookie"))
        );

        for (location, name, declaration) in [
            (ParameterLocation::Query, "q", "/paths/~1/get/parameters/0"),
            (
                ParameterLocation::Header,
                "X-Filter",
                "/paths/~1/parameters/1",
            ),
            (
                ParameterLocation::Cookie,
                "session",
                "/components/parameters/session",
            ),
        ] {
            for value in [json!("value"), json!(null), json!([]), json!({})] {
                let error = op
                    .request()
                    .parameter(location, name, &value)
                    .prepare()
                    .unwrap_err();
                assert_eq!(error.code(), Code::UnsupportedParameter);
                assert_eq!(error.reason(), Some(&missing));
                assert_eq!(error.location().unwrap().pointer, declaration);
                assert_eq!(
                    error.context(),
                    Some(&DiagnosticContext::Parameter {
                        index: 0,
                        location,
                        name: name.to_owned(),
                    })
                );
                let message = error.display_with_location().to_string();
                assert!(message.contains("declares neither schema nor content"));
                assert!(message.contains(&format!("parameter \"{name}\"")));
            }
        }
    }
}

#[test]
fn required_parameters_without_a_value_description_and_parameters_with_both_are_invalid() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        for parameter in [
            json!({"name": "q", "in": "query", "required": true}),
            json!({"name": "id", "in": "path", "required": true}),
            json!({"name": "id", "in": "path"}),
            json!({"name": "q", "in": "query", "schema": {}, "content": {"text/plain": {}}}),
        ] {
            let path = if parameter["in"] == "path" {
                "/{id}"
            } else {
                "/"
            };
            let doc = Document::parse(
                json!({"openapi": version, "servers": [{"url": "https://api.example"}],
                    "paths": {path: {"get": {"operationId": "read", "parameters": [parameter],
                        "responses": {"200": {"description": "OK"}}}}}
                })
                .to_string(),
                None,
                Limits::default(),
            )
            .unwrap();
            let op = doc.operation_id("read").unwrap();
            for error in [
                op.parameters().unwrap_err(),
                op.describe().unwrap_err(),
                op.request().prepare().unwrap_err(),
            ] {
                assert_eq!(error.code(), Code::InvalidDeclaration);
            }
        }
    }
}

#[test]
fn parameter_map_and_declaration_visits_are_budgeted() {
    for maximum in [1, 2] {
        let doc = document(
            "3.1.2",
            vec![],
            vec![parameter("3.1.2", "query", "q")],
            Limits {
                descriptor_work: maximum,
                ..Limits::default()
            },
        );
        let error = doc.operation_id("read").unwrap().parameters().unwrap_err();
        assert_eq!(error.code(), Code::Limit);
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Limit {
                kind: LimitKind::DescriptorWork,
                maximum,
                actual: maximum + 1
            })
        );
        assert_eq!(
            error.location().unwrap().pointer,
            "/paths/~1/get/parameters/0"
        );
    }
}

#[test]
fn parameter_inspection_remains_available_after_request_declaration_failure() {
    let doc = Document::parse(
        json!({"openapi":"3.1.2","paths":{"/":{"post":{"operationId":"read",
            "parameters":[parameter("3.1.2", "query", "q")], "requestBody":{"$ref":42}
        }}}})
        .to_string(),
        None,
        Limits::default(),
    )
    .unwrap();
    let op = doc.operation_id("read").unwrap();
    assert_eq!(op.parameters().unwrap().len(), 1);
    assert_eq!(
        op.prepare_case(&CaseInput::default()).unwrap_err().code(),
        Code::InvalidReference
    );
    assert_eq!(op.parameters().unwrap().len(), 1);
}

#[test]
fn cache_disabled_still_merges_and_prepares() {
    let doc = document(
        "3.1.2",
        vec![parameter("3.1.2", "header", "X-Trace")],
        vec![parameter("3.1.2", "header", "x-TRACE")],
        Limits {
            cached_operations: 0,
            ..Limits::default()
        },
    );
    let op = doc.operation_id("read").unwrap();
    for _ in 0..2 {
        assert_eq!(op.parameters().unwrap().first().unwrap().name(), "x-TRACE");
        op.prepare_case(&CaseInput::default()).unwrap();
        #[cfg(feature = "qualification")]
        assert_eq!(qualification::cached_operations(&doc), 0);
    }
}

#[test]
fn a_value_for_the_whole_cookie_field_goes_before_the_pairs() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        for key in [false, true] {
            let mut source = json!({
                "openapi": version,
                "servers": [{"url": "https://api.example"}],
                "paths": {"/": {"get": {
                    "operationId": "read",
                    "parameters": [parameter(version, "cookie", "a")],
                    "security": [{"whole": [], "pair": []}]
                }}},
                "components": {"securitySchemes": {
                    "whole": {"type": "apiKey", "in": "header", "name": "Cookie"},
                    "pair": {"type": "apiKey", "in": "cookie", "name": "sid"}
                }}
            });
            let operation = &mut source["paths"]["/"]["get"];
            if !key {
                operation["parameters"] = json!([
                    parameter(version, "cookie", "a"),
                    parameter(version, "header", "cookie")
                ]);
                operation["security"] = json!([{"pair": []}]);
            }
            let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
            let prepared = |pairs: bool, value: &str| {
                let origins = || vec!["https://api.example".to_owned()];
                let mut request = document.operation_id("read").unwrap().request();
                request = if key {
                    request.credential("whole", Credential::api_key(value, origins()))
                } else {
                    request.parameter(ParameterLocation::Header, "Cookie", &value)
                };
                if pairs {
                    request = request.parameter(ParameterLocation::Cookie, "a", &"1");
                }
                let request = request
                    .credential("pair", Credential::api_key("S", origins()))
                    .prepare()
                    .unwrap();
                let [field] = request.headers() else {
                    panic!("one field: {}", request.headers().len())
                };
                assert!(field.is_sensitive());
                assert!(field.name().eq_ignore_ascii_case("cookie"));
                String::from_utf8(field.value().to_vec()).unwrap()
            };
            // The value is sent as it is, whether or not it reads as cookie pairs.
            assert_eq!(prepared(true, "b=2; c, \"d\""), "b=2; c, \"d\"; a=1; sid=S");
            assert_eq!(prepared(false, "b=2"), "b=2; sid=S");
            if !key {
                assert_eq!(prepared(false, ""), "sid=S");
            }
        }
        // Alone in the field, the value is just as sensitive.
        let alone = Document::parse(
            json!({
                "openapi": version,
                "servers": [{"url": "https://api.example"}],
                "paths": {"/": {"get": {
                    "operationId": "read",
                    "parameters": [parameter(version, "header", "cookie")]
                }}}
            })
            .to_string(),
            None,
            Limits::default(),
        )
        .unwrap()
        .operation_id("read")
        .unwrap()
        .request()
        .parameter(ParameterLocation::Header, "Cookie", &"b=2; c")
        .prepare()
        .unwrap();
        assert!(matches!(alone.headers(), [field] if field.is_sensitive()));
    }
}

#[test]
fn query_and_cookie_pairs_follow_effective_parameters_then_api_keys_by_scheme_name() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let key = |location: &str, name: &str| json!({"type":"apiKey","in":location,"name":name});
        let doc = Document::parse(
            json!({
                "openapi": version,
                "servers": [{"url": "https://api.example"}],
                "paths": {"/": {
                    "parameters": [
                        parameter(version, "query", "a"),
                        parameter(version, "cookie", "x"),
                        parameter(version, "query", "b"),
                        parameter(version, "cookie", "y"),
                    ],
                    "get": {
                        "operationId": "read",
                        "parameters": [
                            parameter(version, "query", "z"),
                            parameter(version, "query", "b"),
                            parameter(version, "cookie", "w"),
                            parameter(version, "cookie", "x"),
                        ],
                        "security": "REQUIREMENTS"
                    }
                }},
                "components": {"securitySchemes": {
                    "zeta": key("query", "k1"),
                    "yank": key("cookie", "c1"),
                    "alpha": key("query", "k2"),
                    "bravo": key("cookie", "c2")
                }}
            })
            .to_string()
            // serde_json sorts object members; author the requirement out of name order.
            .replace(
                r#""REQUIREMENTS""#,
                r#"[{"zeta":[],"yank":[],"alpha":[],"bravo":[]}]"#,
            ),
            None,
            Limits::default(),
        )
        .unwrap();
        let origins = || vec!["https://api.example".to_owned()];
        let mut request = doc.operation_id("read").unwrap().request();
        // Supplied order does not decide the written order.
        for (location, name, value) in [
            (ParameterLocation::Query, "z", "3"),
            (ParameterLocation::Cookie, "w", "6"),
            (ParameterLocation::Query, "b", "2"),
            (ParameterLocation::Cookie, "y", "5"),
            (ParameterLocation::Cookie, "x", "4"),
            (ParameterLocation::Query, "a", "1"),
        ] {
            request = request.parameter(location, name, &value);
        }
        for (scheme, value) in [("bravo", "B"), ("zeta", "Z"), ("yank", "Y"), ("alpha", "A")] {
            request = request.credential(scheme, Credential::api_key(value, origins()));
        }
        let prepared = request.prepare().unwrap();
        assert_eq!(
            prepared.target(),
            "https://api.example/?a=1&b=2&z=3&k2=A&k1=Z",
            "{version}"
        );
        let cookie = prepared
            .headers()
            .iter()
            .find(|h| h.name().eq_ignore_ascii_case("cookie"))
            .unwrap();
        assert_eq!(cookie.value(), b"x=4; y=5; w=6; c2=B; c1=Y", "{version}");
    }
}

#[test]
fn ignored_header_declarations_remain_inspectable_and_refuse_supplied_values() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let names = ["aCCePt", "Content-TYPE", "authorization"];
        let doc = document(version, vec![], names.iter().map(|name|
            json!({"name":name,"in":"header","required":true,"schema":"ignored","explode":"ignored"})
        ).collect(), Limits::default());
        let op = doc.operation_id("read").unwrap();
        for parameters in [op.parameters().unwrap(), op.describe().unwrap().parameters] {
            assert_eq!(parameters.len(), names.len());
            for (index, p) in parameters.iter().enumerate() {
                assert_eq!(p.name(), names[index]);
                assert_eq!(p.location(), ParameterLocation::Header);
                assert!(!p.required());
                let pointer = format!("/paths/~1/get/parameters/{index}");
                assert_eq!(p.authored().location().pointer, pointer);
                let error = op
                    .request()
                    .parameter(
                        ParameterLocation::Header,
                        names[index].to_uppercase(),
                        "value",
                    )
                    .prepare()
                    .unwrap_err();
                assert_eq!(error.code(), Code::UnsupportedParameter);
                assert_eq!(error.reason(), p.unsupported_reason());
                assert!(error.to_string().contains("ignored by OpenAPI"));
                assert_eq!(error.location().unwrap().pointer, pointer);
            }
        }
        assert!(op.request().prepare().unwrap().headers().is_empty());
    }
}
