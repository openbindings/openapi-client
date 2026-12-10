#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::diagnostics::{Code, DiagnosticReason, YamlReason};
use dynamic_openapi_client::inspect::Method;
use dynamic_openapi_client::source::{SourceFormat, SourceOrigin};
use dynamic_openapi_client::{Document, Limits};
use request_case::*;

#[test]
fn empty_description_input_has_its_own_reason() {
    for source in ["", " \t\r\n"] {
        let error = Document::parse(source, None, Limits::default()).unwrap_err();
        assert_eq!(error.code(), Code::InvalidYaml);
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Yaml(YamlReason::EmptyInput))
        );
        assert!(error.to_string().starts_with("input is empty"));
        assert_eq!(error.source_bytes(), source.as_bytes());
    }
}

#[test]
fn yaml_tab_diagnostics_point_to_the_offending_byte() {
    let indentation = DiagnosticReason::Yaml(YamlReason::TabIndentation);
    let sequence_entry = DiagnosticReason::YamlSyntax {
        message: "'-' must be followed by a valid YAML whitespace".to_owned(),
    };
    for (source, line, column, reason) in [
        ("openapi: 3.1.0\ninfo:\n\ttitle: t\n", 3, 1, &indentation),
        (
            "openapi: 3.1.0\r\ninfo:\r\n    title: ''\r\n  \tversion: '1'\r\n",
            4,
            3,
            &indentation,
        ),
        ("info:\n  title: [\"café\n \tbad\"]\n", 3, 2, &indentation),
        ("info:\n  title: |\n\ttext\n", 3, 1, &indentation),
        (
            "info:\n  title: ok\n   \tallowed\n \t \n \tbad\n",
            5,
            2,
            &indentation,
        ),
        ("info:\n  title: ''\n \t  title: T\n", 3, 2, &indentation),
        ("items:\n  - \t  - value\n", 2, 5, &sequence_entry),
    ] {
        let error = Document::parse(source, None, Limits::default()).unwrap_err();
        assert_eq!(error.code(), Code::InvalidYaml, "{source:?}");
        assert_eq!(error.reason(), Some(reason), "{source:?}");
        assert_eq!(error.source_bytes(), source.as_bytes(), "{source:?}");
        let location = error.location().unwrap();
        let before = &source[..location.start];
        let actual_line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let actual_column = before.rsplit('\n').next().unwrap().chars().count() + 1;
        assert_eq!(
            (
                actual_line,
                actual_column,
                &source[location.start..location.end]
            ),
            (line, column, "\t"),
            "{source:?}",
        );
    }
}

#[test]
fn yaml_reports_the_under_indented_line_in_a_quoted_scalar() {
    let source = "openapi: 3.0.0\ninfo:\n  title: T\n  version: \"1\"\n  description: 'one\n\n    xx\ntwo at column zero'\npaths: {}\n";
    let error = Document::parse(source, None, Limits::default()).unwrap_err();
    assert_eq!(error.code(), Code::InvalidYaml);
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Yaml(YamlReason::QuotedScalarIndentation))
    );
    assert!(error.to_string().contains("under-indented"));
    let offset = source.find("two at column zero").unwrap();
    let location = error.location().unwrap();
    assert_eq!(location.start..location.end, offset..offset);
    assert_eq!(error.source_bytes(), source.as_bytes());
}

#[test]
fn other_yaml_syntax_failures_explain_the_parser_cause() {
    let error = Document::parse("x: 'unterminated", None, Limits::default()).unwrap_err();
    assert_eq!(error.code(), Code::InvalidYaml);
    assert!(matches!(
        error.reason(),
        Some(DiagnosticReason::YamlSyntax { message }) if message == "unclosed quote"
    ));
    assert!(error.to_string().contains("unclosed quote"));
    assert!(!error.to_string().contains("unterminated"));

    let error = Document::parse("x: @secret", None, Limits::default()).unwrap_err();
    assert!(error.to_string().contains("unexpected character U+0040"));
    assert!(!error.to_string().contains('@'));
    assert!(!error.to_string().contains("secret"));
}

#[test]
fn unexpected_yaml_character_points_at_its_source_bytes() {
    for source in [
        "info:\n  title: Acc\u{009f}ounts",
        "info:\n  title: \"all ok \u{009f} here\"",
        "info:\r\n  title: 多行\r\n    café\u{009f}text",
    ] {
        let error = Document::parse(source, None, Limits::default()).unwrap_err();
        assert_eq!(error.code(), Code::InvalidYaml);
        let location = error.location().unwrap();
        let start = source.find('\u{009f}').unwrap();
        assert_eq!(
            location.start..location.end,
            start..start + '\u{009f}'.len_utf8()
        );
        assert!(matches!(
            error.reason(),
            Some(DiagnosticReason::YamlSyntax { message })
                if message == "unexpected character U+009F (C1 control character)"
        ));
    }
}

