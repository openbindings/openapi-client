//! OpenAPI 3.2 multipart bodies given as a list, and content nested in one part or field.
use dynamic_openapi_client::{
    ArrayFormat, Diagnostic, Document, Limits, ParameterLocation, RequestBuilder, diagnostics::*,
    exact::Value, form::*,
};
use serde_json::json;

fn exact(value: serde_json::Value) -> Value {
    Value::from_serializable(&value, Limits::default()).unwrap()
}
fn parts(values: serde_json::Value) -> Vec<Part<'static>> {
    let values = values.as_array().unwrap().iter();
    values
        .map(|value| Part::value(exact(value.clone())))
        .collect()
}
fn field(name: &'static str, value: serde_json::Value) -> FormField<'static> {
    FormField::exact(name, exact(value)).named_properties()
}
/// The Content-Type and the body, with the two generated boundaries written `B` and `I`.
fn within(
    limits: Limits,
    version: &str,
    content: serde_json::Value,
    body: impl FnOnce(RequestBuilder) -> RequestBuilder,
) -> Result<(String, String), Diagnostic> {
    let spec = json!({
        "openapi": version,
        "servers": [{"url": "https://api.example"}],
        "paths": {"/": {"post": {"operationId": "send", "requestBody": {"content": content}}}},
        "components": {"headers": {"Kind": {"required": true, "schema": {"type": "string"}}}}
    });
    let document = Document::parse(spec.to_string(), None, limits).unwrap();
    let request = body(document.operation_id("send").unwrap().request()).prepare()?;
    let read = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .replace("openapi-boundary-0000000000000000", "B")
            .replace("openapi-inner-0000000000000000", "I")
    };
    let mut headers = request.headers().iter();
    let media = headers.find(|h| h.name().eq_ignore_ascii_case("content-type"));
    Ok((read(media.unwrap().value()), read(request.body().unwrap())))
}
fn send(
    content: serde_json::Value,
    body: impl FnOnce(RequestBuilder) -> RequestBuilder,
) -> Result<(String, String), Diagnostic> {
    within(Limits::default(), "3.2.0", content, body)
}
fn mixed(declared: serde_json::Value, values: serde_json::Value) -> Result<String, Diagnostic> {
    let content = json!({"multipart/mixed": declared});
    let (media, body) = send(content, |r| r.multipart(parts(values)))?;
    assert_eq!(media, "multipart/mixed; boundary=B");
    Ok(body)
}
fn reason(error: &Diagnostic) -> Option<FormReason> {
    match error.reason() {
        Some(DiagnosticReason::Form(reason)) => Some(*reason),
        _ => None,
    }
}
/// The body of parts with these header lines and contents.
fn wire(parts: &[(&str, &str)]) -> String {
    let mut body = String::new();
    for (headers, content) in parts {
        body += &format!("--B\r\n{headers}\r\n\r\n{content}\r\n");
    }
    body + "--B--\r\n"
}
const JSON: &str = "Content-Type: application/json";
const TEXT: &str = "Content-Type: text/plain";
const FORM: &str = "application/x-www-form-urlencoded";

