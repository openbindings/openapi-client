#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::diagnostics::{Code, DiagnosticReason};
use dynamic_openapi_client::inspect::Method;
use dynamic_openapi_client::source::SourceOrigin;
use dynamic_openapi_client::{Credential, Diagnostic, Document, Limits};
use request_case::*;
use serde_json::json;

fn assert_location(
    error: &Diagnostic,
    reason: DiagnosticReason,
    pointer: &str,
    source: &str,
    raw: &str,
) {
    assert_eq!(error.code(), Code::InvalidDeclaration);
    assert_eq!(error.reason(), Some(&reason));
    let location = error.location().unwrap();
    assert_eq!(location.pointer, pointer);
    assert_eq!(&source[location.start..location.end], raw);
    assert_eq!(
        error.source_context().unwrap().origin,
        SourceOrigin::Authored
    );
}

#[test]
fn undefined_scheme_locates_inherited_and_operation_requirement_in_every_family() {
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        for inherited in [false, true] {
            let swagger = version == "2.0";
            let mut value = json!({
                "paths": {"/items": {"get": {
                    "operationId": "list", "responses": {"200": {"description": "ok"}}
                }}}
            });
            value[if swagger { "swagger" } else { "openapi" }] = json!(version);
            let requirement = json!([{"missing~/scheme": []}]);
            if inherited {
                value["security"] = requirement;
            } else {
                value["paths"]["/items"]["get"]["security"] = requirement;
            }
            let key = if swagger { "swagger" } else { "openapi" };
            let prefix = if inherited { "" } else { "      " };
            let yaml = format!(
                "{key}: '{version}'\npaths:\n  /items:\n    get:\n      operationId: list\n      responses: {{'200': {{description: ok}}}}\n{prefix}security: [{{'missing~/scheme': []}}]\n"
            );
            for source in [value.to_string(), yaml] {
                let doc = Document::parse(
                    &source,
                    Some("https://example.test/spec"),
                    Limits::default(),
                )
                .unwrap();
                let op = doc.operation_id("list").unwrap();
                let pointer = if inherited {
                    "/security/0/missing~0~1scheme"
                } else {
                    "/paths/~1items/get/security/0/missing~0~1scheme"
                };
                let mut errors = vec![
                    op.prepare_case(&CaseInput::default()).unwrap_err(),
                    op.request().prepare().unwrap_err().clone(),
                ];
                // An undefined name is described and marks its alternative unusable;
                // OpenAPI 3.2 reads it as a URI reference whose resource is missing.
                if version == "3.2.1" {
                    errors.push(op.describe().unwrap_err());
                } else {
                    let security = op.describe().unwrap().security;
                    assert_eq!(security.len(), 1);
                    assert!(security[0].requirements.is_empty());
                    assert_eq!(security[0].undefined_schemes, ["missing~/scheme"]);
                }
                for error in errors {
                    if version == "3.2.1" {
                        assert_eq!(error.code(), Code::ResourceUnavailable);
                        assert_eq!(error.location().unwrap().pointer, pointer);
                        let location = error.location().unwrap();
                        assert_eq!(&source[location.start..location.end], "[]");
                        let need = error.resource_need().unwrap();
                        assert_eq!(
                            need.requested_uri(),
                            Some("https://example.test/missing~/scheme")
                        );
                        assert_eq!(
                            need.reference_kind(),
                            Some(dynamic_openapi_client::graph::ReferenceKind::SecurityScheme)
                        );
                    } else {
                        assert_location(
                            &error,
                            DiagnosticReason::UndefinedSecurityScheme,
                            pointer,
                            &source,
                            "[]",
                        );
                    }
                    assert!(!format!("{error:?} {error}").contains("missing~/scheme"));
                }
                assert_eq!(doc.source().as_bytes(), source.as_bytes());
            }
        }
    }
}

