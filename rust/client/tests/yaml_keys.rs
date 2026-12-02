use dynamic_openapi_client::Limits;
use dynamic_openapi_client::diagnostics::{DiagnosticReason, YamlReason};
use dynamic_openapi_client::graph::{DocumentBuilder, GraphLimits, ResourceInput, YamlKeys};

// Hand-written YAML usually leaves status codes unquoted, as here in both resources.
const ENTRY: &str = "openapi: 3.1.0
info: {title: Pets, version: '1'}
servers: [{url: 'https://api.example'}]
paths:
  /pets:
    get:
      operationId: listPets
      responses:
        200: {description: ok}
        404: {$ref: 'shared.yaml#/components/responses/404'}
";
const SHARED: &str = "components:
  responses:
    404: {description: missing}
";

fn input(uri: &str, text: &str, keys: YamlKeys) -> ResourceInput {
    ResourceInput::at(uri, text.as_bytes())
        .unwrap()
        .yaml_keys(keys)
}

#[test]
fn unquoted_status_keys_are_refused_unless_read_as_text() {
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let error = builder
        .add(input(
            "https://docs.example/openapi.yaml",
            ENTRY,
            YamlKeys::default(),
        ))
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Yaml(YamlReason::NonStringKey))
    );

    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(input(
            "https://docs.example/openapi.yaml",
            ENTRY,
            YamlKeys::ScalarText,
        ))
        .unwrap();
    builder
        .add(input(
            "https://docs.example/shared.yaml",
            SHARED,
            YamlKeys::ScalarText,
        ))
        .unwrap();
    let document = builder.build(entry).unwrap();
    let root = document.root();
    assert_eq!(
        root.pointer("/paths/~1pets/get/responses/200/description")
            .unwrap()
            .as_str(),
        Some("ok")
    );
    assert_eq!(document.operations().len(), 1);
    assert!(document.discovery_complete());
}