#[test]
fn one_document_api_prepares_equivalent_json_and_yaml() {
    let json = br#"{"openapi":"3.1.0","servers":[{"url":"https://example.test"}],"paths":{"/items":{"get":{"operationId":"list","responses":{"200":{"description":"ok"}}}}}}"#;
    let yaml = b"openapi: 3.1.0\nservers: [{url: 'https://example.test'}]\npaths:\n  /items:\n    get:\n      operationId: list\n      responses:\n        '200': {description: ok}\n";
    for bytes in [json.as_slice(), yaml.as_slice()] {
        let document =
            Document::parse(bytes, Some("https://example.test/spec"), Limits::default()).unwrap();
        assert_eq!(document.source().as_bytes(), bytes);
        let operation = document.operation_id("list").unwrap();
        let prepared = operation.request().prepare().unwrap();
        assert_eq!(prepared.method(), Method::Get);
        assert_eq!(prepared.target(), "https://example.test/items");
    }
}

#[test]
fn diagnostic_and_retained_value_trace_use_original_yaml_definition() {
    let yaml = "openapi: 3.1.0\nservers: [{url: 'https://example.test'}]\nx-p: &p {name: id, in: path, required: true, schema: {type: string}}\npaths:\n  /items/{id}:\n    get:\n      operationId: get\n      parameters: [*p]\n      responses:\n        '200': {description: ok}\n";
    let document = Document::parse(yaml, None, Limits::default()).unwrap();
    assert_eq!(document.format(), SourceFormat::Yaml);
    let operation = document.operation_id("get").unwrap();
    let error = operation.request().prepare().unwrap_err();
    let diagnostic = &error;
    assert_eq!(diagnostic.code(), Code::MissingInput);
    let location = diagnostic.location().unwrap();
    assert!(yaml[location.start..location.end].contains("name: id"));
    assert_eq!(
        diagnostic.source_context().unwrap().origin,
        SourceOrigin::Authored
    );
    let value = document
        .root()
        .pointer("/paths/~1items~1{id}/get/parameters/0")
        .unwrap();
    let trace = value.source_trace();
    drop(document);
    drop(operation);
    drop(value);
    assert_eq!(trace.alias_uses[0].raw(), "*p");
    assert!(trace.authored.unwrap().raw().contains("name: id"));
}

#[test]
fn server_and_body_refusals_keep_yaml_definition_and_alias_locations() {
    let yaml = "openapi: 3.1.2\nx-server: &s {url: 'https://bad host'}\nservers: [*s]\npaths:\n  /items:\n    get:\n      operationId: list\n      responses: {'200': {description: ok}}\n";
    let document = Document::parse(yaml, None, Limits::default()).unwrap();
    let error = document
        .operation_id("list")
        .unwrap()
        .request()
        .prepare()
        .unwrap_err();
    let diagnostic = error;
    let location = diagnostic.location().unwrap();
    assert!(yaml[location.start..location.end].contains("https://bad host"));
    assert_eq!(
        diagnostic.source_context().unwrap().origin,
        SourceOrigin::Authored
    );
    assert!(
        diagnostic
            .related()
            .iter()
            .any(|p| &yaml[p.start..p.end] == "*s")
    );

    let yaml = "openapi: 3.1.2\nservers: [{url: 'https://example.test'}]\nx-data: &data {message: longer-than-body-limit}\nx-use: *data\npaths:\n  /items:\n    post:\n      operationId: create\n      requestBody:\n        content:\n          application/json: {schema: {type: object}}\n      responses: {'200': {description: ok}}\n";
    let limits = Limits {
        body_bytes: 8,
        ..Limits::default()
    };
    let document = Document::parse(yaml, None, limits).unwrap();
    // Explicit CaseInput reaches the body preparation diagnostic. The ordinary
    // builder applies its earlier body-size admission with caller CaseBody context.
    let diagnostic = document
        .operation_id("create")
        .unwrap()
        .prepare_case(&CaseInput {
            body: CaseBody::Json(document.root().get("x-use").unwrap()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(diagnostic.code(), Code::Limit);
    let location = diagnostic.location().unwrap();
    assert!(yaml[location.start..location.end].contains("message: longer-than-body-limit"));
    assert_eq!(
        diagnostic.source_context().unwrap().origin,
        SourceOrigin::Authored
    );
    assert!(
        diagnostic
            .related()
            .iter()
            .any(|p| &yaml[p.start..p.end] == "*data")
    );
}
