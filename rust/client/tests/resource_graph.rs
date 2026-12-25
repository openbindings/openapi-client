#[path = "support/request_case.rs"]
mod request_case;
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, form::*, graph::*, inspect::*};
use request_case::*;
use std::{collections::HashMap, sync::Arc};

struct GraphFixture {
    name: &'static str,
    resources: Vec<(&'static str, &'static [u8])>,
    checks: Vec<(
        &'static str,
        &'static str,
        ReferenceKind,
        &'static str,
        &'static str,
    )>,
}
include!("graph-fixtures/cases.rs");
fn input(uri: &str, bytes: &[u8]) -> ResourceInput {
    ResourceInput::at(uri, Arc::<[u8]>::from(bytes)).unwrap()
}
fn root(parameter: &str) -> Vec<u8> {
    format!(r##"{{"openapi":"3.2.1","info":{{"title":"Graph","version":"1"}},"servers":[{{"url":"https://api.example"}}],"paths":{{"/ok":{{"get":{{"operationId":"ok","responses":{{"200":{{"description":"ok"}}}}}}}},"/x":{{"get":{{"operationId":"x","parameters":[{{"$ref":"{parameter}"}}],"responses":{{"200":{{"description":"ok"}}}}}}}}}}}}"##).into_bytes()
}

#[test]
fn frozen_all_family_json_yaml_protocol_graphs_and_request() {
    for fixture in graphs() {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let mut ids = HashMap::new();
        for (uri, bytes) in fixture.resources {
            ids.insert(uri, builder.add(input(uri, bytes)).unwrap());
        }
        let doc = builder
            .build(ids["https://docs.example/api/entry"])
            .unwrap();
        assert!(
            doc.discovery_complete(),
            "{}: {:?}",
            fixture.name,
            doc.graph_issues().collect::<Vec<_>>()
        );
        assert_eq!(doc.operations().count(), 3, "{}", fixture.name);
        for (source, pointer, kind, target, target_pointer) in fixture.checks {
            let source = doc.resource(ids[source]).unwrap();
            let site = source.protocol_at(pointer, kind).unwrap();
            let resolved = doc.resolve_protocol(&site).unwrap();
            let expected = doc
                .resource(ids[target])
                .unwrap()
                .root()
                .pointer(target_pointer)
                .unwrap();
            assert_eq!(
                resolved.target.source_context(),
                expected.source_context(),
                "{} {pointer}",
                fixture.name
            );
            assert_eq!(
                resolved.target.location().pointer,
                target_pointer,
                "{}",
                fixture.name
            );
            assert!(resolved.canonical);
        }
        let request = doc
            .operation_id("getThing")
            .unwrap()
            .request()
            .parameter(ParameterLocation::Query, "id", &"42")
            .credential(
                "Shared",
                Credential::api_key("disposable", vec!["https://api.example".into()]),
            )
            .prepare()
            .unwrap();
        assert_eq!(request.method(), Method::Get);
        assert_eq!(
            request.target(),
            "https://api.example/things?id=42",
            "{}",
            fixture.name
        );
        assert!(
            request
                .headers()
                .iter()
                .any(|h| h.name() == "X-Key" && h.value() == b"disposable")
        );
    }
}

#[test]
fn missing_bytes_recover_uniformly_without_mutating_old_snapshots() {
    let doc = Document::parse(
        root("params"),
        Some("https://docs.example/root"),
        Limits::default(),
    )
    .unwrap();
    let op = doc.operation_id("x").unwrap();
    let direct = op.prepare_case(&CaseInput::default()).unwrap_err();
    let fluent = op.request().prepare().unwrap_err();
    let effective = op.describe().unwrap_err();
    for error in [&direct, &fluent, &effective] {
        assert_eq!(error.code(), Code::ResourceUnavailable);
        let need = error.resource_need().expect("uniform corrective need");
        assert_eq!(need.kind(), ResourceNeedKind::Bytes);
        assert_eq!(need.requested_uri(), Some("https://docs.example/params"));
        assert_eq!(need.reference_kind(), Some(ReferenceKind::Parameter));
        assert_eq!(need.source().as_str(), Some("params"));
    }
    assert!(
        doc.operation_id("ok")
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
    let mut builder = DocumentBuilder::from_document(&doc);
    builder
        .supply(
            direct.resource_need().unwrap(),
            input(
                "https://docs.example/params",
                br#"{"name":"q","in":"query","schema":{"type":"string"}}"#,
            ),
        )
        .unwrap();
    let completed = builder.build(doc.entry_resource().id()).unwrap();
    assert!(
        completed
            .operation_id("x")
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
    assert_eq!(
        op.prepare_case(&CaseInput::default()).unwrap_err().code(),
        Code::ResourceUnavailable
    );
    #[cfg(feature = "qualification")]
    assert!(qualification::cached_operations(&doc) > 0);
}

#[test]
fn layout_enrichment_preserves_source_identity_and_rejects_stale_needs_sites() {
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(input("https://docs.example/root", &root("bundle#/p")))
        .unwrap();
    let bundle = builder.add(input("https://docs.example/bundle", br#"{"p":{"name":"q","in":"query","schema":{}},"payload":{"$id":"https://evil.example/data"}}"#)).unwrap();
    let old = builder.build(entry).unwrap();
    let old_source = old.resource(bundle).unwrap().root().source_context();
    let error = old
        .operation_id("x")
        .unwrap()
        .prepare_case(&CaseInput::default())
        .unwrap_err();
    let need = error.resource_need().unwrap();
    assert_eq!(need.kind(), ResourceNeedKind::Layout);
    let old_site = old
        .protocol_at("/paths/~1x/get/parameters/0", ReferenceKind::Parameter)
        .unwrap();
    let layout = ResourceLayout::new().protocol("/p", ReferenceKind::Parameter, Edition::OpenApi32);
    let mut repair = DocumentBuilder::from_document(&old);
    repair.apply_layout(need, layout.clone()).unwrap();
    let new = repair.build(entry).unwrap();
    assert_eq!(
        new.resource(bundle).unwrap().root().source_context(),
        old_source
    );
    assert_eq!(
        new.resolve_protocol(&old_site).unwrap_err().code(),
        Code::SnapshotMismatch
    );
    assert_eq!(
        DocumentBuilder::from_document(&new)
            .apply_layout(need, layout)
            .unwrap_err()
            .code(),
        Code::SnapshotMismatch
    );
    let site = new
        .protocol_at("/paths/~1x/get/parameters/0", ReferenceKind::Parameter)
        .unwrap();
    assert!(new.resolve_protocol(&site).is_ok());
    assert!(
        new.operation_id("x")
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
    assert_eq!(
        old.operation_id("x")
            .unwrap()
            .prepare_case(&CaseInput::default())
            .unwrap_err()
            .code(),
        Code::ResourceLayoutRequired
    );
    let mut conflict = DocumentBuilder::from_document(&new);
    assert_eq!(
        conflict
            .enrich_layout(
                bundle,
                ResourceLayout::new().protocol("/p", ReferenceKind::Response, Edition::OpenApi32)
            )
            .unwrap_err()
            .code(),
        Code::ConflictingObjectContext
    );
}

#[test]
fn incomplete_path_discovery_does_not_block_an_explicit_usable_path() {
    let bytes = br##"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/known":{"get":{"operationId":"duplicate","responses":{"200":{"description":"ok"}}}},"/other":{"$ref":"parts"}}}"##;
    let old = Document::parse(bytes, Some("https://docs.example/root"), Limits::default()).unwrap();
    assert!(!old.discovery_complete());
    assert_eq!(
        old.operation_id("duplicate").unwrap_err().code(),
        Code::IncompleteDiscovery
    );
    assert!(
        old.operation("/known", Method::Get)
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
    let error = old.operation("/other", Method::Get).unwrap_err();
    let mut builder = DocumentBuilder::from_document(&old);
    builder
        .supply(
            error.resource_need().unwrap(),
            input(
                "https://docs.example/parts",
                br#"{"get":{"operationId":"duplicate","responses":{"200":{"description":"ok"}}}}"#,
            ),
        )
        .unwrap();
    let complete = builder.build(old.entry_resource().id()).unwrap();
    assert!(complete.discovery_complete());
    assert_eq!(
        complete.operation_id("duplicate").unwrap_err().code(),
        Code::AmbiguousOperation
    );
    assert!(
        complete
            .operation("/other", Method::Get)
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
}

#[test]
fn declared_self_does_not_rebase_servers_and_aliases_are_unconditional() {
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder.add(input("https://retrieval.example/dir/root", br##"{"openapi":"3.2.1","$self":"https://identity.example/root#self","servers":[{"url":"./api"}],"paths":{"/x":{"$ref":"parts"}}}"##)
        .aliases(["https://requested.example/start".into(), "https://requested.example/hop".into()]).unwrap()).unwrap();
    builder
        .add(input(
            "https://identity.example/parts",
            br#"{"get":{"responses":{"200":{"description":"ok"}}}}"#,
        ))
        .unwrap();
    let doc = builder.build(entry).unwrap();
    let ready = doc
        .operation("/x", Method::Get)
        .unwrap()
        .prepare_case(&CaseInput::default())
        .unwrap();
    assert_eq!(ready.target(), "https://retrieval.example/dir/api/x");
    assert_eq!(doc.entry_resource().aliases().count(), 3);
}

#[test]
fn security_uri_keys_recover_and_exact_uri_like_names_take_precedence() {
    let bytes = br##"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/x":{"get":{"security":[{"scheme":[]}],"responses":{"200":{"description":"ok"}}}}}}"##;
    let doc = Document::parse(bytes, Some("https://docs.example/root"), Limits::default()).unwrap();
    let op = doc.operation("/x", Method::Get).unwrap();
    let direct = op.prepare_case(&CaseInput::default()).unwrap_err();
    let effective = op.describe().unwrap_err();
    let fluent = op.request().prepare().unwrap_err();
    for error in [&direct, &effective, &fluent] {
        let need = error
            .resource_need()
            .expect("URI-key need at every public boundary");
        assert_eq!(need.requested_uri(), Some("https://docs.example/scheme"));
        assert_eq!(need.reference_kind(), Some(ReferenceKind::SecurityScheme));
    }
    let mut builder = DocumentBuilder::from_document(&doc);
    builder
        .supply(
            direct.resource_need().unwrap(),
            input(
                "https://docs.example/scheme",
                br#"{"type":"apiKey","in":"header","name":"X-External"}"#,
            ),
        )
        .unwrap();
    let fixed = builder.build(doc.entry_resource().id()).unwrap();
    let ready = fixed
        .operation("/x", Method::Get)
        .unwrap()
        .request()
        .credential(
            "scheme",
            Credential::api_key("test", vec!["https://api.example".into()]),
        )
        .prepare()
        .unwrap();
    assert!(ready.headers().iter().any(|h| h.name() == "X-External"));
    let named = br##"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"components":{"securitySchemes":{"https://unavailable.example/scheme":{"type":"apiKey","in":"header","name":"X-Named"}}},"paths":{"/x":{"get":{"security":[{"https://unavailable.example/scheme":[]}],"responses":{"200":{"description":"ok"}}}}}}"##;
    let doc = Document::parse(named, None, Limits::default()).unwrap();
    let ready = doc
        .operation("/x", Method::Get)
        .unwrap()
        .request()
        .credential(
            "https://unavailable.example/scheme",
            Credential::api_key("test", vec!["https://api.example".into()]),
        )
        .prepare()
        .unwrap();
    assert!(ready.headers().iter().any(|h| h.name() == "X-Named"));
}

#[test]
fn descriptor_width_does_not_spend_reference_chain_depth() {
    let parameters = (0..129)
        .map(|i| serde_json::json!({"name":format!("p{i}"),"in":"query","schema":{}}))
        .collect::<Vec<_>>();
    let bytes = serde_json::json!({"openapi":"3.2.1","paths":{"/x":{"get":{"parameters":parameters,"responses":{"200":{"description":"ok"}}}}}}).to_string();
    let limits = Limits {
        reference_steps: 1,
        ..Limits::default()
    };
    let doc = Document::parse(bytes, None, limits).unwrap();
    assert_eq!(
        doc.operation("/x", Method::Get)
            .unwrap()
            .describe()
            .unwrap()
            .parameters
            .len(),
        129
    );
}

#[test]
fn conflicting_identity_and_unrelated_malformed_input_do_not_replace_existing_source() {
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(input(
            "https://docs.example/root",
            &root("#/components/parameters/p"),
        ))
        .unwrap();
    let error = builder
        .add(input(
            "https://docs.example/root",
            br#"{"openapi":"3.2.1","paths":{}}"#,
        ))
        .unwrap_err();
    assert_eq!(error.code(), Code::IdentityCollision);
    assert!(
        builder
            .add(input("https://docs.example/bad", b"{"))
            .is_err()
    );
    let doc = builder.build(entry).unwrap();
    assert!(
        doc.operation("/ok", Method::Get)
            .unwrap()
            .prepare_case(&CaseInput::default())
            .is_ok()
    );
    assert_eq!(doc.resources().count(), 1);
}

#[test]
fn relative_self_keeps_private_addresses_local_without_a_retrieval_uri() {
    let source = br#"{"openapi":"3.2.1","$self":"","paths":{}}"#;
    let doc =
        Document::parse(source, Some("https://docs.example/root"), Limits::default()).unwrap();
    assert_eq!(
        doc.entry_resource().description_base(),
        Some("https://docs.example/root")
    );
    for canonical in ["", "sub/api.json", "sub/api.json#identity"] {
        let source = serde_json::json!({"openapi":"3.2.1", "$self":canonical, "paths":{
            "/local":{"$ref":"#/components/pathItems/items"},
            "/unknown":{"$ref":"other.json#/components/pathItems/items"}
        }, "components":{"pathItems":{"items":{"get":{}}}}});
        let doc = Document::parse(source.to_string(), None, Limits::default()).unwrap();
        assert_eq!(doc.entry_resource().description_base(), None);
        assert!(doc.operation("/local", Method::Get).is_ok());
        let site = doc
            .protocol_at("/paths/~1unknown", ReferenceKind::PathItem)
            .unwrap();
        let error = doc.resolve_protocol(&site).unwrap_err();
        assert_eq!(error.code(), Code::MissingReference);
        assert!(error.resource_need().is_none());
    }
}

#[test]
fn reference_metadata_overrides_only_fields_supported_by_the_target_kind() {
    for (version, summary) in [("3.0.4", "target"), ("3.1.2", "near"), ("3.2.1", "near")] {
        let bytes = serde_json::json!({"openapi":version,"paths":{},"components":{
            "examples":{"Use":{"$ref":"#/components/examples/Target","summary":"near","description":"near description"},"Target":{"summary":"target","description":"target description","value":{"$ref":"https://inert.example/value"}}},
            "callbacks":{"Use":{"$ref":"#/components/callbacks/Target","summary":"ignored","description":"ignored"},"Target":{}}
        }}).to_string();
        let doc = Document::parse(bytes, None, Limits::default()).unwrap();
        let site = doc
            .protocol_at("/components/examples/Use", ReferenceKind::Example)
            .unwrap();
        let resolved = doc.resolve_protocol(&site).unwrap();
        assert_eq!(resolved.summary.unwrap().as_str(), Some(summary));
        assert_eq!(
            resolved.description.unwrap().as_str(),
            Some(if version.starts_with("3.0") {
                "target description"
            } else {
                "near description"
            })
        );
        let site = doc
            .protocol_at("/components/callbacks/Use", ReferenceKind::Callback)
            .unwrap();
        let resolved = doc.resolve_protocol(&site).unwrap();
        assert!(resolved.summary.is_none() && resolved.description.is_none());
    }
}

#[test]
fn issues_and_first_corrective_need_follow_authored_path_order() {
    let doc = Document::parse(
        br#"{"openapi":"3.2.1","paths":{"/z":{"$ref":"z"},"/a":{"$ref":"a"}}}"#,
        Some("https://docs.example/root"),
        Limits::default(),
    )
    .unwrap();
    let paths = doc
        .graph_issues()
        .map(|e| e.location().unwrap().pointer.clone())
        .collect::<Vec<_>>();
    assert_eq!(paths, ["/paths/~1z/$ref", "/paths/~1a/$ref"]);
    let error = doc.operation_id("unknown").unwrap_err();
    assert_eq!(
        error.resource_need().unwrap().requested_uri(),
        Some("https://docs.example/z")
    );
}

#[test]
fn alias_and_layout_admission_are_bounded_before_indexing_or_idempotent_growth() {
    let source = br#"{"openapi":"3.2.1","paths":{}}"#;
    let mut caps = GraphLimits::default();
    caps.identities = 3;
    let mut builder = DocumentBuilder::new(Limits::default(), caps);
    let entry = builder
        .add(
            input("https://docs.example/root", source)
                .aliases([
                    "https://docs.example/a".into(),
                    "https://docs.example/b".into(),
                ])
                .unwrap(),
        )
        .unwrap();
    let error = builder
        .add(
            input("https://docs.example/root", source)
                .aliases(["https://docs.example/c".into()])
                .unwrap(),
        )
        .unwrap_err();
    assert!(matches!(
        error.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::GraphIdentities,
            maximum: 3,
            actual: 4
        })
    ));
    let doc = builder.build(entry).unwrap();
    assert_eq!(doc.entry_resource().aliases().count(), 3);
    let cancelled = Cancellation::default();
    cancelled.cancel();
    let error = DocumentBuilder::from_document(&doc)
        .add_with_cancellation(input("https://docs.example/root", source), &cancelled)
        .unwrap_err();
    assert_eq!(error.code(), Code::Cancelled);
    let mut caps = GraphLimits::default();
    caps.metadata_bytes = "https://docs.example/root".len() * 3 - 1;
    let error = DocumentBuilder::new(Limits::default(), caps)
        .add(input("https://docs.example/root", source))
        .unwrap_err();
    assert!(matches!(
        error.reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::GraphMetadataBytes,
            ..
        })
    ));
    let mut caps = GraphLimits::default();
    caps.layout_roots = 2;
    let mut builder = DocumentBuilder::new(Limits::default(), caps);
    let id = builder
        .add(input(
            "https://docs.example/bundle",
            br#"{"p":{"name":"q","in":"query"}}"#,
        ))
        .unwrap();
    let mut wide = ResourceLayout::new();
    for i in 0..1000 {
        wide = wide.protocol(
            format!("/p{i}"),
            ReferenceKind::Parameter,
            Edition::OpenApi32,
        );
    }
    assert!(matches!(
        builder.enrich_layout(id, wide).unwrap_err().reason(),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::GraphLayouts,
            maximum: 2,
            actual: 1000
        })
    ));
}

#[test]
fn observable_local_validation_issues_do_not_hide_operation_ids() {
    let source = r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/bad":{"additionalOperations":{"bad token":{"operationId":"invalid"}}},"/scalar":42,"/healthy":{"get":{"operationId":"healthy"}}}}"#;
    let doc = Document::parse(source, None, Limits::default()).unwrap();
    assert!(doc.discovery_complete());
    assert_eq!(doc.graph_issues().count(), 2);
    assert!(
        doc.operation_id("healthy")
            .unwrap()
            .request()
            .prepare()
            .is_ok()
    );
    assert_eq!(
        doc.operation_id("invalid").unwrap_err().code(),
        Code::MissingOperation
    );
}

#[test]
fn uri_like_exact_security_name_does_not_infer_unrelated_supplied_bundle() {
    let root = r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"paths":{"/":{"get":{"security":[{"https://docs.example/fragment":[]}]}}},"components":{"securitySchemes":{"https://docs.example/fragment":{"type":"apiKey","in":"header","name":"X-Auth"}}}}"#;
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(ResourceInput::at("https://docs.example/root", root.as_bytes()).unwrap())
        .unwrap();
    builder
        .add(
            ResourceInput::at(
                "https://docs.example/fragment",
                br#"{"name":"id","in":"query"}"#.as_slice(),
            )
            .unwrap()
            .layout(ResourceLayout::new().protocol(
                "",
                ReferenceKind::Parameter,
                Edition::OpenApi32,
            )),
        )
        .unwrap();
    let doc = builder.build(entry).unwrap();
    let description = doc.operation("/", Method::Get).unwrap().describe().unwrap();
    assert_eq!(
        description.security[0].requirements[0].name,
        "https://docs.example/fragment"
    );
}

#[test]
fn nested_and_positional_encoding_headers_are_32_protocol_positions_only() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let source = format!(
            r##"{{"openapi":"{version}","paths":{{"/":{{"post":{{"requestBody":{{"examples":{{"inert":{{"$ref":"missing"}}}},"content":{{"multipart/mixed":{{"prefixEncoding":[{{"headers":{{"X-First":{{"$ref":"#/components/headers/H"}}}}}}],"itemEncoding":{{"encoding":{{"nested":{{"headers":{{"X-Nested":{{"$ref":"#/components/headers/H"}}}}}}}}}}}}}}}}}}}}}},"components":{{"headers":{{"H":{{"schema":{{"type":"string"}}}}}}}}}}"##
        );
        let doc = Document::parse(source, None, Limits::default()).unwrap();
        for pointer in [
            "/paths/~1/post/requestBody/content/multipart~1mixed/prefixEncoding/0/headers/X-First",
            "/paths/~1/post/requestBody/content/multipart~1mixed/itemEncoding/encoding/nested/headers/X-Nested",
        ] {
            let site = doc.protocol_at(pointer, ReferenceKind::Header);
            if version == "3.2.1" {
                assert_eq!(
                    doc.resolve_protocol(&site.unwrap())
                        .unwrap()
                        .target
                        .location()
                        .pointer,
                    "/components/headers/H"
                );
            } else {
                assert_eq!(site.unwrap_err().code(), Code::WrongReferenceKind);
            }
        }
        assert_eq!(
            doc.protocol_at(
                "/paths/~1/post/requestBody/examples/inert",
                ReferenceKind::Example
            )
            .unwrap_err()
            .code(),
            Code::WrongReferenceKind
        );
    }
}

