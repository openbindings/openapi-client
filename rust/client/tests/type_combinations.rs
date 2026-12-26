//! The types that `anyOf` and `oneOf` leave a form value: every combination of their entries
//! that some value satisfies counts, and only a schema without one is refused.
use dynamic_openapi_client::{Diagnostic, Document, Limits, diagnostics::*, exact::Value, form::*};
use serde_json::{Value as Json, json};

const EDITIONS: [&str; 3] = ["3.0.4", "3.1.2", "3.2.1"];
const COMBINERS: [&str; 2] = ["anyOf", "oneOf"];

fn exact(value: &Json) -> Value {
    Value::from_serializable(value, Limits::default()).unwrap()
}
/// Where the schema stands in the description.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// A field of a body of this media type.
    Named(&'static str),
    /// A field of such a body, whose own schema this is.
    Body(&'static str),
    /// Each item of such a field.
    Items(&'static str),
    /// A field of a whole query. This place and those below are of OpenAPI 3.2.
    Query,
    /// An unnamed part.
    Position,
    /// An unnamed part of content nested in a part.
    Nested,
}
const PLACES: [Place; 7] = [
    Place::Named("multipart/form-data"),
    Place::Named("application/x-www-form-urlencoded"),
    Place::Items("multipart/form-data"),
    Place::Items("application/x-www-form-urlencoded"),
    Place::Query,
    Place::Position,
    Place::Nested,
];
impl Place {
    fn of(self, edition: &str) -> bool {
        edition.starts_with("3.2") || matches!(self, Self::Named(_) | Self::Items(_))
    }
}
/// The request target, Content-Type and body of `value` under `schema`.
fn within(
    limits: Limits,
    edition: &str,
    place: Place,
    encoding: &Json,
    schema: &Json,
    value: &Json,
) -> Result<(String, String, String), Diagnostic> {
    let object = |schema: &Json| json!({"schema":{"type":"object","properties":{"v":schema}},"encoding":{"v":encoding}});
    let mut operation = json!({"operationId":"send"});
    let mut content = |media: &str, declared: Json| {
        operation["requestBody"] = json!({"content":{media:declared}});
    };
    match place {
        Place::Named(media) => content(media, object(schema)),
        Place::Body(media) => {
            content(media, json!({"schema":schema,"encoding":{"v":encoding}}));
        }
        Place::Items(media) => content(media, object(&json!({"type":"array","items":schema}))),
        Place::Position => content(
            "multipart/mixed",
            json!({"itemSchema":schema,"itemEncoding":encoding}),
        ),
        Place::Nested => content(
            "multipart/mixed",
            json!({"itemSchema":{"type":"array","items":schema},
                "itemEncoding":{"contentType":"multipart/mixed","itemEncoding":encoding}}),
        ),
        Place::Query => {
            operation["parameters"] = json!([{"name":"q","in":"querystring","content":{
                "application/x-www-form-urlencoded":object(schema)}}]);
        }
    }
    let spec = json!({"openapi":edition,"servers":[{"url":"https://api.example"}],
        "components":{"schemas":{"Choice":{"anyOf":[{"type":"string"},{"type":"integer"}]}}},
        "paths":{"/":{"post":operation}}});
    let document = Document::parse(spec.to_string(), None, limits).unwrap();
    let request = document.operation_id("send").unwrap().request();
    let field = |value: &Json| FormField::exact("v", exact(value)).named_properties();
    let request = match place {
        Place::Named(_) | Place::Body(_) => request.form_fields([field(value)]),
        Place::Items(_) => request.form_fields([field(&json!([value]))]),
        Place::Query => request.querystring_fields("q", [field(value)]),
        Place::Position => request.multipart([Part::value(exact(value))]),
        Place::Nested => request.multipart([Part::value(exact(&json!([value])))]),
    }
    .prepare()?;
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let mut headers = request.headers().iter();
    let media = headers.find(|h| h.name().eq_ignore_ascii_case("content-type"));
    Ok((
        request.target().to_owned(),
        media.map_or_else(String::new, |h| text(h.value())),
        request.body().map_or_else(String::new, |b| text(b)),
    ))
}
fn send(
    edition: &str,
    place: Place,
    encoding: &Json,
    schema: &Json,
    value: &Json,
) -> Result<(String, String, String), Diagnostic> {
    within(Limits::default(), edition, place, encoding, schema, value)
}
/// Two types that a string is not: `null` where the edition has that type.
fn others(edition: &str) -> [Json; 2] {
    if edition.starts_with("3.0") {
        [
            json!({"type":"integer","nullable":true}),
            json!({"type":"boolean"}),
        ]
    } else {
        [json!({"type":"null"}), json!({"type":["integer","null"]})]
    }
}
fn every(mut visit: impl FnMut(&'static str, Place, &'static str)) {
    for edition in EDITIONS {
        for place in PLACES.into_iter().filter(|place| place.of(edition)) {
            for combiner in COMBINERS {
                visit(edition, place, combiner);
            }
        }
    }
}

/// Each schema admits exactly the types of the plain one beside it, so the request is the same.
#[test]
fn a_combination_that_no_value_satisfies_takes_nothing_from_the_others() {
    let declared = json!({"contentType":"text/plain"});
    let mut compared = 0;
    every(|edition, place, combiner| {
        let [none, other] = others(edition);
        let string = json!({"type":"string"});
        let uuid = json!({"type":"string","format":"uuid"});
        let mut cases = vec![
            // The nullable form with the type also stated outside, in either order.
            (json!({"type":"string",combiner:[uuid,none]}), &string),
            (json!({"type":"string",combiner:[none,uuid]}), &string),
            (json!({"type":"string",combiner:[none,uuid,other]}), &string),
            // The outer type stands in another entry of `allOf`.
            (json!({"allOf":[string,{combiner:[uuid,none]}]}), &string),
            // Nested, with an empty combination at each level.
            (
                json!({"type":"string",combiner:[{"anyOf":[none,uuid]},other]}),
                &string,
            ),
            (
                json!({"type":"string",combiner:[other,{"oneOf":[none,{"anyOf":[none,uuid]}]}]}),
                &string,
            ),
            // Two keywords leave one of four combinations.
            (json!({"anyOf":[string,none],"oneOf":[other,uuid]}), &string),
            // An entry that names no type admits every one.
            (
                json!({"type":"string",combiner:[none,{"description":"any"}]}),
                &string,
            ),
        ];
        if !edition.starts_with("3.0") {
            cases.push((
                json!({"type":"string","$ref":"#/components/schemas/Choice"}),
                &string,
            ));
            cases.push((json!({combiner:[string,false]}), &string));
            cases.push((
                json!({"type":["string","null"],combiner:[uuid,none]}),
                &string,
            ));
        }
        for (schema, plain) in &cases {
            for encoding in [&json!({}), &declared] {
                let at = format!("{edition} {place:?} {encoding} {schema}");
                let value = json!("a b");
                let expected = send(edition, place, encoding, plain, &value);
                let sent = send(edition, place, encoding, schema, &value);
                assert_eq!(
                    sent.unwrap_or_else(|e| panic!("{at}: {}", e.display_with_location())),
                    expected.unwrap(),
                    "{at}"
                );
                compared += 1;
            }
        }
    });
    assert_eq!(compared, 2 * 2 * (4 * 8 + 4 * 11 + 7 * 11));
}

/// The same where a field is declared by a pattern or by `additionalProperties`, or twice.
#[test]
fn the_rule_holds_wherever_a_field_is_declared() {
    let string = json!({"type":"string"});
    for combiner in COMBINERS {
        let nullable = json!({"type":"string",combiner:[string,{"type":"null"}]});
        let either = json!({combiner:[string,{"type":"integer"}]});
        for declared in [
            json!({"patternProperties":{"^v$":nullable}}),
            json!({"additionalProperties":nullable}),
            json!({"allOf":[{"properties":{"v":string}},{"properties":{"v":either}}]}),
        ] {
            for media in ["multipart/form-data", "application/x-www-form-urlencoded"] {
                let place = Place::Body(media);
                let plain = json!({"properties":{"v":string}});
                let expected = send("3.2.1", place, &json!({}), &plain, &json!("a")).unwrap();
                let sent = send("3.2.1", place, &json!({}), &declared, &json!("a"));
                let at = format!("{media} {declared}");
                assert_eq!(
                    sent.unwrap_or_else(|e| panic!("{at}: {e}")),
                    expected,
                    "{at}"
                );
            }
        }
    }
}

/// Both declarations of a field hold at once, also where each alone would give its value the
/// same media type.
#[test]
fn a_field_declared_twice_is_read_from_both_declarations() {
    let place = Place::Body("multipart/form-data");
    let twice = |one: Json, other: Json| json!({"allOf":[{"properties":{"v":one}},{"properties":{"v":other}}]});
    let once = |schema: Json| json!({"properties":{"v":schema}});
    for edition in EDITIONS {
        let sent = |schema: &Json, value| send(edition, place, &json!({}), schema, &value);
        let either = |other: &str| json!({"anyOf":[{"type":"string"},{"type":other}]});
        let schema = twice(either("object"), either("array"));
        let text = sent(&once(json!({"type":"string"})), json!("a")).unwrap();
        assert_eq!(sent(&schema, json!("a")).unwrap(), text, "{edition}");
        // Only one of the declarations admits an object.
        sent(&schema, json!({"m":1})).expect_err(edition);
        // Only `object` is left, whose default is JSON.
        let schema = twice(
            json!({"anyOf":[{"type":"object"},{"type":"number"}]}),
            json!({"oneOf":[{"type":"object"},{"type":"string"}]}),
        );
        let object = sent(&once(json!({"type":"object"})), json!(true)).unwrap();
        assert_eq!(sent(&schema, json!(true)).unwrap(), object, "{edition}");
    }
    // `binary` counts wherever it is declared, and this text is no Base64.
    let binary = json!({"oneOf":[{"type":"string"},{"type":"object","format":"binary"}]});
    let schema = twice(json!({"type":"string"}), binary);
    for edition in ["3.1.0", "3.1.1"] {
        let error = send(edition, place, &json!({}), &schema, &json!("a")).expect_err(edition);
        let expected = DiagnosticReason::Form(FormReason::ValueShape);
        assert_eq!(error.reason(), Some(&expected), "{edition}");
    }
}

/// `oneOf` says what types its entries admit together, not which entry a value takes.
#[test]
fn entries_of_one_of_may_overlap() {
    every(|edition, place, combiner| {
        let [_, other] = others(edition);
        for (schema, plain, value) in [
            (
                json!({"type":"number",combiner:[{"type":"integer"},{"type":"number"},{"type":"string"}]}),
                json!({"type":"number"}),
                json!(5),
            ),
            (
                json!({"type":"integer",combiner:[{"type":"string"},{"type":"number"},{"type":"integer"}]}),
                json!({"type":"integer"}),
                json!(5),
            ),
            (
                json!({"type":"string",combiner:[{"type":"string","maxLength":9},{"type":"string","minLength":1},other]}),
                json!({"type":"string"}),
                json!("a"),
            ),
        ] {
            let at = format!("{edition} {place:?} {schema}");
            let expected = send(edition, place, &json!({}), &plain, &value).unwrap();
            let sent = send(edition, place, &json!({}), &schema, &value);
            assert_eq!(
                sent.unwrap_or_else(|e| panic!("{at}: {e}")),
                expected,
                "{at}"
            );
        }
    });
}

/// The items and the coding of the combinations that are left still apply.
#[test]
fn a_nullable_array_or_coded_string_keeps_what_it_declares() {
    for combiner in COMBINERS {
        for edition in ["3.1.2", "3.2.1"] {
            let place = Place::Named("multipart/form-data");
            let none = json!({"type":"null"});
            let array = json!({"type":"array","items":{"type":"integer"}});
            let coded = json!({"type":"string","contentEncoding":"base64"});
            for (schema, plain, value) in [
                (
                    json!({"type":"array",combiner:[array,none]}),
                    &array,
                    json!([1, 2]),
                ),
                (
                    json!({"type":"string",combiner:[coded,none]}),
                    &coded,
                    json!("YQ=="),
                ),
                (json!({combiner:[coded,false]}), &coded, json!("YQ==")),
            ] {
                let expected = send(edition, place, &json!({}), plain, &value).unwrap();
                let sent = send(edition, place, &json!({}), &schema, &value);
                let at = format!("{edition} {schema}");
                assert_eq!(
                    sent.unwrap_or_else(|e| panic!("{at}: {e}")),
                    expected,
                    "{at}"
                );
            }
        }
    }
}

/// The items of an array are what the combinations that admit an array declare.
#[test]
fn a_combination_without_an_array_declares_no_items() {
    let string = json!({"type":"string"});
    let array = json!({"type":"array","items":string});
    let arrays = |place| matches!(place, Place::Named(_) | Place::Query);
    every(|edition, place, combiner| {
        if !arrays(place) {
            return;
        }
        let ask = |schema: &Json| send(edition, place, &json!({}), schema, &json!(["v"]));
        let expected = ask(&array).unwrap();
        let [none, other] = others(edition);
        for schema in [
            json!({"type":"array","items":string,combiner:[array,none]}),
            json!({"type":"array","items":string,combiner:[other,array]}),
            json!({"items":string,combiner:[other,array,none]}),
            json!({"allOf":[array],combiner:[none,array,other]}),
            // Items beside another type say nothing about an array.
            json!({"items":string,combiner:[
                {"type":"string","items":{"type":"object"}},array,
                {"type":"boolean","items":{"type":"integer"}}]}),
        ] {
            let at = format!("{edition} {place:?} {schema}");
            assert_eq!(ask(&schema).expect(&at), expected, "{at}");
        }
        // The entry that admits an array has no items, and the other's do not stand in for them.
        let beside =
            json!({combiner:[{"type":"string","items":{"type":"object"}},{"type":"array"}]});
        let bare = ask(&json!({"type":"array"})).unwrap();
        assert_eq!(ask(&beside).unwrap(), bare, "{edition} {place:?} {beside}");
        // Two combinations that admit an array still contradict each other.
        let two = json!({combiner:[array,{"type":"array","items":{"type":"object"}},none]});
        assert!(ask(&two).is_err(), "{edition} {place:?} {two}");
        // A malformed type is a fault of the types alone, which only OpenAPI 3.2 always reads.
        let malformed = json!({"type":"array","items":string,combiner:[{"type":"arry"}]});
        assert_eq!(
            ask(&malformed).ok(),
            (!edition.starts_with("3.2")).then(|| expected.clone())
        );
    });
}

#[test]
fn a_schema_whose_every_combination_is_empty_is_refused() {
    every(|edition, place, combiner| {
        let [none, other] = others(edition);
        let mut cases = vec![
            json!({"type":"string",combiner:[none,other]}),
            json!({"type":"string",combiner:[none]}),
            json!({"type":"string",combiner:[other,{"anyOf":[none,{"oneOf":[other,none]}]}]}),
            json!({"anyOf":[{"type":"string"},{"type":"boolean"}],"oneOf":[{"type":"object"},{"type":"number"}]}),
        ];
        if !edition.starts_with("3.0") {
            cases.push(json!({combiner:[false,false]}));
            cases.push(json!({"type":"string",combiner:[none,false]}));
        }
        for schema in cases {
            let at = format!("{edition} {place:?} {schema}");
            let error = send(edition, place, &json!({}), &schema, &json!("a")).expect_err(&at);
            assert_eq!(error.code(), Code::UnsupportedSchema, "{at}");
            if edition.starts_with("3.2") && matches!(place, Place::Named(_) | Place::Query) {
                let expected = DiagnosticReason::Form(FormReason::TypeIntersection);
                assert_eq!(error.reason(), Some(&expected), "{at}");
            }
        }
    });
}

/// A combination is not passed over before all it holds was found well formed.
#[test]
fn a_malformed_type_refuses_also_in_an_empty_combination() {
    every(|edition, place, combiner| {
        let [none, _] = others(edition);
        let mut broken = none.clone();
        broken["allOf"] = json!([{"type":"strng"}]);
        for entries in [
            json!([{"type":"string"}, broken]),
            json!([broken, {"type":"string"}]),
        ] {
            let schema = json!({"type":"string",combiner:entries});
            let at = format!("{edition} {place:?} {schema}");
            let error = send(edition, place, &json!({}), &schema, &json!("a")).expect_err(&at);
            assert_eq!(error.code(), Code::InvalidDeclaration, "{at}");
        }
    });
}

/// The work of every combination counts, also of those that are passed over.
#[test]
fn passed_over_combinations_spend_the_work_limit() {
    let place = Place::Named("multipart/form-data");
    let choices = |count: usize| {
        let choice = json!({"anyOf":[{"type":"integer"},{"type":"boolean"}]});
        json!({"type":"string","allOf":vec![choice; count]})
    };
    let refused = |edition, count, limits| {
        within(
            limits,
            edition,
            place,
            &json!({}),
            &choices(count),
            &json!("a"),
        )
        .unwrap_err()
    };
    for edition in EDITIONS {
        let ends = |count, schema_fact_work| {
            let limits = Limits {
                schema_fact_work,
                ..Limits::default()
            };
            refused(edition, count, limits).code() != Code::Limit
        };
        // The least allowance that reads all of the 2 to the power of `count` combinations.
        let needed = |count| {
            let (mut low, mut high) = (0, Limits::default().schema_fact_work);
            assert!(ends(count, high));
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                *(if ends(count, middle) {
                    &mut high
                } else {
                    &mut low
                }) = middle;
            }
            high
        };
        for count in [2, 4, 6] {
            assert!(needed(count) > (1 << count) * count, "{edition} {count}");
        }
        // Far more combinations than could ever be read.
        let error = refused(edition, 40, Limits::default());
        assert_eq!(error.code(), Code::Limit, "{edition}");
    }
}

/// A style writes the value and needs no media type, so nothing reads the declared types.
#[test]
fn a_style_does_not_read_the_types() {
    let schema = json!({"allOf":[{"type":"string"},{"type":"integer"}]});
    let style = json!({"style":"form"});
    let form = Place::Named("application/x-www-form-urlencoded");
    let parts = Place::Named("multipart/form-data");
    for (edition, place) in [
        ("3.1.2", form),
        ("3.1.2", parts),
        ("3.2.1", form),
        ("3.2.1", parts),
        ("3.2.1", Place::Query),
    ] {
        let string = json!({"type":"string"});
        let expected = send(edition, place, &style, &string, &json!("a")).unwrap();
        let sent = send(edition, place, &style, &schema, &json!("a"));
        let at = format!("{edition} {place:?}");
        assert_eq!(
            sent.unwrap_or_else(|e| panic!("{at}: {e}")),
            expected,
            "{at}"
        );
        // Without the style they decide the media type.
        send(edition, place, &json!({}), &schema, &json!("a")).expect_err(&at);
    }
}

/// The declared types are read at every place of OpenAPI 3.2, also where the Encoding Object
/// names the media type.
#[test]
fn a_declared_media_type_does_not_replace_a_type() {
    let declared = json!({"contentType":"text/plain"});
    for place in PLACES {
        for combiner in COMBINERS {
            let none = json!({"type":"string",combiner:[{"type":"null"},{"type":"integer"}]});
            let unknown = json!({combiner:[{"type":"string"},{"type":"strng"}]});
            for (schema, code) in [
                (none, Code::UnsupportedSchema),
                (unknown, Code::InvalidDeclaration),
                (json!({"type":"strng"}), Code::InvalidDeclaration),
            ] {
                let at = format!("{place:?} {schema}");
                let error = send("3.2.1", place, &declared, &schema, &json!("a")).expect_err(&at);
                assert_eq!(error.code(), code, "{at}");
            }
        }
    }
}

/// A coding does not replace the types either, and neither does an entry `false`.
#[test]
fn a_content_coding_does_not_replace_a_type() {
    let default = json!({});
    let declared = json!({"contentType":"text/plain"});
    every(|edition, place, combiner| {
        let coded = if edition.starts_with("3.0") {
            json!({"type":"string","format":"byte"})
        } else {
            json!({"type":"string","contentEncoding":"base64"})
        };
        send(edition, place, &default, &coded, &json!("YQ==")).unwrap();
        let mut cases = vec![json!({"type":"integer",combiner:[coded,{"type":"boolean"}]})];
        if !edition.starts_with("3.0") {
            cases.push(json!({"type":"null",combiner:[coded,false]}));
            cases.push(json!({"type":"null",combiner:[{"type":"string"},false]}));
        }
        // OpenAPI 3.2 reads the types under a declared media type too.
        let encodings = [&default, &declared];
        let read = if edition.starts_with("3.2") { 2 } else { 1 };
        for schema in cases {
            for encoding in &encodings[..read] {
                let at = format!("{edition} {place:?} {encoding} {schema}");
                let error = send(edition, place, encoding, &schema, &json!("YQ==")).expect_err(&at);
                assert_eq!(error.code(), Code::UnsupportedSchema, "{at}");
            }
        }
    });
}

/// The same for a field declared twice. Its declarations need not agree on a media type, but
/// on the coding that a part of a styled value would take.
#[test]
fn a_style_does_not_compare_the_media_types_of_two_declarations() {
    let place = Place::Body("multipart/form-data");
    let style = json!({"style":"form"});
    let field = |schema: Json| json!({"properties":{"v":schema}});
    for edition in ["3.1.0", "3.1.1", "3.1.2"] {
        let plain = field(json!({"type":"string"}));
        let expected = send(edition, place, &style, &plain, &json!("a")).unwrap();
        for (one, other) in [
            (json!({"type":"string"}), json!({"type":"object"})),
            (
                json!({"type":"string","format":"binary"}),
                json!({"type":"string","format":"uuid"}),
            ),
        ] {
            for combiner in ["allOf", "anyOf", "oneOf"] {
                let schema = json!({combiner:[field(one.clone()),field(other.clone())]});
                let at = format!("{edition} {schema}");
                let sent = send(edition, place, &style, &schema, &json!("a"));
                assert_eq!(
                    sent.unwrap_or_else(|e| panic!("{at}: {e}")),
                    expected,
                    "{at}"
                );
            }
            let schema = json!({"allOf":[field(one),field(json!({"type":"object"}))]});
            send(edition, place, &json!({}), &schema, &json!("a")).expect_err(edition);
        }
        // The second declaration stands in one of two readings of the body.
        let octets = json!({"oneOf":[{"type":"string","format":"binary"},{"type":"object"}]});
        let schema = json!({"allOf":[
            field(json!({"type":"string"})),
            {"oneOf":[field(octets),{"properties":{}}]}]});
        assert_eq!(
            send(edition, place, &style, &schema, &json!(true)).unwrap(),
            send(edition, place, &style, &plain, &json!(true)).unwrap(),
            "{edition}"
        );
        let coded = json!({"allOf":[
            field(json!({"type":"string","contentEncoding":"base64"})),
            field(json!({"type":"string","contentEncoding":"hex"}))]});
        send(edition, place, &style, &coded, &json!("a")).expect_err(edition);
    }
}

/// In 3.0 `binary` and `byte` make a string `application/octet-stream`, in 3.1.0 and 3.1.1 only
/// `binary` does. Any other format is an annotation there.
#[test]
fn several_formats_agree_where_they_select_one_media_type() {
    const OCTETS: Option<&str> = Some("application/octet-stream");
    const TEXT: Option<&str> = Some("text/plain");
    let string = |format: &str| json!({"type":"string","format":format});
    for edition in ["3.0.4", "3.1.0", "3.1.1", "3.1.2"] {
        let first = match edition {
            "3.0.4" => 0,
            "3.1.2" => 2,
            _ => 1,
        };
        for combiner in ["anyOf", "oneOf", "allOf"] {
            // The media type in 3.0, in 3.1.0 and 3.1.1, and in 3.1.2. None is a refusal.
            let mut cases = vec![
                (string("binary"), [OCTETS, OCTETS, TEXT]),
                (
                    json!({combiner:[string("uuid"),string("email")]}),
                    [TEXT; 3],
                ),
                (
                    json!({combiner:[string("uuid"),string("binary")]}),
                    [None, OCTETS, TEXT],
                ),
                (
                    json!({combiner:[string("binary"),string("uuid")]}),
                    [None, OCTETS, TEXT],
                ),
                (
                    json!({combiner:[string("byte"),string("binary")]}),
                    [OCTETS, OCTETS, TEXT],
                ),
            ];
            if combiner != "allOf" {
                let number = json!({"type":"integer","format":"int64"});
                cases.push((json!({combiner:[string("uuid"),number]}), [TEXT; 3]));
                cases.push((
                    json!({combiner:[string("binary"),number]}),
                    [None, None, TEXT],
                ));
            }
            let mut cases: Vec<_> = cases
                .into_iter()
                .map(|(schema, media)| (json!({"properties":{"v":schema}}), media))
                .collect();
            if combiner == "allOf" {
                let [byte, binary] =
                    ["byte", "binary"].map(|f| json!({"properties":{"v":string(f)}}));
                cases.push((json!({"allOf":[byte,binary]}), [OCTETS, OCTETS, TEXT]));
            }
            for (schema, media) in cases {
                let spec = json!({"openapi":edition,"servers":[{"url":"https://api.example"}],
                    "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{
                        "multipart/form-data":{"schema":schema}}}}}}});
                let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
                let request = document.operation_id("send").unwrap().request();
                // Base64 text can be sent under each of the media types.
                let request = request.form_fields([FormField::exact("v", exact(&json!("YQ==")))]);
                let at = format!("{edition} {schema}");
                match (request.prepare(), media[first]) {
                    (Ok(request), Some(media)) => {
                        let body = String::from_utf8(request.body().unwrap().to_vec()).unwrap();
                        let label = format!("\r\nContent-Type: {media}\r\n");
                        assert!(body.contains(&label), "{at}: {body}");
                    }
                    (Err(error), None) => assert_eq!(error.code(), Code::UnsupportedSchema, "{at}"),
                    (Ok(_), None) => panic!("{at}: sent"),
                    (Err(error), Some(_)) => panic!("{at}: {error}"),
                }
            }
        }
    }
}

