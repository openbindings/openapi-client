#[path = "support/declared_operation.rs"]
mod support;
use dynamic_openapi_client::ParameterLocation;
use serde_json::json;
use support::*;
#[test]
fn deep_object_scalar_uses_its_name() {
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"q","style":"deepObject","explode":false,"schema":{"type":"string"}}]}),
    );
    let req = op
        .request()
        .parameter(ParameterLocation::Query, "q", &"yes")
        .prepare()
        .unwrap();
    assert_eq!(req.target(), "https://api.example/?q=yes");
}

#[test]
fn explicit_formats_extend_only_undefined_shapes() {
    use dynamic_openapi_client::{ArrayFormat::*, ArrayFormatNeed};
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"q","style":"deepObject",
        "schema":{"anyOf":[{"type":"array","items":{"type":"string"}},{"type":"string"}]}}]}),
    );
    let formats = op.parameters().unwrap()[0].array_formats;
    assert_eq!(formats.need, ArrayFormatNeed::Required);
    for (f, text) in [
        (Brackets, "q%5B%5D=a&q%5B%5D=b"),
        (Indices, "q%5B0%5D=a&q%5B1%5D=b"),
        (Repeat, "q=a&q=b"),
        (Comma, "q=a,b"),
    ] {
        assert!(formats.formats.contains(&f));
        assert_eq!(
            op.request()
                .parameter(ParameterLocation::Query, "q", &["a", "b"])
                .array_format(f)
                .prepare()
                .unwrap()
                .target(),
            format!("https://api.example/?{text}")
        );
    }
    assert!(
        op.request()
            .parameter(ParameterLocation::Query, "q", &"flat")
            .array_format(Repeat)
            .prepare()
            .is_ok()
    );
    let error = op
        .request()
        .parameter(ParameterLocation::Query, "q", &["a"])
        .prepare()
        .unwrap_err()
        .to_string();
    for text in ["q", "brackets", "indices", "repeat", "comma"] {
        assert!(error.contains(text));
    }
}

#[test]
fn indexed_form_records_keep_order_and_empty_members_refuse() {
    use dynamic_openapi_client::{ArrayFormat::*, ArrayFormatNeed, Limits, form::FormField};
    let media = "application/x-www-form-urlencoded";
    let op = form(
        media,
        json!({"type":"array","items":{"type":"object","properties":{"price":{"type":"string"}}}}),
        json!({"style":"deepObject"}),
    );
    let formats = op.describe_form_field(media, "icon").unwrap().array_formats;
    assert_eq!(formats.need, ArrayFormatNeed::Required);
    assert_eq!(formats.formats, &[Brackets, Indices]);
    let send = |v| {
        op.request()
            .form_fields([FormField::value("icon", &v, Limits::default())
                .unwrap()
                .array_format(Brackets)])
            .prepare()
    };
    let p = send(json!([{"price":"a"},{"price":"b"}])).unwrap();
    assert_eq!(
        p.body().unwrap().as_ref(),
        b"icon%5B0%5D%5Bprice%5D=a&icon%5B1%5D%5Bprice%5D=b"
    );
    for empty in [json!(null), json!({}), json!([])] {
        assert!(send(json!([{"price":empty}])).is_err());
    }
}

#[test]
fn all_of_combines_the_type_with_member_declarations() {
    use dynamic_openapi_client::ArrayFormatNeed;
    let op = operation(
        "/",
        json!({"parameters":[{"in":"query","name":"q","style":"deepObject","schema":{"allOf":[{"type":"object"},{"properties":{"label":{"type":"string"}}}]}}]}),
    );
    assert_eq!(
        op.parameters().unwrap()[0].array_formats.need,
        ArrayFormatNeed::None
    );
}

#[test]
fn whole_query_uses_the_form_fields_and_keeps_an_empty_query() {
    use dynamic_openapi_client::{ArrayFormat, ArrayFormatNeed, Document, Limits, form::FormField};
    let doc=Document::parse(r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/":{"get":{"parameters":[{"name":"filter","in":"querystring","content":{"application/x-www-form-urlencoded":{"encoding":{"criteria":{"style":"deepObject"}},"schema":{"properties":{"criteria":{"type":"object","properties":{"tags":{"type":"array","items":{"type":"string"}}}}}}}}}]}}}}"#,None,Limits::default()).unwrap();
    let op = doc.operations().next().unwrap();
    assert_eq!(
        op.querystring_array_formats("filter", "criteria")
            .unwrap()
            .need,
        ArrayFormatNeed::Required
    );
    let field = FormField::value("criteria", &json!({"tags":["a","b"]}), Limits::default())
        .unwrap()
        .array_format(ArrayFormat::Brackets);
    let req = op
        .request()
        .querystring_fields("filter", [field])
        .prepare()
        .unwrap();
    assert_eq!(
        req.target(),
        "https://api.example/?criteria%5Btags%5D%5B%5D=a&criteria%5Btags%5D%5B%5D=b"
    );
    assert_eq!(
        op.request()
            .querystring_fields("filter", [])
            .prepare()
            .unwrap()
            .target(),
        "https://api.example/?"
    );
    assert_eq!(
        op.request().prepare().unwrap().target(),
        "https://api.example/"
    );
}