#[test]
fn selected_form_header_references_use_uniform_graph_recovery() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let source = serde_json::json!({"openapi":version,"servers":[{"url":"https://api.example"}],"paths":{"/":{"post":{"operationId":"send","requestBody":{"content":{"multipart/form-data":{"schema":{"type":"object","properties":{"x":{"type":"string"}}},"encoding":{"x":{"headers":{"Content-Transfer-Encoding":{"$ref":"header"},"X-Left-Out":{"$ref":"inert-missing"},"Content-Type":{"$ref":"inert-missing-header"}}}}}}}}}}});
        let old = Document::parse(
            source.to_string(),
            Some("https://docs.example/root"),
            Limits::default(),
        )
        .unwrap();
        let error = old
            .operation_id("send")
            .unwrap()
            .request()
            .form_fields([FormField::value("x", &"value", Limits::default()).unwrap()])
            .prepare()
            .unwrap_err();
        assert_eq!(error.code(), Code::ResourceUnavailable);
        let need = error.resource_need().unwrap();
        assert_eq!(need.requested_uri(), Some("https://docs.example/header"));
        assert_eq!(need.reference_kind(), Some(ReferenceKind::Header));
        assert!(
            need.source()
                .location()
                .pointer
                .ends_with("/headers/Content-Transfer-Encoding/$ref")
        );
        for required in [false, true] {
            let header = format!(r#"{{"required":{required},"schema":{{"type":"string"}}}}"#);
            let mut repair = DocumentBuilder::from_document(&old);
            repair
                .supply(
                    need,
                    input("https://docs.example/header", header.as_bytes()),
                )
                .unwrap();
            let new = repair.build(old.entry_resource().id()).unwrap();
            let result = new
                .operation_id("send")
                .unwrap()
                .request()
                .form_fields([FormField::value("x", &"value", Limits::default()).unwrap()])
                .prepare();
            let request = result.unwrap();
            assert!(
                std::str::from_utf8(request.body().map(AsRef::as_ref).unwrap())
                    .unwrap()
                    .contains("\r\n\r\nvalue\r\n")
            );
        }
        assert_eq!(
            old.operation_id("send")
                .unwrap()
                .request()
                .form_fields([FormField::value("x", &"value", Limits::default()).unwrap()])
                .prepare()
                .unwrap_err()
                .code(),
            Code::ResourceUnavailable
        );
    }
}

