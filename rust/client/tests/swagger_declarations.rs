//! What a Swagger 2.0 declaration this client cannot use costs the operation that holds it, and
//! an `Authorization` header parameter beside the scheme that takes the same field.
use dynamic_openapi_client::diagnostics::{Code, CredentialReason, DiagnosticReason};
use dynamic_openapi_client::transport::PreparedRequest;
use dynamic_openapi_client::*;
use serde_json::{Value as Json, json};

const ORIGIN: &str = "https://api.example";

/// `GET /items` (`POST` with `consumes`) of a document with `root` and `operation` beside what
/// every one needs.
fn operation(root: Json, operation: Json) -> Operation {
    let method = if operation.get("consumes").is_some() {
        "post"
    } else {
        "get"
    };
    let mut api = json!({"swagger": "2.0", "host": "api.example", "schemes": ["https"],
        "paths": {"/items": {(method): operation}}});
    let root = root.as_object().unwrap().clone();
    api.as_object_mut().unwrap().extend(root);
    let document = Document::parse(api.to_string(), None, Limits::default()).unwrap();
    document.operations().next().unwrap()
}
fn header<'a>(request: &'a PreparedRequest, name: &str) -> Vec<&'a [u8]> {
    let named = |h: &&Header| h.name().eq_ignore_ascii_case(name);
    let headers = request.headers().iter().filter(named);
    headers.map(Header::value).collect()
}

#[test]
fn an_unquoted_yaml_version_is_the_edition() {
    let read = |text: &str| Document::parse(text, None, Limits::default());
    let of = |version: &str| format!("swagger: {version}\nhost: api.example\npaths: {{}}\n");
    let document = read(&of("2.0")).unwrap();
    assert_eq!(document.edition(), Ok(inspect::Edition::Swagger20));
    assert_eq!(
        document.root().get("swagger").unwrap().as_str(),
        Some("2.0")
    );
    for text in [
        of("2"),
        of("2.00"),
        of("+2.0"),
        r#"{"swagger": 2.0, "paths": {}}"#.into(),
    ] {
        assert!(read(&text).unwrap().edition().is_err(), "{text}");
    }
    for text in ["!!float 2.0", "*v"] {
        let text = format!("x-v: &v !!float 2.0\n{}", of(text));
        assert!(read(&text).unwrap().edition().is_err(), "{text}");
    }
    // An alias names the edition too, and leaves the scalar it points to a number.
    for text in [
        format!("x-v: &v 2.0\n{}", of("*v")),
        format!("{}x-v: *v\n", of("&v 2.0")),
    ] {
        let document = read(&text).unwrap();
        assert_eq!(document.edition(), Ok(inspect::Edition::Swagger20));
        assert_eq!(document.root().get("x-v").unwrap().as_str(), None, "{text}");
    }
    // Elsewhere the same text stays a number.
    let nested = read(&format!("{}x-a: {{swagger: 2.0}}\n", of("2.0"))).unwrap();
    let inner = nested.root().get("x-a").unwrap().get("swagger").unwrap();
    assert_eq!(inner.as_str(), None);
}

#[test]
fn a_scheme_is_read_in_any_case() {
    let op = operation(
        json!({"schemes": ["HTTPS", "Http"]}),
        json!({"responses": {}}),
    );
    let urls: Vec<_> = op.servers().unwrap().into_iter().map(|s| s.url).collect();
    assert_eq!(urls, ["https://api.example", "http://api.example"]);
    let request = op.request().server(0).prepare().unwrap();
    assert_eq!(request.target(), "https://api.example/items");
}

#[test]
fn responses_that_declare_nothing_leave_the_operation_callable() {
    for responses in [
        None,
        Some(json!({})),
        Some(json!({"2XX": {"description": "ok"}})),
        Some(json!({"x-note": 1})),
    ] {
        let declared = responses.map_or(json!({}), |responses| json!({"responses": responses}));
        let op = operation(json!({}), declared.clone());
        assert!(op.describe().unwrap().responses.is_empty(), "{declared}");
        assert!(op.request().prepare().is_ok(), "{declared}");
    }
    let malformed = operation(json!({}), json!({"responses": []}));
    let error = malformed.request().prepare().unwrap_err();
    assert_eq!(error.code(), Code::InvalidDeclaration);
}