#[test]
fn unnamed_parts_take_the_entry_and_the_schemas_at_their_positions() {
    // A media type of each part from its schema, then from its entry.
    let schemas = json!({"schema": {
        "type": "array",
        "prefixItems": [{"type": "string"}, {"type": "integer"}, {}],
        "items": {"type": "object"}
    }});
    assert_eq!(
        mixed(schemas, json!(["a", 2, "YWI=", {"n": 1}])).unwrap(),
        wire(&[
            (TEXT, "a"),
            (TEXT, "2"),
            ("Content-Type: application/octet-stream", "ab"),
            (JSON, r#"{"n":1}"#),
        ])
    );
    let entries = json!({
        "prefixEncoding": [{"contentType": "text/plain"}],
        "itemEncoding": {"contentType": "application/json"}
    });
    // An array is one part, and a null under JSON is JSON.
    assert_eq!(
        mixed(entries, json!(["a", [1, 2], null])).unwrap(),
        wire(&[(TEXT, "a"), (JSON, "[1,2]"), (JSON, "null")])
    );
    // Without a declaration the value's JSON type decides.
    assert_eq!(
        mixed(json!({}), json!(["a", true, [1]])).unwrap(),
        wire(&[(TEXT, "a"), (TEXT, "true"), (JSON, "[1]")])
    );
}

#[test]
fn an_item_schema_describes_every_part_beside_its_position() {
    let every = json!({"itemSchema": {"type": "string", "contentEncoding": "base64"}});
    let coded = "Content-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64";
    assert_eq!(
        mixed(every, json!(["AAE=", "AQ=="])).unwrap(),
        wire(&[(coded, "AAE="), (coded, "AQ==")])
    );
    let both = json!({
        "schema": {"prefixItems": [{"type": ["string", "object"]}]},
        "itemSchema": {"type": ["string", "null"]}
    });
    assert_eq!(mixed(both, json!(["a"])).unwrap(), wire(&[(TEXT, "a")]));
}

#[test]
fn an_unnamed_part_is_never_left_out() {
    for (declared, values) in [
        (
            json!({"itemEncoding": {"contentType": "text/plain"}}),
            json!(["a", null]),
        ),
        (json!({}), json!([null])),
        (json!({"itemSchema": {"type": "null"}}), json!([null])),
        (json!({"itemSchema": {}}), json!([null])),
    ] {
        assert!(mixed(declared.clone(), values).is_err(), "{declared}");
    }
    let error = mixed(json!({}), json!([])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::EmptyMultipart));
    let error = mixed(json!({}), json!([1, null])).unwrap_err();
    assert_eq!(error.context(), Some(&DiagnosticContext::Part { index: 1 }));
    // An entry without a part says nothing.
    let unused = json!({"prefixEncoding": [
        {"contentType": "application/json"}, {"contentType": "image/*"}
    ]});
    assert_eq!(mixed(unused, json!([1])).unwrap(), wire(&[(JSON, "1")]));
}

#[test]
fn a_part_elects_its_media_type_from_a_list_or_range() {
    let content = json!({r#"multipart/related; type="text/html""#: {
        "prefixEncoding": [{"contentType": "text/html"}],
        "itemEncoding": {"contentType": "text/css,text/javascript"}
    }});
    let part = |text: &str| Part::value(exact(json!(text)));
    let (media, body) = send(content.clone(), |r| {
        r.multipart([
            part("<p>"),
            part("f()").media_type("text/javascript"),
            part("p{}").media_type("text/css"),
        ])
    })
    .unwrap();
    assert_eq!(media, r#"multipart/related; type="text/html"; boundary=B"#);
    assert_eq!(
        body,
        wire(&[
            ("Content-Type: text/html", "<p>"),
            ("Content-Type: text/javascript", "f()"),
            ("Content-Type: text/css", "p{}"),
        ])
    );
    let error = send(content.clone(), |r| r.multipart([part("<p>"), part("f()")])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::PartMediaRequired));
    let wrong = part("<p>").media_type("text/css");
    let error = send(content, |r| r.multipart([wrong])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::PartMediaMismatch));
}

#[test]
fn text_outside_form_data_names_its_charset() {
    let text = |media: &str| json!({"itemEncoding": {"contentType": media}});
    for media in ["text/plain", "text/xml", "text/xml-external-parsed-entity"] {
        assert_eq!(
            mixed(text(media), json!(["é", "e"])).unwrap(),
            wire(&[
                (&format!("Content-Type: {media}; charset=utf-8"), "é"),
                (&format!("Content-Type: {media}"), "e"),
            ])
        );
    }
    let labelled = "text/html; charset=utf-8";
    assert_eq!(
        mixed(text(labelled), json!(["é"])).unwrap(),
        wire(&[(&format!("Content-Type: {labelled}"), "é")])
    );
    let error = mixed(text("text/html"), json!(["é"])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::UnsupportedCoding));
    // RFC 7578 gives form data UTF-8.
    let (_, body) = send(json!({"multipart/form-data": {}}), |r| {
        r.form_items([field("a", json!("é"))])
    })
    .unwrap();
    assert!(body.contains("Content-Type: text/plain\r\n\r\né"), "{body}");
}

