//! Swagger 2.0 §§6.4.9, 6.4.10: an array inside an array has a `collectionFormat` of its own.
use dynamic_openapi_client::{
    Diagnostic, Document, Limits, ParameterLocation, diagnostics::*, exact::Value, form::*,
    transport::PreparedRequest,
};
use serde_json::json;

/// An array declaration whose formats go from the outer array inward. `""` declares none.
fn array(formats: &[&str]) -> serde_json::Value {
    let mut declaration = json!({"type":"string"});
    for format in formats.iter().rev() {
        declaration = json!({"type":"array","items":declaration});
        if !format.is_empty() {
            declaration["collectionFormat"] = json!(format);
        }
    }
    declaration
}

fn send(
    location: &str,
    mut parameter: serde_json::Value,
    value: &str,
) -> Result<PreparedRequest, Diagnostic> {
    parameter["name"] = json!("q");
    parameter["in"] = json!(location);
    parameter["required"] = json!(true);
    let path = if location == "path" { "/a/{q}" } else { "/a" };
    let api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
        "paths":{(path):{"get":{"parameters":[parameter],"responses":{}}}}});
    let doc = Document::parse(api.to_string(), None, Limits::default()).unwrap();
    doc.operations()
        .next()
        .unwrap()
        .request()
        .parameter_exact(
            ParameterLocation::parse(location).unwrap(),
            "q",
            &Value::parse(value, Limits::default()).unwrap(),
        )
        .prepare()
}

#[test]
fn an_inner_array_is_joined_by_its_own_format() {
    for (formats, value, query) in [
        (&["csv", "pipes"][..], r#"[["a","b"],["c"]]"#, "q=a%7Cb,c"),
        (&["pipes", ""], r#"[["a","b"],["c"]]"#, "q=a,b%7Cc"),
        (
            &["", "ssv"],
            r#"[["a","b"],["c d",1.50,true]]"#,
            "q=a%20b,c%20d%201.50%20true",
        ),
        (&["multi", ""], r#"[["a","b"]]"#, "q=a,b"),
        (&["multi", "tsv"], r#"[["a","b"],["c"]]"#, "q=a%09b&q=c"),
        (&["multi", "pipes"], r#"[["a","b"],"c"]"#, "q=a%7Cb&q=c"),
        (
            &["csv", "pipes", "ssv"],
            r#"[[["a","b"],["c"]],[["d"]]]"#,
            "q=a%20b%7Cc,d",
        ),
        // One item needs no separator, so none is ambiguous.
        (&["csv", "csv"], r#"[["a"],["b"]]"#, "q=a,b"),
        (
            &["multi", "csv", "csv"],
            r#"[[["a"],["b"]],["c"]]"#,
            "q=a,b&q=c",
        ),
    ] {
        assert_eq!(
            send("query", array(formats), value).unwrap().target(),
            format!("https://api.example/a?{query}"),
            "{formats:?}"
        );
    }
    let nested = r#"[["a","b"],["c"]]"#;
    assert_eq!(
        send("path", array(&["csv", "pipes"]), nested)
            .unwrap()
            .target(),
        "https://api.example/a/a%7Cb,c"
    );
    let request = send("header", array(&["csv", "pipes"]), nested).unwrap();
    let header = request.headers().iter().find(|h| h.name() == "q").unwrap();
    assert_eq!(header.value(), b"a|b,c");
}

#[test]
fn an_inner_array_that_no_reader_could_tell_apart_refuses() {
    let error = |formats: &[&str], value| send("query", array(formats), value).unwrap_err();
    for (formats, value) in [
        (&["csv", "csv"][..], r#"[["a","b"]]"#),
        (&["pipes", "csv", "pipes"], r#"[[["a","b"]]]"#),
    ] {
        let error = error(formats, value);
        assert_eq!(error.code(), Code::UnsupportedValue);
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::AmbiguousStyleDelimiter)
        );
    }
    for format in ["csv", "multi"] {
        for value in [
            "[[],[\"a\"]]",
            "[[]]",
            "[[null]]",
            "[[{}],[\"a\"]]",
            "[[[\"a\"]]]",
        ] {
            assert_eq!(
                error(&[format, "pipes"], value).code(),
                Code::UnsupportedValue,
                "{format} {value}"
            );
        }
        // The items are declared as strings.
        assert_eq!(
            error(&[format], r#"[["a"],["b"]]"#).code(),
            Code::UnsupportedValue
        );
        // Only a parameter has the format `multi`.
        for inner in ["multi", "other"] {
            assert_eq!(
                error(&[format, inner], r#"[["a"],["b"]]"#).code(),
                Code::InvalidDeclaration
            );
        }
    }
}

#[test]
fn a_form_field_joins_an_inner_array_by_its_own_format() {
    for (formats, value, sent) in [
        (
            &["csv", "pipes"][..],
            r#"[["a","b"],["c"]]"#,
            &["a|b,c"][..],
        ),
        (&["multi", "ssv"], r#"[["a","b"],["c"]]"#, &["a b", "c"]),
        (&["multi", "ssv"], r#"[["a","b"]]"#, &["a b"]),
    ] {
        for media in ["application/x-www-form-urlencoded", "multipart/form-data"] {
            let mut field = array(formats);
            field["name"] = json!("f");
            field["in"] = json!("formData");
            let api = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
                "consumes":[media],
                "paths":{"/a":{"post":{"parameters":[field],"responses":{}}}}});
            let doc = Document::parse(api.to_string(), None, Limits::default()).unwrap();
            let form = |value| {
                let value = Value::parse(value, Limits::default()).unwrap();
                doc.operations()
                    .next()
                    .unwrap()
                    .request()
                    .form_fields([FormField::exact("f", value)])
                    .prepare()
            };
            let request = form(value).unwrap();
            let body = std::str::from_utf8(request.body().unwrap()).unwrap();
            if media.starts_with("multipart") {
                let parts: Vec<_> = body
                    .split("\r\n\r\n")
                    .skip(1)
                    .map(|part| part.split("\r\n--").next().unwrap())
                    .collect();
                assert_eq!(parts, sent, "{formats:?}");
            } else {
                let pairs: Vec<_> = sent
                    .iter()
                    .map(|text| {
                        let text = text.replace('|', "%7C").replace(',', "%2C");
                        format!("f={}", text.replace(' ', "+"))
                    })
                    .collect();
                assert_eq!(body, pairs.join("&"), "{formats:?}");
            }
            // An empty text needs `allowEmptyValue`, also as the only item of an inner array.
            assert_eq!(
                form(r#"[[""]]"#).unwrap_err().code(),
                Code::UnsupportedValue
            );
        }
    }
}