#[test]
fn an_entry_that_is_no_media_type_governs_nothing_and_a_repeated_one_counts_once() {
    let body = json!([{"name": "b", "in": "body", "schema": {"type": "object"}}]);
    let reply = json!({"200": {"description": "ok", "schema": {}}});
    let types = json!(["json", "application/json", "Application/JSON"]);
    let op = operation(
        json!({}),
        json!({"consumes": types, "produces": types, "parameters": body, "responses": reply}),
    );
    let described = op.describe().unwrap();
    let listed = |media: &[inspect::MediaDescription]| {
        media
            .iter()
            .map(|m| m.media_type.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(&described.responses[0].media), ["application/json"]);
    let declared = described.request_body.unwrap();
    assert_eq!(listed(&declared.media), ["application/json"]);
    let request = op.request().json(&json!({"a": 1})).prepare().unwrap();
    assert_eq!(header(&request, "content-type"), [b"application/json"]);
    // The list is not empty, so it does not leave the media type open.
    let op = operation(
        json!({}),
        json!({"consumes": ["json"], "parameters": body, "responses": reply}),
    );
    assert!(op.request().json(&json!({"a": 1})).prepare().is_err());
    assert!(op.request().prepare().is_ok());
    // The caller's choice stands for the one entry, in a body and in a form, not for one of two.
    let request = op
        .request()
        .json(&json!({"a": 1}))
        .media("application/json");
    let request = request.prepare().unwrap();
    assert_eq!(header(&request, "content-type"), [b"application/json"]);
    let form = |consumes: Json| {
        let field = json!([{"name": "a", "in": "formData", "type": "string"}]);
        operation(
            json!({}),
            json!({"consumes": consumes, "parameters": field}),
        )
    };
    let urlencoded = "application/x-www-form-urlencoded";
    let send = |op: Operation| {
        let form = json!({"a": "b"});
        op.request().form(&form).media(urlencoded).prepare()
    };
    let request = send(form(json!(["form"]))).unwrap();
    assert_eq!(request.body().unwrap().as_ref(), b"a=b");
    let request = send(form(json!(["form", "form"]))).unwrap();
    assert_eq!(request.body().unwrap().as_ref(), b"a=b");
    assert!(send(form(json!(["form", "other"]))).is_err());
}

#[test]
fn an_optional_parameter_without_a_known_type_only_refuses_a_value() {
    for ty in [json!({}), json!({"type": "date"}), json!({"type": 3})] {
        for required in [false, true] {
            let mut parameter = json!({"name": "q", "in": "query", "required": required});
            parameter
                .as_object_mut()
                .unwrap()
                .extend(ty.as_object().unwrap().clone());
            let op = operation(
                json!({}),
                json!({"parameters": [parameter], "responses": {}}),
            );
            let without = op.request().prepare();
            let given = op
                .request()
                .parameter(ParameterLocation::Query, "q", &"a")
                .prepare()
                .unwrap_err();
            if required {
                assert_eq!(without.unwrap_err().code(), Code::InvalidDeclaration);
                assert_eq!(given.code(), Code::InvalidDeclaration);
            } else {
                assert_eq!(without.unwrap().target(), "https://api.example/items");
                assert_eq!(given.code(), Code::UnsupportedParameter);
            }
        }
    }
    // Swagger 2.0 defines `file`, only in formData.
    let file = json!({"parameters": [{"name": "q", "in": "query", "type": "file"}]});
    let error = operation(json!({}), file).request().prepare().unwrap_err();
    assert_eq!(error.code(), Code::InvalidDeclaration);
}

#[test]
fn an_api_key_outside_query_and_header_disables_only_its_alternative() {
    for location in ["cookie", "body"] {
        let op = operation(
            json!({"securityDefinitions": {
                "odd": {"type": "apiKey", "in": location, "name": "sid"},
                "key": {"type": "apiKey", "in": "header", "name": "X-Key"}}}),
            json!({"security": [{"odd": []}, {"key": []}], "responses": {}}),
        );
        let key = || Credential::api_key("SECRET", vec![ORIGIN.into()]);
        let request = op.request().security(1).credential("key", key());
        assert_eq!(header(&request.prepare().unwrap(), "x-key"), [b"SECRET"]);
        let refused = op.request().security(0).credential("odd", key()).prepare();
        assert_eq!(refused.unwrap_err().code(), Code::UnsupportedSecurity);
    }
}

/// An operation with an `Authorization` header parameter beside a login that takes its field.
fn login(scheme: Json, required: bool) -> Operation {
    operation(
        json!({"securityDefinitions": {"login": scheme}, "security": [{"login": []}]}),
        json!({"parameters": [{"name": "authorization", "in": "header", "type": "string",
            "required": required}], "responses": {}}),
    )
}

#[test]
fn an_authorization_parameter_and_a_login_send_one_field() {
    let oauth = json!({"type": "oauth2", "flow": "password",
        "tokenUrl": "https://auth.example/token", "scopes": {}});
    let origins = || vec![ORIGIN.to_owned()];
    for (scheme, credential, text) in [
        (
            json!({"type": "basic"}),
            Credential::basic("u", "p", origins()),
            "Basic dTpw",
        ),
        (
            oauth,
            Credential::bearer("token", origins()),
            "Bearer token",
        ),
    ] {
        for required in [false, true] {
            let op = login(scheme.clone(), required);
            // The credential fills the parameter.
            let request = op.request().credential("login", credential.clone());
            let request = request.prepare().unwrap();
            assert_eq!(header(&request, "authorization"), [text.as_bytes()]);
            assert_eq!(request.credential_schemes(), ["login"]);
            let sensitive = |h: &Header| h.name() == "authorization" && h.is_sensitive();
            assert!(request.headers().iter().any(sensitive));
            // A supplied value takes the credential's place, whether or not one is held.
            for held in [false, true] {
                let name = "Authorization";
                let mut request =
                    op.request()
                        .parameter(ParameterLocation::Header, name, &"Custom x");
                if held {
                    request = request.credential("login", credential.clone());
                }
                let request = request.prepare().unwrap();
                assert_eq!(header(&request, "authorization"), [b"Custom x"]);
                assert_eq!(request.credential_schemes(), ["login"]);
            }
            // Neither one leaves the login unmet, and no other login's credential stands in.
            let error = op.request().prepare().unwrap_err();
            assert_eq!(error.code(), Code::MissingCredential);
            // An API key is not what the scheme takes.
            let key = Credential::api_key("SECRET", origins());
            let error = op.request().credential("login", key).prepare().unwrap_err();
            assert_eq!(error.code(), Code::InvalidCredential);
            assert!(matches!(
                error.reason(),
                Some(DiagnosticReason::Credential(CredentialReason::WrongKind))
            ));
        }
    }
}

#[test]
fn only_the_elected_logins_credential_fills_the_shared_field() {
    let schemes = json!({"basic": {"type": "basic"},
        "oauth": {"type": "oauth2", "flow": "implicit", "scopes": {},
            "authorizationUrl": "https://auth.example/"},
        "one": {"type": "apiKey", "in": "header", "name": "X-Key"},
        "two": {"type": "apiKey", "in": "header", "name": "X-Key"}});
    let origins = || vec![ORIGIN.to_owned()];
    for (names, field, credentials) in [
        (
            ["basic", "oauth"],
            "Authorization",
            [
                Credential::basic("u", "p", origins()),
                Credential::bearer("t", origins()),
            ],
        ),
        (
            ["one", "two"],
            "X-Key",
            [
                Credential::api_key("1", origins()),
                Credential::api_key("2", origins()),
            ],
        ),
    ] {
        let op = operation(
            json!({"securityDefinitions": schemes}),
            json!({"security": [{(names[0]): []}, {(names[1]): []}], "responses": {},
                "parameters": [{"name": field, "in": "header", "type": "string", "required": true}]}),
        );
        for elected in [0, 1] {
            let both = (0..2).fold(op.request().security(elected), |request, i| {
                request.credential(names[i], credentials[i].clone())
            });
            assert_eq!(
                both.prepare().unwrap().credential_schemes(),
                [names[elected]]
            );
            let other = 1 - elected;
            let request = op.request().security(elected);
            let request = request.credential(names[other], credentials[other].clone());
            let error = request.prepare().unwrap_err();
            assert_eq!(error.code(), Code::MissingCredential, "{names:?} {elected}");
        }
    }
}

/// Whoever writes a value never gets a stored credential sent in its place. Swagger 2.0 has no
/// undefined value, so `null` and `[]` are values that cannot be sent. OpenAPI 3.x leaves them
/// out, and the elected login fills the field.
#[test]
fn a_supplied_value_that_cannot_be_sent_is_not_replaced_by_the_elected_credential() {
    let origins = || vec![ORIGIN.to_owned()];
    let key = |location| json!({"type": "apiKey", "in": location, "name": "X-Key"});
    let held = || Credential::api_key("held", origins());
    let header = ParameterLocation::Header;
    let query = ParameterLocation::Query;
    let basic = Credential::basic("u", "held", origins());
    for (scheme, credential, location, name) in [
        (key("header"), held(), header, "X-Key"),
        (key("query"), held(), query, "X-Key"),
        (json!({"type": "basic"}), basic, header, "Authorization"),
    ] {
        let place = if location == query { "query" } else { "header" };
        for (ty, required) in [("string", true), ("string", false), ("array", true)] {
            let mut parameter =
                json!({"name": name, "in": place, "type": ty, "required": required});
            if ty == "array" {
                parameter["items"] = json!({"type": "string"});
            }
            let op = operation(
                json!({"securityDefinitions": {"login": scheme}, "security": [{"login": []}]}),
                json!({"parameters": [parameter], "responses": {}}),
            );
            let request = || op.request().credential("login", credential.clone());
            assert!(request().prepare().is_ok(), "{place} {name} {ty}");
            for value in [json!(null), json!([])] {
                let error = request().parameter(location, name, &value).prepare();
                let error = error.unwrap_err();
                let context = format!("{place} {name} {ty} {required} {value}");
                assert_eq!(error.code(), Code::UnsupportedValue, "{context}");
            }
        }
    }
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        for (place, location) in [("header", header), ("query", query)] {
            for required in [false, true] {
                let doc = json!({"openapi": version, "servers": [{"url": ORIGIN}],
                    "components": {"securitySchemes": {"login": key(place)}},
                    "security": [{"login": []}],
                    "paths": {"/": {"get": {"responses": {"200": {"description": "ok"}},
                        "parameters": [{"name": "X-Key", "in": place, "required": required,
                            "schema": {}}]}}}});
                let doc = Document::parse(doc.to_string(), None, Limits::default()).unwrap();
                let op = doc.operations().next().unwrap();
                for value in [json!(null), json!([])] {
                    let request = op.request().credential("login", held());
                    let request = request.parameter(location, "X-Key", &value).prepare();
                    let request = request.unwrap();
                    let context = format!("{version} {place} {required} {value}");
                    let sent = if location == query {
                        request.target().ends_with("/?X-Key=held")
                    } else {
                        let mut all = request.headers().iter();
                        all.any(|h| h.name() == "X-Key" && h.value() == b"held")
                    };
                    assert!(sent, "{context}");
                }
            }
        }
    }
}