#[test]
fn mounted_resource_need_survives_later_local_path_validation_issue() {
    let source = r#"{"openapi":"3.2.1","paths":{"/mount":{"$ref":"missing","additionalOperations":{"bad token":{}}},"/ok":{"get":{"operationId":"ok"}}}}"#;
    let doc =
        Document::parse(source, Some("https://docs.example/root"), Limits::default()).unwrap();
    assert!(!doc.discovery_complete());
    let error = doc.operation_id("ok").unwrap_err();
    assert_eq!(error.code(), Code::IncompleteDiscovery);
    assert_eq!(
        error.resource_need().unwrap().requested_uri(),
        Some("https://docs.example/missing")
    );
    assert_eq!(
        doc.graph_issues()
            .next()
            .unwrap()
            .resource_need()
            .unwrap()
            .requested_uri(),
        Some("https://docs.example/missing")
    );
}

#[test]
fn empty_anonymous_reference_is_same_document_and_still_checks_cycles() {
    for retrieval in [None, Some("https://docs.example/part")] {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let entry = builder
            .add(input(
                "https://docs.example/root",
                include_bytes!("graph-fixtures/repair-parts.json"),
            ))
            .unwrap();
        let bytes = include_bytes!("graph-fixtures/repair-empty-part.json").as_slice();
        let fragment = match retrieval {
            Some(uri) => input(uri, bytes),
            None => ResourceInput::anonymous(bytes),
        }
        .layout(ResourceLayout::new().protocol(
            "",
            ReferenceKind::PathItem,
            Edition::OpenApi32,
        ));
        let id = builder.add(fragment).unwrap();
        let document = builder.build(entry).unwrap();
        let source = document.resource(id).unwrap();
        assert_eq!(source.retrieval_uri(), retrieval);
        assert_eq!(source.description_base(), retrieval);
        let site = source.protocol_at("", ReferenceKind::PathItem).unwrap();
        let error = document.resolve_protocol(&site).unwrap_err();
        assert_eq!(error.code(), Code::ReferenceCycle);
        assert_eq!(error.source_context(), Some(source.root().source_context()));
        assert!(error.resource_need().is_none());
    }
}