/// An entry without a type leaves its keyword ambiguous (OAS 3.2.1 §4.24.4.2), so in OpenAPI 3.2 no
/// entry of it declares a coding.
#[test]
fn an_ambiguous_keyword_declares_no_coding() {
    let coded = json!({"type":"string","contentEncoding":"base64"});
    let coding = json!({"contentEncoding":"base64"});
    let (short, string) = (json!({"maxLength":9}), json!({"type":"string"}));
    let plain = json!({"contentType":"text/plain"});
    let transfer = "Content-Transfer-Encoding: base64";
    let value = json!("YWI=");
    every(|edition, place, combiner| {
        let label = format!("{edition} {place:?} {combiner}");
        let sent = |encoding: &Json, schema: Json| {
            let (target, _, body) = send(edition, place, encoding, &schema, &value)
                .unwrap_or_else(|error| panic!("{label} {schema}: {error:?}"));
            format!("{target}\n{body}")
        };
        if edition.starts_with("3.0") {
            return;
        }
        let one = |entries: [&Json; 2]| json!({combiner:entries});
        let ambiguous = [
            one([&coded, &short]),
            one([&short, &coded]),
            one([&coded, &json!(true)]),
            one([&coded, &json!({"allOf":[short]})]),
            // The entry's own keyword is ambiguous.
            one([&coded, &json!({"anyOf":[string,short]})]),
            json!({"type":"string",combiner:[coded,short]}),
            json!({"type":"string",combiner:[coding,string]}),
            json!({"allOf":[{"type":"string"},{combiner:[coded,short]}]}),
            // Two codings contradict each other only where both are declared.
            json!({"type":"string",combiner:[coded,{"contentEncoding":"base64url"}]}),
        ];
        let text = sent(&plain, string.clone());
        for schema in ambiguous {
            if edition.starts_with("3.2") {
                assert_eq!(sent(&plain, schema.clone()), text, "{label} {schema}");
            } else if !schema.to_string().contains("base64url") {
                let sent = sent(&plain, schema.clone());
                let multipart = !matches!(place, Place::Named(m) | Place::Items(m) if m.ends_with("urlencoded"));
                assert_eq!(sent.contains(transfer), multipart, "{label} {schema}");
            }
        }
        // Each of these declares the coding as the plain schema does.
        let expected = sent(&plain, coded.clone());
        for schema in [
            one([&coded, &json!({"type":"null"})]),
            one([&coded, &json!(false)]),
            one([&coded, &json!({"anyOf":[string,{"type":"null"}]})]),
            one([&coded, &json!({"$ref":"#/components/schemas/Choice"})]),
            json!({"type":"string","contentEncoding":"base64",combiner:[short,string]}),
            json!({"type":"string","allOf":[coding],combiner:[coded,short]}),
        ] {
            assert_eq!(sent(&plain, schema.clone()), expected, "{label} {schema}");
        }
    });
}