/// A required parameter says that its field needs a value, not that a held credential may be
/// used. The alternatives here have no scheme with the field, so only the caller's value fills it.
#[test]
fn a_required_parameter_takes_no_credential_outside_the_elected_alternative() {
    let origins = || vec![ORIGIN.to_owned()];
    let key = |location, name| json!({"type": "apiKey", "in": location, "name": name});
    for version in ["2.0", "3.0.4", "3.1.2", "3.2.1"] {
        let swagger = version == "2.0";
        let mut fields = vec![
            (
                key("header", "X-Key"),
                Credential::api_key("held", origins()),
            ),
            (key("query", "key"), Credential::api_key("held", origins())),
        ];
        if swagger {
            let basic = json!({"type": "basic"});
            fields.push((basic, Credential::basic("u", "held", origins())));
        }
        for (scheme, credential) in fields {
            let name = scheme.get("name").and_then(|v| v.as_str());
            let name = name.unwrap_or("Authorization");
            let query = scheme.get("in") == Some(&json!("query"));
            let location = if query { "query" } else { "header" };
            let mut parameter = json!({"name": name, "in": location, "required": true});
            let schemes = json!({"login": scheme, "far": key("header", "X-Far")});
            let mut doc = json!({"security": [{"login": []}, {}, {"far": []}]});
            if swagger {
                parameter["type"] = json!("string");
                doc["swagger"] = json!(version);
                doc["host"] = json!("api.example");
                doc["schemes"] = json!(["https"]);
                doc["securityDefinitions"] = schemes;
            } else {
                parameter["schema"] = json!({"type": "string"});
                doc["openapi"] = json!(version);
                doc["servers"] = json!([{"url": ORIGIN}]);
                doc["components"] = json!({"securitySchemes": schemes});
            }
            doc["paths"] = json!({"/": {"get": {"parameters": [parameter],
                "responses": {"200": {"description": "ok"}}}}});
            let doc = Document::parse(doc.to_string(), None, Limits::default()).unwrap();
            let op = doc.operations().next().unwrap();
            let unelected = || {
                op.request()
                    .credential("login", credential.clone())
                    .credential("far", Credential::api_key("far", origins()))
            };
            let request = |elected| unelected().security(elected);
            // Without an election, or with one that names none, that is what the caller must
            // correct: electing the login fills the parameter.
            for (request, code) in [
                (unelected(), Code::AmbiguousSelection),
                (request(3), Code::InvalidSelection),
            ] {
                let error = request.prepare().unwrap_err();
                assert_eq!(error.code(), code, "{version} {name}");
            }
            let sent = request(0).prepare().unwrap();
            assert_eq!(sent.credential_schemes(), ["login"], "{version} {name}");
            for elected in [1, 2] {
                let error = request(elected).prepare().unwrap_err();
                assert_eq!(
                    error.code(),
                    Code::MissingInput,
                    "{version} {name} {elected}"
                );
                let place = if query {
                    ParameterLocation::Query
                } else {
                    ParameterLocation::Header
                };
                let own = request(elected).parameter(place, name, &"own");
                let own = own.prepare().unwrap();
                let sent = if query {
                    own.target().ends_with("/?key=own")
                } else {
                    let mut all = own.headers().iter();
                    all.any(|h| h.name() == name && h.value() == b"own")
                };
                assert!(sent, "{version} {name} {elected}");
            }
        }
    }
}