#[test]
fn security_uri_edges_consume_graph_quota_but_exact_names_do_not() {
    for maximum in [0, 1] {
        let mut limits = GraphLimits::default();
        limits.reference_edges = maximum;
        let mut builder = DocumentBuilder::new(Limits::default(), limits);
        let entry = builder
            .add(input(
                "https://docs.example/root",
                include_bytes!("graph-fixtures/repair-security-edge-entry.json"),
            ))
            .unwrap();
        builder
            .add(input(
                "https://defs.example/security",
                include_bytes!("graph-fixtures/repair-security-edge-defs.json"),
            ))
            .unwrap();
        let result = builder.build(entry);
        if maximum == 0 {
            let error = result.unwrap_err();
            assert_eq!(error.code(), Code::Limit);
            assert_eq!(
                error.reason(),
                Some(&DiagnosticReason::Limit {
                    kind: LimitKind::GraphReferenceEdges,
                    maximum: 0,
                    actual: 1
                })
            );
            assert_eq!(
                error.location().unwrap().pointer,
                "/paths/~1run/get/security/0/https:~1~1defs.example~1security#~1components~1securitySchemes~1T"
            );
        } else {
            let doc = result.unwrap();
            let request = doc
                .operation("/run", Method::Get)
                .unwrap()
                .request()
                .credential(
                    "https://defs.example/security#/components/securitySchemes/T",
                    Credential::api_key("dummy", vec!["https://api.example".into()]),
                )
                .prepare()
                .unwrap();
            assert!(request.target().starts_with("https://api.example/run"));
        }
    }
    let source = r#"{"openapi":"3.2.1","servers":[{"url":"https://api.example"}],"security":[{"https://defs.example/T":[]}],"components":{"securitySchemes":{"https://defs.example/T":{"type":"apiKey","in":"header","name":"X-Auth"}}},"paths":{"/":{"get":{}}}}"#;
    let mut limits = GraphLimits::default();
    limits.reference_edges = 0;
    let mut builder = DocumentBuilder::new(Limits::default(), limits);
    let entry = builder
        .add(input("https://docs.example/root", source.as_bytes()))
        .unwrap();
    let doc = builder.build(entry).unwrap();
    assert!(
        doc.operation("/", Method::Get)
            .unwrap()
            .request()
            .credential(
                "https://defs.example/T",
                Credential::api_key("dummy", vec!["https://api.example".into()])
            )
            .prepare()
            .is_ok()
    );
}