/// Without a coding, the types and the declared media type decide what the string is.
#[test]
fn a_string_without_its_ambiguous_coding_is_written_by_its_media_type() {
    let ambiguous = json!({"anyOf":[{"type":"string","contentEncoding":"base64"},{"maxLength":9}]});
    let form = Place::Named("multipart/form-data");
    let sent = |place, encoding: Json, schema: &Json, value: Json| {
        send("3.2.1", place, &encoding, schema, &value).map(|(_, _, body)| body)
    };
    // Every type is admitted, so the default is application/octet-stream and the string is Base64.
    let body = sent(form, json!({}), &ambiguous, json!("YWI=")).unwrap();
    assert!(
        body.contains("application/octet-stream\r\n\r\nab\r\n"),
        "{body}"
    );
    assert!(sent(form, json!({}), &ambiguous, json!("a")).is_err());
    let json = json!({"contentType":"application/json"});
    let body = sent(form, json.clone(), &ambiguous, json!("YWI=")).unwrap();
    assert!(
        body.contains("application/json\r\n\r\n\"YWI=\"\r\n"),
        "{body}"
    );
    let url = Place::Named("application/x-www-form-urlencoded");
    assert_eq!(
        sent(url, json, &ambiguous, json!("YWI=")).unwrap(),
        "v=%22YWI%3D%22"
    );
    // An ambiguous keyword declares no schema for an array's items either, and without one a
    // string is text.
    let coded = json!({"type":"string","contentEncoding":"base64"});
    for (entry, ambiguous) in [
        (json!({"maxItems":3}), true),
        (json!({"type":"null"}), false),
    ] {
        let list = json!({"anyOf":[{"type":"array","items":coded},entry]});
        let body = sent(form, json!({}), &list, json!(["YWI="])).unwrap();
        let coding = "Content-Transfer-Encoding: base64\r\n\r\nYWI=";
        assert_eq!(body.contains(coding), !ambiguous, "{body}");
        let text = "Content-Type: text/plain\r\n\r\nYWI=\r\n";
        assert_eq!(body.contains(text), ambiguous, "{body}");
    }
}

