//! Which security schemes' credentials a prepared request carries: one name per
//! credential preparation applied, wherever it placed it, and none for a credential
//! the elected alternative does not use.
use dynamic_openapi_client::transport::PreparedRequest;
use dynamic_openapi_client::*;
use serde_json::{Value as Json, json};

const ORIGIN: &str = "https://api.example";

fn document(security: Option<Json>) -> Document {
    let mut operation = json!({"operationId": "call", "responses": {"200": {"description": "ok"}}});
    if let Some(security) = security {
        operation["security"] = security;
    }
    Document::parse(
        json!({
            "openapi": "3.1.2", "servers": [{"url": ORIGIN}],
            "components": {"securitySchemes": {
                "basic": {"type": "http", "scheme": "basic"},
                "bearer": {"type": "http", "scheme": "bearer"},
                "header": {"type": "apiKey", "in": "header", "name": "X-Api-Key"},
                "query": {"type": "apiKey", "in": "query", "name": "api_key"},
                "cookie": {"type": "apiKey", "in": "cookie", "name": "session"},
                "oauth": {"type": "oauth2", "flows": {"clientCredentials": {
                    "tokenUrl": "https://auth.example/token", "scopes": {}}}},
                "oidc": {"type": "openIdConnect",
                    "openIdConnectUrl": "https://auth.example/.well-known/openid-configuration"}
            }},
            "paths": {"/items": {"get": operation}}
        })
        .to_string(),
        None,
        Limits::default(),
    )
    .unwrap()
}
fn credential(scheme: &str) -> Credential {
    let origins = vec![ORIGIN.to_owned()];
    match scheme {
        "basic" => Credential::basic("user", "SECRET", origins),
        "bearer" | "oauth" | "oidc" => Credential::bearer("SECRET", origins),
        _ => Credential::api_key("SECRET", origins),
    }
}
fn prepare(
    document: &Document,
    election: Option<usize>,
    supplied: &[&str],
) -> Result<PreparedRequest, Diagnostic> {
    let mut request = document.operation_id("call").unwrap().request();
    if let Some(index) = election {
        request = request.security(index);
    }
    for scheme in supplied {
        request = request.credential(scheme, credential(scheme));
    }
    request.prepare()
}
fn field<'a>(request: &'a PreparedRequest, name: &str) -> Option<&'a [u8]> {
    request
        .headers()
        .iter()
        .find(|h| h.name().eq_ignore_ascii_case(name))
        .map(Header::value)
}

#[test]
fn legacy_scope_lists_preserve_all_security_alternatives() {
    let security = json!([
        {"bearer": ["read", "write"]},
        {"header": ["read"]},
        {},
        {"query": []}
    ]);
    for swagger in [true, false] {
        for inherited in [true, false] {
            let mut source = if swagger {
                // Swagger 2.0 describes a bearer header as an API key.
                json!({
                    "swagger": "2.0", "host": "api.example", "schemes": ["https"],
                    "securityDefinitions": {
                        "bearer": {"type": "apiKey", "in": "header", "name": "Authorization"}
                    }
                })
            } else {
                json!({
                    "openapi": "3.0.4", "servers": [{"url": ORIGIN}],
                    "components": {"securitySchemes": {
                        "bearer": {"type": "http", "scheme": "bearer"}
                    }}
                })
            };
            let schemes = if swagger {
                &mut source["securityDefinitions"]
            } else {
                &mut source["components"]["securitySchemes"]
            };
            schemes["header"] = json!({"type": "apiKey", "in": "header", "name": "X-Api-Key"});
            schemes["query"] = json!({"type": "apiKey", "in": "query", "name": "api_key"});
            source["paths"] = json!({"/items": {"get": {
                "operationId": "call", "responses": {"200": {"description": "ok"}}
            }}});
            if inherited {
                source["security"] = security.clone();
            } else {
                source["paths"]["/items"]["get"]["security"] = security.clone();
            }

            let document = Document::parse(source.to_string(), None, Limits::default()).unwrap();
            let operation = document.operation_id("call").unwrap();
            let description = operation.describe().unwrap();
            let alternatives = &description.security;
            assert_eq!(alternatives.len(), 4);
            assert_eq!(alternatives[0].requirements[0].name, "bearer");
            assert_eq!(alternatives[0].requirements[0].scopes, ["read", "write"]);
            assert_eq!(alternatives[1].requirements[0].name, "header");
            assert_eq!(alternatives[1].requirements[0].scopes, ["read"]);
            assert!(alternatives[2].requirements.is_empty());
            assert!(alternatives[2].undefined_schemes.is_empty());
            assert_eq!(alternatives[3].requirements[0].name, "query");
            assert!(alternatives[3].requirements[0].scopes.is_empty());

            let bearer = if swagger {
                Credential::api_key("Bearer SECRET", vec![ORIGIN.to_owned()])
            } else {
                credential("bearer")
            };
            let request = operation
                .request()
                .security(0)
                .credential("bearer", bearer)
                .prepare()
                .unwrap();
            assert_eq!(request.credential_schemes(), ["bearer"]);
            assert_eq!(
                field(&request, "authorization"),
                Some(b"Bearer SECRET".as_slice())
            );
            let request = prepare(&document, Some(1), &["header", "query"]).unwrap();
            assert_eq!(request.credential_schemes(), ["header"]);
            assert_eq!(field(&request, "x-api-key"), Some(b"SECRET".as_slice()));
            let request = prepare(&document, Some(2), &["header", "query"]).unwrap();
            assert!(request.credential_schemes().is_empty());
            assert_eq!(request.target(), "https://api.example/items");
            let request = prepare(&document, Some(3), &["header", "query"]).unwrap();
            assert_eq!(request.credential_schemes(), ["query"]);
            assert_eq!(request.target(), "https://api.example/items?api_key=SECRET");
        }
    }
}