#[test]
fn local_references_name_the_targets_that_need_a_layout() {
    let source = br##"{"openapi":"3.1.2","info":{"title":"Local","version":"1"},"paths":{"/x":{"get":{
        "parameters":[{"$ref":"#/x-shared/p"},{"$ref":"#/x-shared/both"},{"$ref":"#/components/schemas/s"},
            {"$ref":"#/x-shared/text"},{"$ref":"#/x-shared/absent"}],
        "responses":{"200":{"$ref":"#/x-shared/both"},"204":{"$ref":"#/x-shared/r"}}}}},
        "components":{"schemas":{"s":{"name":"s","in":"query"}}},
        "x-shared":{"p":{"name":"p","in":"query","schema":{"type":"string"}},"text":"no object",
            "both":{},"r":{"$ref":"#/x-shared/next"},"next":{"description":"ok"}}}"##;
    let build = |limits: GraphLimits| {
        let mut builder = DocumentBuilder::new(Limits::default(), limits);
        let id = builder
            .add(input("https://docs.example/local", source))
            .unwrap();
        (builder.build(id).unwrap(), id)
    };
    let named = |document: &Document| -> Vec<_> {
        document
            .untyped_targets()
            .into_iter()
            .map(|target| (target.pointer, target.kind))
            .collect()
    };
    let (document, id) = build(GraphLimits::default());
    // Two kinds for one place, a schema, a string and a missing target name no layout.
    assert_eq!(
        named(&document),
        [
            ("/x-shared/p".to_owned(), ReferenceKind::Parameter),
            ("/x-shared/r".to_owned(), ReferenceKind::Response),
        ]
    );
    let layout = document
        .untyped_targets()
        .iter()
        .fold(ResourceLayout::new(), |layout, target| {
            layout.protocol(&*target.pointer, target.kind, target.edition)
        });
    let mut builder = DocumentBuilder::from_document(&document);
    builder.enrich_layout(id, layout).unwrap();
    // A typed target can name the next one.
    assert_eq!(
        named(&builder.build(id).unwrap()),
        [("/x-shared/next".to_owned(), ReferenceKind::Response)]
    );
    // The limit on layout roots takes no target away, so a caller knows what it leaves untyped.
    assert_eq!(document.layout_roots_left(), 16_384);
    let mut limits = GraphLimits::default();
    limits.layout_roots = 1;
    let (document, id) = build(limits);
    assert_eq!(named(&document).len(), 2);
    assert_eq!(document.layout_roots_left(), 1);
    let targets = document.untyped_targets();
    let layout = |count: usize| {
        (targets.iter().take(count)).fold(ResourceLayout::new(), |layout, target| {
            layout.protocol(&*target.pointer, target.kind, target.edition)
        })
    };
    let mut builder = DocumentBuilder::from_document(&document);
    let error = builder.enrich_layout(id, layout(2)).unwrap_err();
    assert_eq!(error.code(), Code::Limit);
    builder.enrich_layout(id, layout(1)).unwrap();
    let document = builder.build(id).unwrap();
    assert_eq!(document.layout_roots_left(), 0);
    assert_eq!(
        named(&document),
        [("/x-shared/r".to_owned(), ReferenceKind::Response)]
    );
}

#[test]
fn security_selection_keeps_unavailable_names_and_original_indices() {
    let bytes = br##"{"openapi":"3.2.0","servers":[{"url":"https://api.example"}],
    "components":{"securitySchemes":{"local":{"type":"http","scheme":"bearer"},"alias":{"$ref":"auth.json"}}},
    "security":[{"remote.json":[],"local":[]},{"alias":[]},{}],
    "paths":{"/x":{"get":{"responses":{"200":{"description":"ok"}}}}}}"##;
    let doc = Document::parse(bytes, Some("https://docs.example/root"), Limits::default()).unwrap();
    let op = doc.operation("/x", Method::Get).unwrap();
    let cancel = Cancellation::default();
    assert_eq!(
        op.describe_for_negotiation(&cancel).unwrap_err().code(),
        Code::ResourceUnavailable
    );
    let (d, reason) = op.describe_for_security_selection(&cancel).unwrap();
    assert_eq!(
        reason.unwrap().resource_need().unwrap().requested_uri(),
        Some("https://docs.example/remote.json")
    );
    assert_eq!(d.security.len(), 3);
    assert_eq!(d.security[0].undefined_schemes, ["remote.json"]);
    assert_eq!(d.security[0].requirements[0].name, "local");
    assert_eq!(d.security[1].undefined_schemes, ["alias"]);
    assert!(d.security[2].undefined_schemes.is_empty());
    assert!(d.security[2].requirements.is_empty());
    for i in 0..2 {
        assert_eq!(
            op.request().security(i).prepare().unwrap_err().code(),
            Code::ResourceUnavailable
        );
    }
    assert!(op.request().security(2).prepare().is_ok());
    assert_eq!(op.describe().unwrap_err().code(), Code::ResourceUnavailable);
    cancel.cancel();
    assert_eq!(
        op.describe_for_security_selection(&cancel)
            .unwrap_err()
            .code(),
        Code::Cancelled
    );
}

#[test]
fn failed_scheme_hops_count_toward_the_shared_descriptor_budget() {
    let bytes =
        br##"{"openapi":"3.2.0","components":{"securitySchemes":{"alias":{"$ref":"auth.json"}}},
    "security":[{"alias":[]},{"alias":[]},{}],"paths":{"/x":{"get":{}}}}"##;
    let inspect = |descriptor_work| {
        let doc = Document::parse(
            bytes,
            Some("https://docs.example/root"),
            Limits {
                descriptor_work,
                ..Limits::default()
            },
        )
        .unwrap();
        doc.operation("/x", Method::Get)
            .unwrap()
            .describe_for_security_selection(&Cancellation::default())
    };
    // Each alias costs a declaration, an attempted hop and an unavailable name.
    assert_eq!(inspect(5).unwrap_err().code(), Code::Limit);
    assert_eq!(inspect(6).unwrap().0.security.len(), 3);
}

fn named(identity: &str, paths: serde_json::Value, more: serde_json::Value) -> Vec<u8> {
    let mut document = serde_json::json!({"openapi":"3.2.1","$self":identity,
        "info":{"title":"Named","version":"1"},"servers":[{"url":"https://api.example"}],
        "paths":paths});
    for (name, value) in more.as_object().unwrap() {
        document[name] = value.clone();
    }
    document.to_string().into_bytes()
}

/// `$self` can hold userinfo. A reference by that URI finds the document that is known by it, and
/// one to any other document is refused without asking for a resource.
#[test]
fn a_self_uri_with_userinfo_locates_its_own_document_only() {
    let me = "https://User@description.example/oad";
    let items = serde_json::json!({"components":{"pathItems":{"items":{"get":{}}}}});
    for (reference, found) in [
        (
            "https://User@description.example/oad#/components/pathItems/items",
            true,
        ),
        (
            "https://User@DESCRIPTION.example/oad#/components/pathItems/items",
            true,
        ),
        ("oad#/components/pathItems/items", true),
        ("#/components/pathItems/items", true),
        (
            "https://user@description.example/oad#/components/pathItems/items",
            false,
        ),
        (
            "https://description.example/oad#/components/pathItems/items",
            false,
        ),
        (
            "https://User@description.example/other#/components/pathItems/items",
            false,
        ),
        ("other#/components/pathItems/items", false),
    ] {
        let paths = serde_json::json!({"/items":{"$ref":reference},"/ok":{"get":{}}});
        let text = named(me, paths, items.clone());
        let document = Document::parse(&text, None, Limits::default()).unwrap();
        assert!(
            document.operation("/ok", Method::Get).is_ok(),
            "{reference}"
        );
        let site = document
            .entry_resource()
            .protocol_at("/paths/~1items", ReferenceKind::PathItem)
            .unwrap();
        match document.resolve_protocol(&site) {
            Ok(resolved) => {
                assert!(found, "{reference}");
                assert_eq!(
                    resolved.target.location().pointer,
                    "/components/pathItems/items"
                );
            }
            Err(error) => {
                assert!(!found, "{reference}: {error}");
                // The plain URI is another document, which a host may supply.
                let plain = reference.starts_with("https://description");
                assert_eq!(
                    error.resource_need().is_some(),
                    plain,
                    "{reference}: {error}"
                );
                if !plain {
                    assert_eq!(error.code(), Code::InvalidResourceUri, "{reference}");
                }
            }
        }
    }
}