/// A reference back to a schema that is being read says nothing, so it leaves nothing open.
#[test]
fn a_cycle_through_an_entry_keeps_the_coding_beside_it() {
    let spec = json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],
        "components":{"schemas":{"Again":{"anyOf":[{"$ref":"#/components/schemas/Again"},
            {"type":"string","contentEncoding":"base64"}]}}},
        "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{"multipart/form-data":{
            "schema":{"properties":{"v":{"$ref":"#/components/schemas/Again"}}}}}}}}}});
    let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let field = FormField::exact("v", exact(&json!("YWI="))).named_properties();
    let request = document.operation_id("send").unwrap().request();
    let request = request.form_fields([field]).prepare().unwrap();
    let body = String::from_utf8(request.body().unwrap().to_vec()).unwrap();
    assert!(body.contains("Content-Transfer-Encoding: base64"), "{body}");
}

/// The description of a field names the coding that its part is sent with.
#[test]
fn the_description_names_no_coding_of_an_ambiguous_keyword() {
    let coded = json!({"type":"string","contentEncoding":"base64"});
    for (edition, other, coding) in [
        ("3.2.1", json!({"maxLength":9}), None),
        ("3.2.1", json!({"type":"null"}), Some("base64")),
        ("3.1.2", json!({"maxLength":9}), Some("base64")),
    ] {
        let schema = json!({"properties":{"v":{"anyOf":[coded, other]}}});
        let spec = json!({"openapi":edition,"servers":[{"url":"https://api.example"}],
            "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{
                "multipart/form-data":{"schema":schema}}}}}}});
        let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
        let operation = document.operation_id("send").unwrap();
        let field = operation
            .describe_form_field("multipart/form-data", "v")
            .unwrap();
        let described = field.representation.unwrap().content_encoding;
        assert_eq!(described.as_deref(), coding, "{edition} {other}");
    }
}