#[test]
fn a_list_and_named_fields_each_need_their_own_media_type() {
    for (media, version) in [
        ("multipart/form-data", "3.2.0"),
        ("application/json", "3.2.0"),
        ("multipart/mixed", "3.1.1"),
        ("multipart/mixed", "3.0.3"),
    ] {
        let list = |r: RequestBuilder| r.media(media).multipart(parts(json!([1])));
        let error = within(Limits::default(), version, json!({media: {}}), list).unwrap_err();
        let expected = Some(FormReason::StructuredMultipart);
        assert_eq!(reason(&error), expected, "{media} {version}");
    }
    let items = |r: RequestBuilder| r.form_items([field("a", json!("x"))]);
    let named = |r: RequestBuilder| r.form_fields([field("a", json!("x"))]);
    assert!(send(json!({"multipart/mixed": {}}), items).is_err());
    assert!(send(json!({"multipart/mixed": {}}), named).is_err());
    let form = json!({"multipart/form-data": {}});
    assert!(within(Limits::default(), "3.1.1", form, items).is_err());

    let fixed = json!({"multipart/mixed; boundary=x": {}});
    let error = send(fixed, |r| r.multipart(parts(json!([1])))).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::FramingConflict));
    let both = json!({"encoding": {}, "itemEncoding": {}});
    let error = mixed(both, json!([1])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::ConflictingEncodings));
    for malformed in [
        json!({"prefixEncoding": {}}),
        json!({"itemEncoding": []}),
        json!({"prefixEncoding": [1]}),
    ] {
        let error = mixed(malformed, json!([1])).unwrap_err();
        assert_eq!(error.code(), Code::InvalidDeclaration);
    }
}

fn named(name: &str, media: &str) -> String {
    format!("Content-Disposition: form-data; name=\"{name}\"\r\nContent-Type: {media}")
}

#[test]
fn form_data_as_a_list_keeps_order_and_repeats() {
    let form = |declared: serde_json::Value, fields: Vec<FormField<'static>>| {
        let content = json!({"multipart/form-data": declared});
        send(content, |r| r.form_items(fields)).map(|(media, body)| {
            assert_eq!(media, "multipart/form-data; boundary=B");
            body
        })
    };
    let fields = vec![
        field("b", json!("1")),
        field("a", json!({"n": 1})),
        field("b", json!("2")),
    ];
    assert_eq!(
        form(json!({}), fields).unwrap(),
        wire(&[
            (&named("b", "text/plain"), "1"),
            (&named("a", "application/json"), r#"{"n":1}"#),
            (&named("b", "text/plain"), "2"),
        ])
    );
    // The entry stands at the position, and an array or a null is one part under JSON.
    let json_first = json!({"prefixEncoding": [{"contentType": "application/json"}]});
    let fields = vec![field("a", json!(null)), field("tags", json!(["x", "y"]))];
    assert_eq!(
        form(json_first, fields).unwrap(),
        wire(&[
            (&named("a", "application/json"), "null"),
            (&named("tags", "application/json"), r#"["x","y"]"#),
        ])
    );
    // The schemas are those of the member in the schemas of the position.
    let described = json!({"schema": {
        "prefixItems": [{"properties": {"a": {}}}],
        "items": {"properties": {"a": {"type": "string"}}}
    }});
    let fields = vec![field("a", json!("YWI=")), field("a", json!("YWI="))];
    let file = "Content-Disposition: form-data; name=\"a\"; filename=\"blob\"\r\n\
                Content-Type: application/octet-stream";
    assert_eq!(
        form(described, fields).unwrap(),
        wire(&[(file, "ab"), (&named("a", "text/plain"), "YWI=")])
    );
    let octets = json!({"prefixEncoding": [{}, {"contentType": "application/octet-stream"}]});
    let file = FormField::part("file", Part::value(exact(json!("YWI="))).filename("a.bin"));
    let body = form(octets, vec![field("a", json!("1")), file]).unwrap();
    assert!(body.contains("name=\"file\"; filename=\"a.bin\""), "{body}");

    let error = form(json!({}), vec![field("a", json!(null))]).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::ValueShape));
    let error = form(json!({}), vec![]).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::EmptyMultipart));
}

#[test]
fn a_style_must_write_one_list_item_as_one_part() {
    let form = |encoding: serde_json::Value, value: serde_json::Value| {
        let declared = json!({"multipart/form-data": {"prefixEncoding": [encoding]}});
        send(declared, |r| r.form_items([field("tags", value)])).map(|(_, body)| body)
    };
    assert_eq!(
        form(
            json!({"style": "form", "explode": false}),
            json!(["x", "y"])
        )
        .unwrap(),
        wire(&[("Content-Disposition: form-data; name=\"tags\"", "x,y")])
    );
    for value in [
        json!(["x", "y"]),
        json!({"tag": "x"}),
        json!([]),
        json!(null),
    ] {
        let error = form(json!({"style": "form"}), value).unwrap_err();
        assert_eq!(reason(&error), Some(FormReason::ItemPair));
    }
}