/// A URI that names a whole OpenAPI 3.2 document, also through the fragment of its `$self`, is
/// read as the object the reference expects. Fields such an object does not have are ignored.
#[test]
fn a_document_root_is_read_as_the_object_a_reference_expects() {
    let me = "https://docs.example/main.json#identity";
    for reference in [me, "https://docs.example/main.json", "main.json", "#", ""] {
        let paths = serde_json::json!({"/items":{"$ref":reference}});
        let more = serde_json::json!({"get":{"operationId":"root"},"security":[]});
        let text = named(me, paths, more);
        let document = Document::parse(&text, None, Limits::default()).unwrap();
        let operation = document.operation("/items", Method::Get).unwrap();
        assert_eq!(
            operation.request().prepare().unwrap().target(),
            "https://api.example/items",
            "{reference:?}"
        );
    }
    // The same root read as a parameter, schema included, and as a security scheme.
    let paths = serde_json::json!({"/items":{"get":{"parameters":[{"$ref":me}]}}});
    let more = serde_json::json!({"name":"q","in":"query","required":true,"schema":{"type":"integer"},
        "type":"apiKey","components":{"securitySchemes":{"root":{"$ref":me}}},"security":[{"root":[]}]});
    let document = Document::parse(named(me, paths, more), None, Limits::default()).unwrap();
    let described = document
        .operation("/items", Method::Get)
        .unwrap()
        .describe()
        .unwrap();
    assert_eq!(described.parameters.len(), 1);
    assert_eq!(described.parameters[0].name(), "q");
    assert_eq!(described.security.len(), 1);

    // 3.1 gives a document no identity of its own, and there a root is an OpenAPI Object only.
    let text = br##"{"openapi":"3.1.2","info":{"title":"Root","version":"1"},"get":{},
        "paths":{"/items":{"$ref":"#"},"/ok":{"get":{}}}}"##;
    let document = Document::parse(text, None, Limits::default()).unwrap();
    assert!(document.operation("/ok", Method::Get).is_ok());
    assert!(document.operation("/items", Method::Get).is_err());
}

/// Two documents can give one `$self`. Only a reference by that URI from another document is
/// refused, with both documents named. Each stays usable by the address it came from, and by its
/// own references: one by the URI of its own document has one answer (RFC 3986 §4.4).
#[test]
fn a_self_uri_two_documents_give_stops_only_references_by_it() {
    let me = "https://docs.example/auth.json";
    let part = |title: &str| {
        let more = serde_json::json!({"components":{"parameters":{
            "p":{"name":title,"in":"query"},"own":{"$ref":"#/components/parameters/p"},
            "by-uri":{"$ref":"auth.json#/components/parameters/p"},
            "by-full-uri":{"$ref":format!("{me}#/components/parameters/p")}}}});
        named(me, serde_json::json!({}), more)
    };
    let get = |reference: &str| serde_json::json!({"get":{"parameters":[{"$ref":reference}]}});
    let paths = serde_json::json!({
        "/one":get("one.json#/components/parameters/own"),
        "/two":get("two.json#/components/parameters/p"),
        "/both":get("auth.json#/components/parameters/p"),
        "/inside-one":get("one.json#/components/parameters/by-uri"),
        "/inside-two":get("two.json#/components/parameters/by-full-uri"),
        "/none":{"get":{}}});
    let entry = serde_json::json!({"openapi":"3.2.1","info":{"title":"Entry","version":"1"},
        "servers":[{"url":"https://api.example"}],"paths":paths});
    let (one, two) = (part("one"), part("two"));
    let documents = [("one.json", one.as_slice()), ("two.json", two.as_slice())];
    for order in [[0, 1], [1, 0]] {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let id = builder
            .add(input(
                "https://docs.example/entry",
                entry.to_string().as_bytes(),
            ))
            .unwrap();
        for at in order {
            let (name, bytes) = documents[at];
            let add = |builder: &mut DocumentBuilder| {
                builder
                    .add(input(&format!("https://docs.example/{name}"), bytes))
                    .unwrap()
            };
            // Admitting the same document again changes nothing.
            assert_eq!(add(&mut builder), add(&mut builder));
        }
        let document = builder.build(id).unwrap();
        let described = |path: &str| {
            let operation = document.operation(path, Method::Get).unwrap();
            let described = operation.describe()?;
            let names = described.parameters.iter().map(|p| p.name().to_owned());
            Ok::<Vec<_>, Diagnostic>(names.collect())
        };
        let none: [&str; 0] = [];
        assert_eq!(described("/none").unwrap(), none);
        // A call that uses neither document is prepared as if they were not there.
        let request = document.operation("/none", Method::Get).unwrap().request();
        assert_eq!(
            request.prepare().unwrap().target(),
            "https://api.example/none"
        );
        for (path, name) in [
            ("/one", "one"),
            ("/two", "two"),
            ("/inside-one", "one"),
            ("/inside-two", "two"),
        ] {
            assert_eq!(described(path).unwrap(), [name], "{path}");
        }
        let error = described("/both").unwrap_err();
        assert_eq!(error.code(), Code::IdentityCollision, "{error}");
        assert!(error.resource_need().is_none());
    }
}

/// A document obtained from an address is another one than a document whose `$self` is that
/// address, in either order. Two documents obtained from one address still contradict each other.
#[test]
fn a_self_uri_and_an_address_can_be_the_same() {
    let me = "https://docs.example/auth.json";
    let claims = named(me, serde_json::json!({}), serde_json::json!({}));
    let held = br#"{"components":{}}"#;
    let documents = [
        ("https://docs.example/claims.json", &claims[..]),
        (me, &held[..]),
    ];
    for order in [[0, 1], [1, 0]] {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let ids = order.map(|at| {
            builder
                .add(input(documents[at].0, documents[at].1))
                .unwrap()
        });
        assert_ne!(ids[0], ids[1]);
        for at in order {
            let again = builder
                .add(input(documents[at].0, documents[at].1))
                .unwrap();
            assert!(ids.contains(&again));
        }
        let error = builder.add(input(me, b"{}")).unwrap_err();
        assert_eq!(error.code(), Code::IdentityCollision);
    }
}