/// OpenAPI 3.0 reads neither keyword for the type of a part (OAS 3.0.4 §4.7.15.1.1), so what they
/// say does not refuse a string with `format: byte`.
#[test]
fn an_entry_does_not_refuse_an_encoded_string_of_3_0() {
    let form = "multipart/form-data";
    let (none, value) = (json!({}), json!("YWI="));
    let byte = json!({"type":"string","format":"byte"});
    for place in [Place::Named(form), Place::Items(form)] {
        let sent = |schema: &Json| send("3.0.4", place, &none, schema, &value);
        let expected = sent(&byte).unwrap();
        for combiner in COMBINERS {
            for entry in [json!({"type":"integer"}), json!({"type":"strng"})] {
                let mut schema = byte.clone();
                schema[combiner] = json!([entry]);
                assert_eq!(sent(&schema).unwrap(), expected, "{place:?} {schema}");
                let nested = json!({"allOf":[schema]});
                assert_eq!(sent(&nested).unwrap(), expected, "{place:?} {nested}");
            }
        }
        // `allOf` does count, and so do the keywords in 3.1.
        let all = json!({"type":"string","format":"byte","allOf":[{"type":"integer"}]});
        assert!(sent(&all).is_err());
        let modern =
            json!({"type":"string","contentEncoding":"base64","anyOf":[{"type":"integer"}]});
        assert!(send("3.1.2", place, &none, &modern, &value).is_err());
    }
}