#[test]
fn named_fields_are_an_object_whatever_describes_positions() {
    for declared in [
        json!({"prefixEncoding": [{"contentType": "application/json"}]}),
        json!({"itemEncoding": {"contentType": "application/json"}, "schema": {"type": "array"}}),
        json!({"itemSchema": {"type": "number"}}),
    ] {
        let (_, body) = send(json!({"multipart/form-data": declared}), |r| {
            r.form_fields([field("name", json!("file"))])
        })
        .unwrap();
        assert_eq!(body, wire(&[(&named("name", "text/plain"), "file")]));
    }
}

fn kind(required: bool) -> serde_json::Value {
    json!({"itemEncoding": {
        "contentType": "application/json",
        "headers": {"X-Kind": {"required": required, "schema": {"type": "string"}}}
    }})
}

#[test]
fn an_unnamed_part_sends_the_values_of_its_declared_headers() {
    let part = |n: u8| Part::value(exact(json!(n)));
    let with = |declared: serde_json::Value, part: Part<'static>| {
        let content = json!({"multipart/mixed": declared});
        send(content, |r| r.multipart([part])).map(|(_, body)| body)
    };
    let sent = send(json!({"multipart/mixed": kind(false)}), |r| {
        r.multipart([part(1), part(2).header("x-kind", exact(json!("b")))])
    });
    assert_eq!(
        sent.unwrap().1,
        wire(&[(JSON, "1"), (&format!("{JSON}\r\nX-Kind: b"), "2")])
    );
    // Required, also through a reference, and undefined values.
    let referenced = json!({"itemEncoding": {"headers": {
        "X-Kind": {"$ref": "#/components/headers/Kind"}
    }}});
    for declared in [kind(true), referenced] {
        for part in [part(1), part(1).header("X-Kind", exact(json!(null)))] {
            let error = with(declared.clone(), part).unwrap_err();
            assert_eq!(error.code(), Code::MissingInput);
        }
    }
    let undefined = part(1).header("X-Kind", exact(json!(null)));
    assert_eq!(with(kind(false), undefined).unwrap(), wire(&[(JSON, "1")]));

    let text = |name: &'static str| part(1).header(name, exact(json!("a")));
    let twins = json!({"itemEncoding": {"headers": {
        "X-Kind": {"schema": {}}, "x-kind": {"schema": {}}
    }}});
    let framing = Some(FormReason::FramingConflict);
    let undeclared = Some(FormReason::UndeclaredHeader);
    let twice = text("X-Kind").header("x-KIND", exact(json!("b")));
    for (declared, part, expected) in [
        (kind(false), text("X-Other"), undeclared),
        (json!({}), text("X-Kind"), undeclared),
        (kind(false), text("Content-Type"), framing),
        (kind(false), text("content-transfer-encoding"), framing),
        (kind(false), twice, Some(FormReason::DuplicateMetadata)),
        (twins, text("X-Kind"), None),
    ] {
        let error = with(declared, part).unwrap_err();
        assert_eq!(reason(&error), expected);
    }
    // The representation settles these two, required or not.
    let settled = json!({"itemEncoding": {"contentType": "application/json", "headers": {
        "Content-Type": {"required": true, "schema": {"type": "string"}},
        "Content-Transfer-Encoding": {"required": true, "schema": {"type": "string"}}
    }}});
    assert_eq!(with(settled, part(1)).unwrap(), wire(&[(JSON, "1")]));
}