/// Where the schema reference at `from` leads: the resource and the pointer.
fn schema_target(
    document: &Document,
    resource: ResourceId,
    from: &str,
) -> Result<(ResourceId, String), Diagnostic> {
    let resource = document.resources().find(|r| r.id() == resource).unwrap();
    let edge = resource.schema_at(from)?.references()?.next().unwrap();
    let resolved = edge.resolve_static()?;
    let target = resolved.target();
    Ok((target.resource().id(), target.authored().location().pointer))
}
fn parameter_names(document: &Document, path: &str) -> Result<Vec<String>, Diagnostic> {
    let described = document.operation(path, Method::Get)?.describe()?;
    let names = described.parameters.iter().map(|p| p.name().to_owned());
    Ok(names.collect())
}
fn components(me: &str, id: &str) -> serde_json::Value {
    let to = |fragment: &str| serde_json::json!({"$ref":format!("{me}{fragment}")});
    serde_json::json!({
        "parameters":{"p":{"name":"q","in":"query"}},
        "schemas":{
            "Thing":{"$id":id,"$anchor":"thing","type":"object","properties":{
                "a":{"type":"string"},"b":{"$ref":"#/properties/a"},"c":{"$ref":"#thing"}}},
            "Plain":{"type":"integer"},
            "Tagged":{"$dynamicAnchor":"tagged","type":"boolean"},"ByTag":{"$dynamicRef":"#tagged"},
            "Named":to(""),"Anchored":to("#thing"),"Inside":to("#/properties/a"),
            "Beside":to("#/components/schemas/Plain"),"Nowhere":to("#/components/schemas/None"),
            "Local":{"$ref":"#/components/schemas/Plain"}}})
}

/// A schema's `$id` can be the address of an OpenAPI document. A schema reference by it means the
/// schema, with its anchors and pointers, and every other reference the document. A fragment
/// that the schema does not have names a schema of the document.
#[test]
fn a_schema_id_can_be_the_address_of_its_document() {
    let me = "https://docs.example/api.json";
    let at = "https://docs.example/elsewhere.json";
    // The edition, the document's `$self`, its address, the schema's `$id`, and the reference to it.
    for (edition, itself, address, id, reference) in [
        ("3.2.1", Some(me), None, me, me),
        ("3.2.1", Some(me), Some(at), me, "api.json"),
        ("3.2.1", None, Some(me), me, me),
        ("3.1.2", None, Some(me), me, me),
        (
            "3.1.2",
            None,
            Some(me),
            "api.json",
            "HTTPS://Docs.Example/api.json",
        ),
        // The document has a private address only.
        ("3.1.2", None, None, "", ""),
        ("3.2.1", None, None, "", ""),
    ] {
        let case = format!("{edition} {itself:?} {address:?} {id:?}");
        let get = |reference: &str| {
            let parameter = format!("{reference}#/components/parameters/p");
            serde_json::json!({"get":{"parameters":[{"$ref":parameter}]}})
        };
        let mut api = serde_json::json!({"openapi":edition,"info":{"title":"Same","version":"1"},
            "servers":[{"url":"https://api.example"}],
            "paths":{"/none":{"get":{}},"/uses":get(reference),
                "/other":get("https://docs.example/other.json")},
            "components":components(reference, id)});
        if let Some(itself) = itself {
            api["$self"] = itself.into();
        }
        let mut parts = components(me, "https://docs.example/part.json");
        parts["parameters"]["p"] =
            serde_json::json!({"$ref":format!("{me}#/components/parameters/p")});
        let other = serde_json::json!({"openapi":edition,"paths":{},
            "info":{"title":"Other","version":"1"},"components":parts});
        for order in [[0, 1], [1, 0]] {
            let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
            let ids = order.map(|at| {
                let (address, value) = [
                    (address, &api),
                    (Some("https://docs.example/other.json"), &other),
                ][at];
                let bytes = value.to_string().into_bytes();
                let input = match address {
                    Some(address) => ResourceInput::at(address, bytes).unwrap(),
                    None => ResourceInput::anonymous(bytes),
                };
                builder.add(input).unwrap()
            });
            let (entry, other) = (ids[order[0]], ids[order[1]]);
            let document = builder.build(entry).unwrap();
            let request = document.operation("/none", Method::Get).unwrap().request();
            let target = request.prepare().unwrap().target().to_owned();
            assert_eq!(target, "https://api.example/none", "{case}");
            assert_eq!(
                parameter_names(&document, "/uses").unwrap(),
                ["q"],
                "{case}"
            );

            let thing = "/components/schemas/Thing";
            let plain = "/components/schemas/Plain".to_owned();
            let schemas = |from: &str| format!("/components/schemas/{from}");
            for (from, to) in [
                ("Named", thing.to_owned()),
                ("Anchored", thing.to_owned()),
                ("Inside", format!("{thing}/properties/a")),
                ("Thing/properties/b", format!("{thing}/properties/a")),
                ("Thing/properties/c", thing.to_owned()),
                ("Beside", plain.clone()),
                ("Local", plain.clone()),
            ] {
                let found = schema_target(&document, entry, &schemas(from)).unwrap();
                assert_eq!(found, (entry, to.clone()), "{case} {from}");
                // The other document reaches the same schemas, and its own by its own names.
                if !from.contains('/') && !reference.is_empty() {
                    let found = schema_target(&document, other, &schemas(from)).unwrap();
                    let owner = if from == "Local" { other } else { entry };
                    assert_eq!(found, (owner, to), "{case} from outside {from}");
                }
            }
            // An anchor beside the schema is still the document's, and still a dynamic one.
            let tag = document.entry_resource().schema_at(&schemas("ByTag"));
            let edge = tag.unwrap().references().unwrap().next().unwrap();
            let resolved = edge.resolve_static().unwrap();
            let pointer = resolved.target().authored().location().pointer;
            assert_eq!(pointer, schemas("Tagged"), "{case}");
            assert!(resolved.requires_dynamic_scope(), "{case}");
            let error = schema_target(&document, entry, &schemas("Nowhere")).unwrap_err();
            assert_eq!(error.code(), Code::MissingReference, "{case} {error}");
            if !reference.is_empty() {
                assert_eq!(
                    parameter_names(&document, "/other").unwrap(),
                    ["q"],
                    "{case}"
                );
            }
        }
    }
}

/// Two schemas with one `$id` contradict each other, also where a document has that address. Only
/// a schema reference by it is refused. A resource that is a schema itself has its address as its
/// name, so a second schema with that name still stops it.
#[test]
fn two_schemas_still_cannot_have_one_id() {
    let me = "https://docs.example/api.json";
    let mut parts = components(me, me);
    parts["schemas"]["Second"] = serde_json::json!({"$id":me,"type":"boolean"});
    let uses = serde_json::json!({"/uses":{"get":{"parameters":[
        {"$ref":format!("{me}#/components/parameters/p")}]}}});
    let text = named(me, uses, serde_json::json!({"components":parts}));
    let document = Document::parse(text, None, Limits::default()).unwrap();
    assert_eq!(parameter_names(&document, "/uses").unwrap(), ["q"]);
    let entry = document.entry_resource().id();
    for from in ["Named", "Anchored", "Inside"] {
        let from = format!("/components/schemas/{from}");
        let error = schema_target(&document, entry, &from).unwrap_err();
        assert_eq!(error.code(), Code::IdentityCollision, "{from} {error}");
        assert!(error.resource_need().is_none());
    }

    let schema = serde_json::json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "$defs":{"inner":{"$id":me,"type":"string"}}});
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let id = builder
        .add(input(me, schema.to_string().as_bytes()))
        .unwrap();
    let error = builder.build(id).err().unwrap();
    assert_eq!(error.code(), Code::IdentityCollision);
}