#[test]
fn each_mechanism_lists_its_scheme_where_its_credential_is_carried() {
    for scheme in [
        "basic", "bearer", "oauth", "oidc", "header", "query", "cookie",
    ] {
        let request = prepare(&document(Some(json!([{scheme: []}]))), None, &[scheme]).unwrap();
        assert_eq!(request.credential_schemes(), [scheme]);
        match scheme {
            "basic" => assert_eq!(
                field(&request, "authorization"),
                Some(b"Basic dXNlcjpTRUNSRVQ=".as_slice())
            ),
            "bearer" | "oauth" | "oidc" => assert_eq!(
                field(&request, "authorization"),
                Some(b"Bearer SECRET".as_slice())
            ),
            "header" => assert_eq!(field(&request, "x-api-key"), Some(b"SECRET".as_slice())),
            "query" => assert_eq!(request.target(), "https://api.example/items?api_key=SECRET"),
            "cookie" => assert_eq!(
                field(&request, "cookie"),
                Some(b"session=SECRET".as_slice())
            ),
            _ => unreachable!(),
        }
        // Clones, including the one a host callback receives, report the same.
        assert_eq!(request.clone().credential_schemes(), [scheme]);
    }
}

#[test]
fn anonymous_requests_list_no_scheme_even_with_supplied_credentials() {
    for (security, election) in [
        (None, None),
        (Some(json!([])), None),
        (Some(json!([{}])), None),
        (Some(json!([{}, {"bearer": []}])), Some(0)),
    ] {
        let document = document(security);
        let request = prepare(&document, election, &[]).unwrap();
        assert!(request.credential_schemes().is_empty());
        // A credential the elected alternative does not use is not applied.
        let request = prepare(&document, election, &["bearer", "query"]).unwrap();
        assert!(request.credential_schemes().is_empty());
        assert_eq!(field(&request, "authorization"), None);
        assert_eq!(request.target(), "https://api.example/items");
    }
}

#[test]
fn an_alternative_lists_every_scheme_it_applied_in_ascending_order() {
    let all = ["bearer", "cookie", "header", "query"];
    let conjunction = document(Some(
        json!([{"query": [], "header": [], "cookie": [], "bearer": []}]),
    ));
    let request = prepare(&conjunction, None, &all).unwrap();
    assert_eq!(request.credential_schemes(), all);
    // Only the elected alternative's schemes are applied and listed.
    let alternatives = document(Some(json!([{"header": []}, {"query": [], "cookie": []}])));
    let request = prepare(&alternatives, Some(1), &all).unwrap();
    assert_eq!(request.credential_schemes(), ["cookie", "query"]);
    assert_eq!(field(&request, "x-api-key"), None);
    let request = prepare(&alternatives, Some(0), &all).unwrap();
    assert_eq!(request.credential_schemes(), ["header"]);
    // A refused preparation produces no request to report on.
    assert_eq!(
        prepare(&alternatives, Some(1), &["query"])
            .unwrap_err()
            .code(),
        diagnostics::Code::MissingCredential
    );
}

#[test]
fn a_supplied_credential_that_cannot_be_sent_is_invalid_not_missing() {
    use dynamic_openapi_client::diagnostics::{
        Code, CredentialReason, DiagnosticContext, DiagnosticReason,
    };
    let origins = || vec![ORIGIN.to_owned()];
    for (scheme, supplied, reason) in [
        // RFC 6750 §2.1 b64token: no scheme prefix, space or line break.
        (
            "bearer",
            Credential::bearer("Bearer SECRET", origins()),
            CredentialReason::Malformed,
        ),
        (
            "oauth",
            Credential::bearer("SEC\r\nRET", origins()),
            CredentialReason::Malformed,
        ),
        (
            "bearer",
            Credential::bearer("", origins()),
            CredentialReason::Malformed,
        ),
        // RFC 7617 §2: the user-id cannot contain a colon.
        (
            "basic",
            Credential::basic("us:er", "SECRET", origins()),
            CredentialReason::Malformed,
        ),
        (
            "bearer",
            Credential::api_key("SECRET", origins()),
            CredentialReason::WrongKind,
        ),
        (
            "basic",
            Credential::bearer("SECRET", origins()),
            CredentialReason::WrongKind,
        ),
        (
            "header",
            Credential::bearer("SECRET", origins()),
            CredentialReason::WrongKind,
        ),
    ] {
        let error = document(Some(json!([{scheme: []}])))
            .operation_id("call")
            .unwrap()
            .request()
            .credential(scheme, supplied)
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidCredential, "{scheme}");
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Credential(reason)),
            "{scheme}"
        );
        assert!(
            matches!(error.context(), Some(DiagnosticContext::Credential { scheme: s }) if s == scheme)
        );
        assert!(!format!("{error} {error:?}").contains("SEC"));
    }
    // Nothing supplied is still a missing credential.
    let error = prepare(&document(Some(json!([{"bearer": []}]))), None, &[]).unwrap_err();
    assert_eq!(error.code(), Code::MissingCredential);
}
