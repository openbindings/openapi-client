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
    let formats = op.query_array_formats("q").unwrap();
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
                .query_with_format("q", &["a", "b"], f)
                .prepare()
                .unwrap()
                .target(),
            format!("https://api.example/?{text}")
        );
    }
    assert!(
        op.request()
            .query_with_format("q", &"flat", Repeat)
            .prepare()
            .is_err()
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
    let formats = op.form_array_formats(media, "icon").unwrap();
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