/// Two documents and a schema can give one URI. The schema is still found by it, each document
/// still finds what is its own, and another reference by it from elsewhere is refused.
#[test]
fn a_schema_is_found_by_an_id_that_two_documents_have() {
    let me = "https://docs.example/api.json";
    let first = named(
        me,
        serde_json::json!({}),
        serde_json::json!({"components":components(me, me)}),
    );
    let mut parts = components(me, "https://docs.example/second.json");
    parts["schemas"]["Thing"]["$anchor"] = "second".into();
    let second = named(
        me,
        serde_json::json!({}),
        serde_json::json!({"components":parts}),
    );
    let uses = serde_json::json!({"openapi":"3.2.1","info":{"title":"Entry","version":"1"},
        "paths":{"/uses":{"get":{"parameters":[{"$ref":format!("{me}#/components/parameters/p")}]}},
            "/none":{"get":{}}},
        "components":components(me, "https://docs.example/entry-thing.json")});
    let documents = [
        (
            "https://docs.example/entry.json",
            uses.to_string().into_bytes(),
        ),
        ("https://docs.example/first.json", first),
        ("https://docs.example/second-file.json", second),
    ];
    for order in [[0, 1, 2], [2, 1, 0]] {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let mut ids = [None; 3];
        for at in order {
            let (address, bytes) = &documents[at];
            ids[at] = Some(builder.add(input(address, bytes)).unwrap());
        }
        let [entry, first, second] = ids.map(Option::unwrap);
        let document = builder.build(entry).unwrap();
        assert!(document.operation("/none", Method::Get).is_ok());
        let error = parameter_names(&document, "/uses").unwrap_err();
        assert_eq!(error.code(), Code::IdentityCollision, "{error}");
        let schemas = |from: &str| format!("/components/schemas/{from}");
        for from in [entry, first, second] {
            for (reference, to) in [("Named", "Thing"), ("Anchored", "Thing")] {
                let found = schema_target(&document, from, &schemas(reference)).unwrap();
                assert_eq!(found, (first, schemas(to)), "{reference}");
            }
            let found = schema_target(&document, from, &schemas("Local")).unwrap();
            assert_eq!(found, (from, schemas("Plain")));
        }
        for from in [first, second] {
            let found = schema_target(&document, from, &schemas("Beside")).unwrap();
            assert_eq!(found, (from, schemas("Plain")));
        }
    }
}

/// Userinfo can be a password (RFC 3986 §3.2.1). Neither what is said of an error nor of the
/// value that carries it shows the one of a `$self`, also where a name or a pointer holds that URI.
#[test]
fn no_error_shows_the_userinfo_of_a_self_uri() {
    let me = "https://user:hidden-word@docs.example/auth.json";
    let missing = format!("{me}#/components/parameters/missing");
    let scheme = format!("{me}#/components/securitySchemes/missing");
    let requirement = serde_json::json!({(scheme.as_str()):[]});
    let get = |reference: &str| serde_json::json!({"get":{"parameters":[{"$ref":reference}]}});
    let paths = serde_json::json!({
        "/missing":get(&missing),
        "/other":get("other.json#/components/parameters/p"),
        "/shared":get("https://user:hidden-word@docs.example/part.json#/components/parameters/p"),
        "/login":{"get":{"security":[requirement]}}});
    // A place whose pointer holds the URI, and which is no object of the expected kind.
    let more = serde_json::json!({"components":{"parameters":{
        (me):{"$ref":"#/components/schemas/s"}},"schemas":{"s":{"$ref":scheme}}}});
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(input("https://docs.example/entry", &named(me, paths, more)))
        .unwrap();
    let part = "https://user:hidden-word@docs.example/part.json";
    for name in ["one", "two"] {
        let bytes = named(
            part,
            serde_json::json!({}),
            serde_json::json!({"tags":[{"name":name}]}),
        );
        builder
            .add(input(&format!("https://docs.example/{name}"), &bytes))
            .unwrap();
    }
    let document = builder.build(entry).unwrap();
    let mut errors = Vec::new();
    for path in ["/missing", "/other", "/shared"] {
        let operation = document.operation(path, Method::Get).unwrap();
        errors.push(operation.describe().unwrap_err());
    }
    let login = document.operation("/login", Method::Get).unwrap();
    errors.push(login.request().security(0).prepare().unwrap_err());
    let site = document
        .entry_resource()
        .protocol_at(
            &format!("/components/parameters/{}", me.replace('/', "~1")),
            ReferenceKind::Parameter,
        )
        .unwrap();
    errors.push(document.resolve_protocol(&site).unwrap_err());
    for error in errors {
        let said = format!(
            "{error} {error:?} {error:#?} {}",
            error.display_with_location()
        );
        let more = format!("{:?} {:?}", error.reason(), error.resource_need());
        assert!(
            !format!("{said} {more}").contains("hidden-word"),
            "{said} {more}"
        );
    }
}

/// What an error shows of a name, by the caller's name and by the pointer that holds it.
fn shown(name: &str) -> [String; 2] {
    let paths = serde_json::json!({"/x":{"get":{"parameters":[
        {"name":"p","in":"query","content":{(name):3}}]}}});
    let bytes = named("https://docs.example/", paths, serde_json::json!({}));
    let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
    let entry = builder
        .add(input("https://docs.example/entry", &bytes))
        .unwrap();
    let document = builder.build(entry).unwrap();
    let operation = document.operation("/x", Method::Get).unwrap();
    let place = operation.describe().unwrap_err();
    let pointer = &place.location().unwrap().pointer;
    assert!(pointer.ends_with(&name.replace('/', "~1")));
    let query = ParameterLocation::Query;
    let request = operation.request().sensitive_parameter(query, name, "v");
    let given = request.prepare().unwrap_err();
    let start = std::time::Instant::now();
    let shown = [given, place].map(|error| error.display_with_location().to_string());
    // Work that grows with the square of these names takes a minute. This takes milliseconds.
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    shown
}

/// An error shows 256 characters of a name. A userinfo that starts among them is hidden, also
/// where it or its "@" comes after the last of them.
#[test]
fn the_end_of_a_shown_name_hides_a_userinfo() {
    for before in 0..300 {
        for (more, after) in [(0, ""), (0, "/part"), (300, ""), (300, "/part")] {
            let start = "a".repeat(before);
            let user = "u".repeat(more);
            let name = format!("{start}https://{user}hidden-word@docs.example{after}");
            for shown in shown(&name) {
                // No piece of either, at whatever character the cut falls.
                assert!(!shown.contains("//h") && !shown.contains("~1h"), "{shown}");
                assert!(!shown.contains("//u") && !shown.contains("~1u"), "{shown}");
            }
        }
    }
    let [given, place] = shown("https://user:hidden-word@docs.example/a?b=https://c@d/e@f");
    assert!(
        given.contains(r#""https://…@docs.example/a?b=https://…@d/e@f""#),
        "{given}"
    );
    assert!(
        place.contains(r#"https:~1~1…@docs.example~1a?b=https:~1~1…@d~1e@f""#),
        "{place}"
    );
}

/// A document can hold a name of its own length. The work of showing it does not grow with the
/// square of that length.
#[test]
fn an_error_shows_a_name_of_megabytes_without_rescanning_it() {
    let [_, place] = shown(&"://a@/".repeat(700_000));
    assert!(place.len() < 2000, "{}", place.len());
}