/// A part header and a header parameter with one declaration write one text.
#[test]
fn a_part_header_is_written_as_a_header_parameter() {
    let plain = json!({"schema": {}});
    let exploded = json!({"schema": {}, "explode": true});
    let content = |media: &str| json!({"content": {media: {}}});
    let (as_json, as_text) = (content("application/json"), content("text/plain"));
    let object = json!({"a": 1, "b": 2});
    for (declared, value, expected) in [
        (&plain, json!("a b"), Some("a b")),
        (&plain, json!("100%"), Some("100%")),
        (&plain, json!(1.5), Some("1.5")),
        (&plain, json!(false), Some("false")),
        (&plain, json!(["a", 1]), Some("a,1")),
        (&plain, object.clone(), Some("a,1,b,2")),
        (&exploded, object.clone(), Some("a=1,b=2")),
        (&as_json, object, Some(r#"{"a":1,"b":2}"#)),
        (&as_text, json!("a"), Some("a")),
        (&content("image/png"), json!("a"), None),
        (&as_json, json!({"a": "é"}), None),
        (&plain, json!(["a,b"]), None),
        (&plain, json!({"a": "b=c"}), None),
        (&plain, json!([["a"]]), None),
        (&plain, json!("a\r\nX-Other: b"), None),
        (&plain, json!(" a"), None),
        (&plain, json!("a\t"), None),
        (&plain, json!("é"), None),
        (&json!({"schema": {}, "style": "form"}), json!("a"), None),
        (&json!({}), json!("a"), None),
    ] {
        let entry = json!({"headers": {"X-Kind": declared}});
        let body = json!({"multipart/mixed": {"itemEncoding": entry}});
        let part = Part::value(exact(json!(1))).header("X-Kind", exact(value.clone()));
        let part = send(body, |r| r.multipart([part]));
        let Some(expected) = expected else {
            assert!(part.is_err(), "{declared} {value}");
            continue;
        };
        let line = format!("{TEXT}\r\nX-Kind: {expected}");
        assert_eq!(part.unwrap().1, wire(&[(&line, "1")]));

        let mut parameter = declared.clone();
        parameter["in"] = json!("header");
        parameter["name"] = json!("X-Kind");
        let spec = json!({
            "openapi": "3.2.0",
            "servers": [{"url": "https://api.example"}],
            "paths": {"/": {"get": {"operationId": "send", "parameters": [parameter]}}}
        });
        let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
        let operation = document.operation_id("send").unwrap();
        let request = (operation.request())
            .parameter(ParameterLocation::Header, "X-Kind", &value)
            .prepare()
            .unwrap();
        let mut headers = request.headers().iter();
        let sent = headers.find(|h| h.name() == "X-Kind").unwrap();
        assert_eq!(sent.value(), expected.as_bytes(), "{declared} {value}");
    }
}

#[test]
fn form_data_takes_no_header_and_an_unnamed_part_no_file_name() {
    let entry = json!({"headers": {"X-Kind": {"schema": {}}}});
    let part = |value| Part::value(exact(value)).header("X-Kind", exact(json!("a")));
    let (form, url) = ("multipart/form-data", "application/x-www-form-urlencoded");
    let by_name = |media: &str| json!({media: {"encoding": {"a": entry}}});
    let by_position = json!({form: {"itemEncoding": entry}});
    let mut refused = Vec::new();
    // A null and an empty array give no part, and still lose no header without a word.
    for value in [json!("1"), json!(null), json!([]), json!([1, 2])] {
        let field = FormField::part("a", part(value));
        for media in [form, url] {
            refused.push(send(by_name(media), |r| r.form_fields([field.clone()])));
        }
        refused.push(send(by_position.clone(), |r| r.form_items([field.clone()])));
        for nested in [
            Part::form_fields(vec![field.clone()]),
            Part::form_items(vec![field.clone()]),
        ] {
            let outer = json!({"multipart/mixed": {"itemEncoding": {
                "contentType": form, "encoding": {"a": entry}
            }}});
            refused.push(send(outer, |r| r.multipart([nested])));
        }
    }
    let several = FormField::owned_parts("a", vec![Part::value(exact(json!(1))), part(json!(2))]);
    refused.push(send(by_name(form), |r| r.form_fields([several])));
    for result in refused {
        let error = result.unwrap_err();
        assert_eq!(reason(&error), Some(FormReason::FramingConflict));
    }
    let file = Part::bytes(b"a").filename("a.bin");
    let error = send(json!({"multipart/mixed": {}}), |r| r.multipart([file])).unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::ValueShape));
    // No file name is made up either.
    let binary = json!({"itemEncoding": {"contentType": "image/png"}});
    assert_eq!(
        mixed(binary, json!(["YWI="])).unwrap(),
        wire(&[("Content-Type: image/png", "ab")])
    );
}