#[test]
fn the_content_fills_a_required_content_type_parameter() {
    let op = |name: &str| {
        operation(
            json!({}),
            json!({"consumes": ["application/json"], "responses": {}, "parameters": [
                {"name": name, "in": "header", "type": "string", "required": true},
                {"name": "b", "in": "body", "schema": {"type": "object"}}]}),
        )
    };
    for name in ["Content-Type", "content-type"] {
        let request = op(name).request().json(&json!({"a": 1})).prepare().unwrap();
        assert_eq!(header(&request, "content-type"), [b"application/json"]);
        // Without content only the caller's value fills it, and that value goes as given.
        let error = op(name).request().prepare().unwrap_err();
        assert_eq!(error.code(), Code::MissingInput);
        let location = error.location().unwrap();
        assert_eq!(location.pointer, "/paths/~1items/post/parameters/0");
        let given = |request: RequestBuilder| {
            request.parameter(ParameterLocation::Header, "Content-Type", &"text/x-given")
        };
        let request = given(op(name).request()).prepare().unwrap();
        assert_eq!(header(&request, "content-type"), [b"text/x-given"]);
        // Two fields of that name are never sent.
        let both = given(op(name).request().json(&json!({"a": 1})));
        assert_eq!(both.prepare().unwrap_err().code(), Code::InvalidHeader);
    }
    // Another required header is still the caller's to give.
    let error = op("X-Type").request().json(&json!({})).prepare();
    assert_eq!(error.unwrap_err().code(), Code::MissingInput);
}

#[test]
fn a_login_without_scopes_takes_a_given_token() {
    let op = operation(
        json!({"securityDefinitions": {"login": {"type": "oauth2", "flow": "implicit",
            "authorizationUrl": "https://auth.example/"}}, "security": [{"login": []}]}),
        json!({"responses": {}}),
    );
    assert!(op.describe().is_ok());
    let token = Credential::bearer("token", vec![ORIGIN.into()]);
    let request = op.request().credential("login", token).prepare().unwrap();
    assert_eq!(header(&request, "authorization"), [b"Bearer token"]);
    let error = op.request().prepare().unwrap_err();
    assert_eq!(error.code(), Code::MissingCredential);
}