#[test]
fn an_undefined_scheme_disables_only_its_alternative() {
    let source = r#"{"openapi":"3.1.2","servers":[{"url":"https://example.test"}],
        "components":{"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-API-Key"}}},
        "paths":{
            "/anonymous":{"get":{"operationId":"anonymous","security":[{"nosuch":[]},{}],
                "responses":{"200":{"description":"ok"}}}},
            "/keyed":{"get":{"operationId":"keyed","security":[{"other":[],"key":[],"nosuch":[]},{"key":[]}],
                "responses":{"200":{"description":"ok"}}}}
        }}"#;
    let doc = Document::parse(source, None, Limits::default()).unwrap();
    let key = || Credential::api_key("k1", vec!["https://example.test".into()]);

    let anonymous = doc.operation_id("anonymous").unwrap();
    let security = anonymous.describe().unwrap().security;
    assert_eq!(security.len(), 2);
    assert_eq!(security[0].undefined_schemes, ["nosuch"]);
    assert!(security[0].requirements.is_empty());
    assert!(security[1].undefined_schemes.is_empty());
    assert!(security[1].requirements.is_empty());
    let request = anonymous.request().security(1).prepare().unwrap();
    assert!(request.credential_schemes().is_empty());

    let keyed = doc.operation_id("keyed").unwrap();
    let security = keyed.describe().unwrap().security;
    assert_eq!(security[0].undefined_schemes, ["other", "nosuch"]);
    let declared: Vec<_> = security[0]
        .requirements
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(declared, ["key"]);
    assert!(security[1].undefined_schemes.is_empty());
    let request = keyed
        .request()
        .security(1)
        .credential("key", key())
        .prepare()
        .unwrap();
    assert_eq!(request.credential_schemes(), ["key"]);

    // Electing the unusable alternative still refuses, naming the undefined scheme
    // only through the requirement's location.
    for (op, pointer) in [
        (&anonymous, "/paths/~1anonymous/get/security/0/nosuch"),
        (&keyed, "/paths/~1keyed/get/security/0/nosuch"),
    ] {
        let error = op
            .request()
            .security(0)
            .credential("key", key())
            .prepare()
            .unwrap_err();
        assert_location(
            &error,
            DiagnosticReason::UndefinedSecurityScheme,
            pointer,
            source,
            "[]",
        );
    }
    // Without an election, two alternatives remain a choice to make.
    assert_eq!(
        anonymous.request().prepare().unwrap_err().code(),
        Code::AmbiguousSelection
    );
}

#[test]
fn missing_scheme_alias_retains_definition_and_use_without_leaking_name() {
    let source = "openapi: 3.1.2\nservers: [{url: 'https://example.test'}]\nx-security: &auth [{missing: []}]\nsecurity: *auth\npaths:\n  /items:\n    get:\n      operationId: list\n      responses: {'200': {description: ok}}\n";
    let doc = Document::parse(source, None, Limits::default()).unwrap();
    let error = doc
        .operation_id("list")
        .unwrap()
        .request()
        .prepare()
        .unwrap_err();
    let diagnostic = error;
    assert_eq!(
        diagnostic.reason(),
        Some(&DiagnosticReason::UndefinedSecurityScheme)
    );
    let location = diagnostic.location().unwrap();
    assert_eq!(&source[location.start..location.end], "[]");
    assert!(
        diagnostic
            .related()
            .iter()
            .any(|range| &source[range.start..range.end] == "*auth")
    );
}

#[test]
fn correcting_definition_preserves_credential_checks_and_scoped_success() {
    let source = r#"{"openapi":"3.1.2","servers":[{"url":"https://example.test"}],"components":{"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}},"paths":{"/items":{"get":{"security":[{"token":[]}],"responses":{"200":{"description":"ok"}}}},"/healthy":{"get":{"responses":{"200":{"description":"ok"}}}}}}"#;
    let doc = Document::parse(source, None, Limits::default()).unwrap();
    let op = doc.operation("/items", Method::Get).unwrap();
    assert!(op.describe().is_ok());
    assert_eq!(
        op.request().prepare().unwrap_err().code(),
        Code::MissingCredential
    );
    let credential = Credential::bearer("test-token", vec!["https://example.test".into()]);
    let request = op
        .request()
        .credential("token", credential)
        .prepare()
        .unwrap();
    assert_eq!(request.target(), "https://example.test/items");
    assert!(
        doc.operation("/healthy", Method::Get)
            .unwrap()
            .request()
            .prepare()
            .is_ok()
    );
}