/// Encoded text is US-ASCII, so a part whose media type names that charset carries it.
#[test]
fn encoded_text_is_sent_under_us_ascii() {
    for edition in EDITIONS {
        let coded = match edition {
            "3.0.4" => json!({"type":"string","format":"byte"}),
            _ => json!({"type":"string","contentEncoding":"base64"}),
        };
        let send = |charset: &str, value: &str| {
            let encoding = json!({"contentType":format!("text/plain; charset={charset}")});
            let form = Place::Named("multipart/form-data");
            send(edition, form, &encoding, &coded, &json!(value)).map(|(_, _, body)| body)
        };
        let body = send("us-ascii", "YWI=").unwrap();
        assert!(
            body.contains(
                "Content-Type: text/plain; charset=us-ascii\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\nYWI=\r\n"
            ),
            "{edition} {body}"
        );
        assert!(send("us-ascii", "caf\u{e9}").is_err(), "{edition}");
        assert!(send("iso-8859-1", "YWI=").is_err(), "{edition}");
    }
}

/// The body or target that `value`, an array, gives under `schema`: as a field, as one with a style,
/// as the parts of a body, and as the parts nested in a part.
fn lists(edition: &str, schema: &Json, value: &Json) -> Vec<Result<String, Code>> {
    let mut found = Vec::new();
    let (default, styled) = (json!({}), json!({"style":"form"}));
    let (form, url) = ("multipart/form-data", "application/x-www-form-urlencoded");
    let mut places = vec![
        (Place::Named(form), &default),
        (Place::Named(url), &default),
    ];
    places.push((Place::Named(form), &styled));
    if edition.starts_with("3.2") {
        places.push((Place::Query, &default));
    }
    for (place, encoding) in places {
        let sent = send(edition, place, encoding, schema, value);
        found.push(
            sent.map(|(target, _, body)| target + &body)
                .map_err(|e| e.code()),
        );
    }
    if !edition.starts_with("3.2") {
        return found;
    }
    let mixed = "multipart/mixed";
    let nested =
        json!({"itemSchema":schema,"itemEncoding":{"contentType":mixed,"itemEncoding":{}}});
    for (declared, parts) in [
        (json!({"schema":schema,"itemEncoding":{}}), value.clone()),
        (nested, json!([value])),
    ] {
        let spec = json!({"openapi":edition,"servers":[{"url":"https://api.example"}],
            "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{mixed:declared}}}}}});
        let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
        let parts = parts.as_array().unwrap().iter();
        let request = document.operation_id("send").unwrap().request();
        let request = request.multipart(parts.map(|part| Part::value(exact(part))));
        let request = request.prepare().map_err(|e| e.code());
        found.push(request.map(|r| String::from_utf8(r.body().unwrap().to_vec()).unwrap()));
    }
    found
}

/// The media types and the coding that the description gives the field `v` with `schema`.
fn described(schema: &Json) -> (Vec<String>, Option<String>) {
    let form = "multipart/form-data";
    let spec = json!({"openapi":"3.2.1","servers":[{"url":"https://api.example"}],
        "paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{
            form:{"schema":{"properties":{"v":schema}}}}}}}}});
    let document = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
    let operation = document.operation_id("send").unwrap();
    let field = operation.describe_form_field(form, "v").unwrap();
    let representation = field.representation.unwrap();
    (representation.media_types, representation.content_encoding)
}