const INNER: &str = "multipart/mixed; boundary=I";
fn inner(parts: &[(&str, &str)]) -> String {
    wire(parts).replace("--B", "--I")
}
fn image() -> Part<'static> {
    Part::value(exact(json!("YWI="))).media_type("image/png")
}

#[test]
fn a_part_holds_nested_unnamed_parts() {
    let entry = json!({"contentType": "multipart/mixed", "prefixEncoding": [
        {"contentType": "application/json"}, {"contentType": "image/*"}
    ], "itemEncoding": {"headers": {"X-Kind": {"schema": {}}}}});
    let content = json!({"multipart/form-data": {"encoding": {"file": entry}}});
    let nested = Part::multipart(vec![
        Part::value(exact(json!(1))),
        image(),
        Part::value(exact(json!("é"))).header("X-Kind", exact(json!("k"))),
    ]);
    let (_, body) = send(content.clone(), |r| {
        r.form_fields([FormField::part("file", nested).named_properties()])
    })
    .unwrap();
    let text = format!("{TEXT}; charset=utf-8\r\nX-Kind: k");
    let parts = inner(&[(JSON, "1"), ("Content-Type: image/png", "ab"), (&text, "é")]);
    assert_eq!(body, wire(&[(&named("file", INNER), &parts)]));
    // A plain value makes no choice, so it needs none.
    let plain = |value| send(content.clone(), |r| r.form_fields([field("file", value)]));
    let (one, two) = (inner(&[(JSON, "1")]), inner(&[(JSON, "2")]));
    assert_eq!(
        plain(json!([[1], [2]])).unwrap().1,
        wire(&[(&named("file", INNER), &one), (&named("file", INNER), &two),])
    );
    for (value, expected) in [
        (json!([[1, "YWI="]]), FormReason::PartMediaRequired),
        (json!([1]), FormReason::ValueShape),
        (json!([[]]), FormReason::EmptyMultipart),
    ] {
        assert_eq!(reason(&plain(value).unwrap_err()), Some(expected));
    }
    // An unnamed part nests in the same way.
    let positions = json!({"itemEncoding": {
        "contentType": "multipart/mixed", "itemEncoding": {"contentType": "application/json"}
    }});
    let outer = format!("Content-Type: {INNER}");
    assert_eq!(
        mixed(positions, json!([[1, 2], [3]])).unwrap(),
        wire(&[
            (&outer, &inner(&[(JSON, "1"), (JSON, "2")])),
            (&outer, &inner(&[(JSON, "3")])),
        ])
    );
}

#[test]
fn a_list_of_types_leaves_the_nested_type_to_the_caller() {
    let content = json!({"multipart/form-data": {"encoding": {"file": {
        "contentType": "multipart/mixed, multipart/related, application/json"
    }}}});
    let with = |part: Part<'static>| {
        let parts = [part];
        let field = FormField::parts("file", &parts).named_properties();
        send(content.clone(), |r| r.form_fields([field])).map(|(_, body)| body)
    };
    let list = || Part::value(exact(json!([1])));
    let related = named("file", "multipart/related; boundary=I");
    assert_eq!(
        with(list().media_type("multipart/related")).unwrap(),
        wire(&[(&related, &inner(&[(TEXT, "1")]))])
    );
    assert_eq!(
        with(list().media_type("application/json")).unwrap(),
        wire(&[(&named("file", "application/json"), "[1]")])
    );
    let structured = Part::multipart(vec![list()]).media_type("application/json");
    for (part, expected) in [
        (list(), FormReason::PartMediaRequired),
        (structured, FormReason::ValueShape),
    ] {
        assert_eq!(reason(&with(part).unwrap_err()), Some(expected));
    }
}