#[test]
fn operation_references_are_visible_but_never_silently_prepared() {
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        let key = if version == "2.0" {
            "swagger"
        } else {
            "openapi"
        };
        let mut value = json!({
            "paths": {
                "/ref": {"get": {"$ref": "other.yaml#/operation"}},
                "/sibling": {"get": {"$ref": "#/x-operation", "operationId": "sibling", "responses": {"200":{"description":"ok"}}}},
                "/healthy": {"get": {"operationId":"healthy", "x-metadata":{"$ref":"inert"}, "responses":{"200":{"description":"ok"}}}},
                "/path-ref": {"$ref":"other.yaml#/path"}
            }
        });
        value[key] = json!(version);
        let yaml = format!(
            "{key}: '{version}'\npaths:\n  /ref:\n    get: {{$ref: 'other.yaml#/operation'}}\n  /sibling:\n    get: {{$ref: '#/x-operation', operationId: sibling, responses: {{'200': {{description: ok}}}}}}\n  /healthy:\n    get: {{operationId: healthy, x-metadata: {{$ref: inert}}, responses: {{'200': {{description: ok}}}}}}\n  /path-ref: {{$ref: 'other.yaml#/path'}}\n"
        );
        for source in [value.to_string(), yaml] {
            let doc = Document::parse(
                &source,
                Some("https://example.test/spec"),
                Limits::default(),
            )
            .unwrap();
            assert_eq!(doc.operations().count(), 3);
            for path in ["/ref", "/sibling"] {
                let op = doc.operation(path, Method::Get).unwrap();
                let authored = op.value().get("$ref").unwrap();
                let _ = op.inspect();
                for error in [
                    op.parameters().unwrap_err(),
                    op.describe().unwrap_err(),
                    op.request().prepare().unwrap_err().clone(),
                ] {
                    assert_eq!(
                        error.reason(),
                        Some(&DiagnosticReason::UnsupportedReferencePosition)
                    );
                    assert_eq!(error.code(), Code::InvalidDeclaration);
                    assert_eq!(
                        error.location().unwrap().pointer,
                        format!("/paths/~1{}/get/$ref", &path[1..])
                    );
                    let trace = authored.source_trace();
                    let location = error.location().unwrap();
                    assert_eq!(
                        &source[location.start..location.end],
                        trace.authored.unwrap().raw()
                    );
                }
            }
            assert_eq!(
                doc.operation_id("healthy").unwrap_err().code(),
                Code::IncompleteDiscovery
            );
            assert!(
                doc.operation("/healthy", Method::Get)
                    .unwrap()
                    .request()
                    .prepare()
                    .is_ok()
            );
            assert_eq!(
                doc.operation("/path-ref", Method::Get).unwrap_err().code(),
                Code::ResourceUnavailable
            );
        }
    }
}

#[test]
fn additional_operation_reference_uses_the_same_guard() {
    let source = r#"{"openapi":"3.2.1","paths":{"/items":{"additionalOperations":{"COPY":{"$ref":"./copy.yaml"}}}}}"#;
    let doc =
        Document::parse(source, Some("https://example.test/spec"), Limits::default()).unwrap();
    let op = doc
        .operation("/items", Method::from_token("COPY").unwrap())
        .unwrap();
    let error = op.request().prepare().unwrap_err();
    assert_location(
        &error,
        DiagnosticReason::UnsupportedReferencePosition,
        "/paths/~1items/additionalOperations/COPY/$ref",
        source,
        "\"./copy.yaml\"",
    );
}
