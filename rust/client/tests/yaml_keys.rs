use dynamic_openapi_client::diagnostics::{DiagnosticReason, YamlReason};
use dynamic_openapi_client::graph::{DocumentBuilder, GraphLimits, ResourceInput, YamlKeys};
use dynamic_openapi_client::{Document, Limits};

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
fn unquoted_status_keys_are_read_as_text_unless_strings_are_chosen() {
    // OAS 3.0.4 and 3.1.2 §4.2: keys are strings under the YAML Failsafe schema,
    // which reads a plain 200 as the string "200".
    assert_eq!(YamlKeys::default(), YamlKeys::ScalarText);
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(ResourceInput::at("https://docs.example/openapi.yaml", ENTRY.as_bytes()).unwrap())
        .unwrap();
    builder
        .add(ResourceInput::at("https://docs.example/shared.yaml", SHARED.as_bytes()).unwrap())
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

    // Document::parse reads keys the same way.
    let document = Document::parse(ENTRY, None, Limits::default()).unwrap();
    assert_eq!(
        document
            .root()
            .pointer("/paths/~1pets/get/responses/200/description")
            .unwrap()
            .as_str(),
        Some("ok")
    );

    // The strict reading is an opt-in.
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let error = builder
        .add(input(
            "https://docs.example/openapi.yaml",
            ENTRY,
            YamlKeys::Strings,
        ))
        .unwrap_err();
    assert_eq!(
        error.reason(),
        Some(&DiagnosticReason::Yaml(YamlReason::NonStringKey))
    );
}