#[test]
fn nested_form_data_has_names_and_no_made_up_file_name() {
    let outer = "Content-Type: multipart/form-data; boundary=I";
    let content = |mut entry: serde_json::Value| {
        entry["contentType"] = json!("multipart/form-data");
        json!({"multipart/mixed": {"itemEncoding": entry}})
    };
    let image_range = json!({"contentType": "image/*"});
    let by_name = content(json!({"encoding": {"f": image_range}}));
    let images = FormField::owned_parts("f", vec![image(), image()]);
    let part = Part::form_fields(vec![field("a", json!("1")), images]);
    let (_, body) = send(by_name, |r| r.multipart([part])).unwrap();
    let text = named("a", "text/plain");
    let file = named("f", "image/png");
    let both = inner(&[(&text, "1"), (&file, "ab"), (&file, "ab")]);
    assert_eq!(body, wire(&[(outer, &both)]));

    let by_position = content(json!({"prefixEncoding": [{}, image_range]}));
    let part = Part::form_items(vec![field("a", json!("1")), FormField::part("a", image())]);
    let (_, body) = send(by_position.clone(), |r| r.multipart([part])).unwrap();
    let both = inner(&[(&text, "1"), (&named("a", "image/png"), "ab")]);
    assert_eq!(body, wire(&[(outer, &both)]));
    let plain = |value| send(by_position.clone(), |r| r.multipart(parts(value)));
    let (_, body) = plain(json!([[{"a": "1"}]])).unwrap();
    assert_eq!(body, wire(&[(outer, &inner(&[(&text, "1")]))]));
    for value in [json!([[{}]]), json!([[{"a": 1, "b": 2}]]), json!([[1]])] {
        let error = plain(value).unwrap_err();
        assert_eq!(reason(&error), Some(FormReason::ValueShape));
    }
}

#[test]
fn a_form_field_holds_a_nested_form_encoded_again() {
    let content = |encoding: serde_json::Value| json!({FORM: {"encoding": {"o": encoding}}});
    let bare = json!({"contentType": FORM});
    let object = json!({"a": "1 2", "b": "x&y"});
    let plain = |r: RequestBuilder| r.form_fields([field("o", object.clone())]);
    let (_, body) = send(content(bare.clone()), plain).unwrap();
    assert_eq!(body, "o=a%3D1%2B2%26b%3Dx%2526y");
    // The same form as a part is not encoded again.
    let part = json!({"multipart/form-data": {"encoding": {"o": bare}}});
    let (_, body) = send(part, plain).unwrap();
    assert_eq!(body, wire(&[(&named("o", FORM), "a=1+2&b=x%26y")]));
    // Inner fields make their own choices.
    let entry = json!({"contentType": FORM, "encoding": {
        "c": {"style": "deepObject"}, "x": {"contentType": "application/*"}
    }});
    let nested = Part::form_fields(vec![
        field("c", json!({"tags": ["a", "b"]})).array_format(ArrayFormat::Brackets),
        FormField::part(
            "x",
            Part::value(exact(json!({"n": 1}))).media_type("application/json"),
        ),
    ]);
    let (_, body) = send(content(entry), |r| {
        r.form_fields([FormField::part("o", nested).named_properties()])
    })
    .unwrap();
    assert_eq!(
        body,
        "o=c%255Btags%255D%255B%255D%3Da%26c%255Btags%255D%255B%255D%3Db\
         %26x%3D%257B%2522n%2522%253A1%257D"
    );
    // A form field has no place to name a boundary.
    let error = send(content(json!({"contentType": "multipart/mixed"})), |r| {
        r.form_fields([field("o", json!([[1]]))])
    })
    .unwrap_err();
    assert_eq!(reason(&error), Some(FormReason::StructuredMultipart));
}

#[test]
fn a_whole_query_holds_a_nested_form() {
    let spec = json!({
        "openapi": "3.2.0",
        "servers": [{"url": "https://api.example"}],
        "paths": {"/": {"get": {"operationId": "send", "parameters": [{
            "name": "q", "in": "querystring",
            "content": {FORM: {"encoding": {"o": {"contentType": FORM}}}}
        }]}}}
    });
    let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let request = (document.operation_id("send").unwrap().request())
        .querystring_fields("q", [field("o", json!({"a": "1", "b": "2"}))])
        .prepare()
        .unwrap();
    assert_eq!(request.target(), "https://api.example/?o=a%3D1%26b%3D2");
}