/// An ambiguous keyword gives the items of an array no schema either, whatever its entries say of
/// them, so each item is written as one that no schema describes.
#[test]
fn an_ambiguous_keyword_declares_no_items() {
    let values = [
        json!(["YWI="]),
        json!(["a", "caf"]),
        json!([1, true]),
        json!([{"m":1}]),
    ];
    for combiner in COMBINERS {
        for items in [
            json!({"items":{}}),
            json!({"items":{"type":"object"}}),
            json!({"items":{"type":"string","format":"binary"}}),
            json!({"items":{"type":"integer"}}),
            json!({"prefixItems":[{"type":"object"}],"items":{"type":"integer"}}),
        ] {
            let mut list = items.clone();
            list["type"] = json!("array");
            for other in [json!({"maxItems":3}), json!(true)] {
                let schema = json!({combiner:[list, other]});
                assert_eq!(described(&schema), described(&json!({})), "{schema}");
            }
            for value in &values {
                for other in [json!({"maxItems":3}), json!(true)] {
                    for entries in [[&list, &other], [&other, &list]] {
                        for (schema, plain) in [
                            (json!({combiner:entries}), json!({})),
                            (
                                json!({"type":"array",combiner:entries}),
                                json!({"type":"array"}),
                            ),
                        ] {
                            let expected = lists("3.2.1", &plain, value);
                            assert_eq!(expected.len(), 6);
                            assert_eq!(
                                lists("3.2.1", &schema, value),
                                expected,
                                "{schema} {value}"
                            );
                        }
                    }
                }
                // Items beside the keyword count, and those of a keyword whose entries give types.
                let mut beside = list.clone();
                beside[combiner] = json!([{"type":"array","items":{"type":"object"}}, true]);
                let mut schemas = vec![beside];
                if list.get("prefixItems").is_none() {
                    schemas.push(json!({combiner:[list, {"type":"string"}]}));
                }
                let expected = lists("3.2.1", &list, value);
                for schema in schemas {
                    assert_eq!(lists("3.2.1", &schema, value), expected, "{schema} {value}");
                }
            }
        }
        // OpenAPI 3.1 has no such rule.
        let objects = json!({"type":"array","items":{"type":"object"}});
        let schema = json!({combiner:[objects, {"maxItems":3}]});
        let value = json!(["a"]);
        assert_eq!(
            lists("3.1.2", &schema, &value),
            lists("3.1.2", &objects, &value)
        );
    }
}