#[test]
fn one_level_nests_and_every_level_shares_the_limits() {
    let nest =
        |entry: serde_json::Value| json!({"contentType": "multipart/mixed", "itemEncoding": entry});
    let twice = json!({"multipart/mixed": {"itemEncoding": nest(nest(json!({})))}});
    let deep = Part::multipart(vec![Part::multipart(parts(json!([1])))]);
    for body in [vec![deep], parts(json!([[[1]]]))] {
        let error = send(twice.clone(), |r| r.multipart(body)).unwrap_err();
        assert_eq!(reason(&error), Some(FormReason::StructuredMultipart));
    }
    let content = json!({"multipart/mixed": {"itemEncoding": nest(json!({}))}});
    let sized = |limits: Limits, values: serde_json::Value| {
        within(limits, "3.2.0", content.clone(), |r| {
            r.multipart(parts(values))
        })
    };
    let limit = |limits, values| match sized(limits, values).unwrap_err().reason() {
        Some(DiagnosticReason::Limit { kind, .. }) => Some(*kind),
        _ => None,
    };
    let values = || json!([["abc"], ["abc"]]);
    let (_, body) = sized(Limits::default(), values()).unwrap();
    // `within` shortens each boundary to one letter.
    let count = |text: &str| body.matches(text).count();
    let length = body.len() + 32 * count("--B") + 29 * (count("--I") + count("=I"));
    let bytes = |body_bytes| Limits {
        body_bytes,
        ..Limits::default()
    };
    let four = |form_parts| Limits {
        form_parts,
        ..Limits::default()
    };
    sized(bytes(length), values()).unwrap();
    assert_eq!(
        limit(bytes(length - 1), values()),
        Some(LimitKind::BodyBytes)
    );
    sized(four(4), values()).unwrap();
    assert_eq!(limit(four(3), values()), Some(LimitKind::FormParts));
    // Content that holds a candidate at either level rules it out.
    for taken in [
        "openapi-inner-0000000000000000",
        "openapi-boundary-0000000000000000",
    ] {
        let once = Limits {
            boundary_attempts: 1,
            ..Limits::default()
        };
        assert_eq!(
            limit(once, json!([[taken]])),
            Some(LimitKind::BoundaryAttempts)
        );
    }
}

#[test]
fn metadata_given_twice_and_a_repeated_nested_name_refuse() {
    let twice = || image().media_type("image/png");
    let entry = json!({"contentType": "multipart/form-data"});
    let content = json!({"multipart/mixed": {"itemEncoding": entry}});
    let repeated = vec![field("a", json!("1")), field("a", json!("2"))];
    for (part, expected) in [
        (
            Part::form_items(vec![FormField::part("a", twice())]),
            FormReason::DuplicateMetadata,
        ),
        (
            Part::multipart(vec![twice()]),
            FormReason::DuplicateMetadata,
        ),
        (Part::form_fields(repeated), FormReason::DuplicateField),
    ] {
        let error = send(content.clone(), |r| r.multipart([part])).unwrap_err();
        assert_eq!(reason(&error), Some(expected));
    }
}

/// Schemas that leave a value no type refuse it at a position as they do under a name, also
/// where the Encoding Object declares the media type.
#[test]
fn schemas_without_a_type_in_common_refuse_a_part_at_any_position() {
    let text = json!({"contentType":"text/plain"});
    let none = json!({"allOf":[{"type":"string"},{"type":"object"}]});
    let string = json!({"type":"string"});
    for entry in [json!({}), text.clone()] {
        for schemas in [
            json!({"itemSchema":none}),
            json!({"itemSchema":false}),
            json!({"schema":{"prefixItems":[none]}}),
            // Each says one type, and both apply.
            json!({"schema":{"items":string},"itemSchema":{"type":"object"}}),
        ] {
            let mut declared = schemas.clone();
            declared["itemEncoding"] = entry.clone();
            let error = mixed(declared, json!(["a"])).unwrap_err();
            assert_eq!(
                reason(&error),
                Some(FormReason::TypeIntersection),
                "{schemas}"
            );
        }
        // A position that no value takes is not read.
        let declared = json!({"schema":{"prefixItems":[string, none]},"itemEncoding":entry});
        mixed(declared, json!(["a"])).unwrap();
    }
    // The same in content nested in a part, by position and for each item of a named array.
    for (media, inner, schema, value) in [
        (
            "multipart/mixed",
            json!({"itemEncoding":text}),
            json!({"items":none}),
            json!(["a"]),
        ),
        (
            "multipart/form-data",
            json!({"encoding":{"n":text}}),
            json!({"properties":{"n":{"items":none}}}),
            json!({"n":["a"]}),
        ),
    ] {
        let mut entry = inner;
        entry["contentType"] = json!(media);
        let declared = json!({"itemSchema":schema,"itemEncoding":entry});
        let error = mixed(declared, json!([value])).unwrap_err();
        assert_eq!(
            reason(&error),
            Some(FormReason::TypeIntersection),
            "{media}"
        );
    }
}
