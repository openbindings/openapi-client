//! Immutable schema identity and direct-edge inspection. This is not validation.
use crate::diagnostics::{Code, DiagnosticReason, LimitKind, Location};
use crate::document::Store;
use crate::exact::{Value, ValueKind};
pub use crate::form_description::SchemaDescription;
use crate::graph::{
    Context, Expects, Graph, NeedFact, NodeKey, ObjectKind, PRIVATE_ROOT, ScopedUri, bound,
    identity_key, key, resolve_scoped, without_fragment,
};
use crate::graph::{
    ReferenceKind, ResourceFragment, ResourceHandle, ResourceId, ResourceInterpretation,
    ResourceNeedKind,
};
use crate::inspect::Edition;
use crate::source::SourceContext;
use crate::{Cancellation, Diagnostic, Limits};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

const DRAFT2020: &str = "https://json-schema.org/draft/2020-12/schema";
const OAS31: &str = "https://spec.openapis.org/oas/3.1/dialect/base";
const OAS32: &str = "https://spec.openapis.org/oas/3.2/dialect/2026-02-26";

/// Explicit schema interpretation for authors of otherwise untyped layouts.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaProfile {
    /// Swagger 2.0's Schema Object subset, with reference-object sibling rules.
    Swagger20,
    /// OpenAPI 3.0's Schema Object subset, with reference-object sibling rules.
    OpenApi30,
    /// A declared JSON Schema dialect. Unrecognized dialects remain opaque.
    JsonSchema {
        /// Absolute dialect identity; no retrieval is performed.
        dialect_uri: String,
    },
}
impl std::fmt::Debug for SchemaProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Swagger20 => "Swagger20",
            Self::OpenApi30 => "OpenApi30",
            Self::JsonSchema { .. } => "JsonSchema { .. }",
        })
    }
}
impl SchemaProfile {
    pub(crate) fn modern(&self) -> bool {
        matches!(self, Self::JsonSchema { .. })
    }
    /// Whether this client can inspect the schema keywords used by its wire
    /// and projection logic under this exact dialect URI. This does not imply
    /// full instance validation, dialect equivalence or URI retrieval.
    pub fn supports_json_schema_dialect(uri: &str) -> bool {
        matches!(
            uri,
            DRAFT2020
                | OAS31
                | OAS32
                | "https://spec.openapis.org/oas/3.1/dialect/2024-11-10"
                | "https://spec.openapis.org/oas/3.2/dialect/2025-09-17"
        )
    }
    fn keywords_supported(&self) -> bool {
        !matches!(self, Self::JsonSchema { dialect_uri }
            if !Self::supports_json_schema_dialect(dialect_uri))
    }
    fn for_edition(edition: Edition) -> Self {
        match edition {
            Edition::Swagger20 => Self::Swagger20,
            Edition::OpenApi30 => Self::OpenApi30,
            Edition::OpenApi31 => Self::JsonSchema {
                dialect_uri: OAS31.into(),
            },
            Edition::OpenApi32 => Self::JsonSchema {
                dialect_uri: OAS32.into(),
            },
        }
    }
}
/// Precise selected-schema refusal, never an instance validation result.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum SchemaReason {
    OpaqueDialect,
    InvalidDialectSite,
    InvalidKeyword,
    RequiresDynamicScope,
    Composition,
    RecursiveFact,
    ConflictingFacts,
    DynamicPropertyFacts,
    ProhibitingSchema,
    ContextConflict {
        other_source: SourceContext,
        other_location: Location,
    },
}
impl std::fmt::Debug for SchemaReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::OpaqueDialect => "OpaqueDialect",
            Self::InvalidDialectSite => "InvalidDialectSite",
            Self::InvalidKeyword => "InvalidKeyword",
            Self::RequiresDynamicScope => "RequiresDynamicScope",
            Self::Composition => "Composition",
            Self::RecursiveFact => "RecursiveFact",
            Self::ConflictingFacts => "ConflictingFacts",
            Self::DynamicPropertyFacts => "DynamicPropertyFacts",
            Self::ProhibitingSchema => "ProhibitingSchema",
            Self::ContextConflict {
                other_source,
                other_location,
            } => {
                return f
                    .debug_struct("ContextConflict")
                    .field("other_source", other_source)
                    .field("start", &other_location.start)
                    .field("end", &other_location.end)
                    .finish_non_exhaustive();
            }
        };
        f.write_str(name)
    }
}
pub(crate) fn schema_error(value: &Value, code: Code, reason: SchemaReason) -> Diagnostic {
    value.error(code).reasoned(DiagnosticReason::Schema(reason))
}

/// Owning typed schema location in one immutable document snapshot.
#[derive(Clone)]
pub struct SchemaHandle {
    pub(crate) store: Arc<Store>,
    pub(crate) key: NodeKey,
    relative: String,
}
impl std::fmt::Debug for SchemaHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchemaHandle")
            .field("keywords_supported", &self.keywords_supported())
            .finish_non_exhaustive()
    }
}
impl ResourceHandle {
    /// Inspect an indexed schema position; arbitrary JSON is not a schema assertion.
    pub fn schema_at(&self, pointer: &str) -> Result<SchemaHandle, Diagnostic> {
        let value = self.root().pointer(pointer)?;
        SchemaHandle::new(self.store.clone(), key(&value)).map_err(|e| e.bind_graph(&self.store))
    }
}
impl SchemaHandle {
    fn new(store: Arc<Store>, node: NodeKey) -> Result<Self, Diagnostic> {
        if let Some(issue) = store
            .graph
            .schemas
            .node(node)
            .and_then(|n| n.issue.as_ref())
        {
            return Err(issue.clone());
        }
        let scope = store
            .graph
            .schemas
            .scope(node)
            .ok_or_else(|| store.graph.value(node).error(Code::WrongReferenceKind))?;
        let physical = store.graph.value(node).location().pointer;
        let prefix = store.graph.value(scope.root).location().pointer;
        let relative = physical
            .strip_prefix(&prefix)
            .expect("lexical schema ancestor")
            .to_owned();
        Ok(Self {
            store,
            key: node,
            relative,
        })
    }
    fn scope(&self) -> &Scope {
        self.store
            .graph
            .schemas
            .scope(self.key)
            .expect("typed handle")
    }
    /// Exact authored schema, without flattening or defaults.
    pub fn authored(&self) -> Value {
        self.store.graph.value(self.key)
    }
    /// Owning physical source resource.
    pub fn resource(&self) -> ResourceHandle {
        ResourceHandle {
            store: self.store.clone(),
            id: ResourceId(self.key.0),
        }
    }
    /// Applied schema profile, independently from the authored OpenAPI patch spelling.
    pub fn profile(&self) -> &SchemaProfile {
        &self.scope().profile
    }
    /// Whether direct keyword semantics are supported.
    pub fn keywords_supported(&self) -> bool {
        self.profile().keywords_supported()
    }
    /// Lexical schema resource root; the physical source root when no `$id` intervenes.
    pub fn schema_resource_root(&self) -> Value {
        self.store.graph.value(self.scope().root)
    }
    /// Canonical lexical resource URI, when it has a public identity.
    pub fn schema_resource_uri(&self) -> Option<&str> {
        self.scope().base.as_ref().and_then(ScopedUri::public_uri)
    }
    /// Public base used for relative references. A private schema base returns `None`.
    pub fn effective_base(&self) -> Option<&str> {
        self.schema_resource_uri()
    }
    /// Physical pointer relative to the lexical schema resource root.
    pub fn resource_relative_pointer(&self) -> &str {
        &self.relative
    }
    /// Direct reference keywords in authored order. Opaque semantics are an error.
    /// The iterator owns its edges and can outlive this handle and the Document.
    pub fn references(
        &self,
    ) -> Result<impl ExactSizeIterator<Item = SchemaReference> + use<>, Diagnostic> {
        self.store
            .graph
            .schemas
            .check(self.key, &self.store.graph)
            .map_err(|e| e.bind_graph(&self.store))?;
        let mut edges = Vec::with_capacity(2);
        if let Some(members) = self.authored().members() {
            for (name, value) in members {
                let kind = match name {
                    "$ref" => SchemaReferenceKind::Ref,
                    "$dynamicRef" if self.profile().modern() => SchemaReferenceKind::DynamicRef,
                    _ => continue,
                };
                if value.as_str().is_none() {
                    return Err(value.error(Code::InvalidReference));
                }
                edges.push(SchemaReference {
                    source: self.clone(),
                    edge: key(&value),
                    kind,
                });
            }
        }
        Ok(edges.into_iter())
    }
}
/// Authored schema reference keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaReferenceKind {
    /// Ordinary static reference.
    Ref,
    /// Initial static target of a dynamic reference.
    DynamicRef,
}
/// Owning edge bound to its originating schema snapshot.
#[derive(Clone, Debug)]
pub struct SchemaReference {
    source: SchemaHandle,
    edge: NodeKey,
    kind: SchemaReferenceKind,
}
impl SchemaReference {
    /// Schema containing this edge.
    pub fn source(&self) -> &SchemaHandle {
        &self.source
    }
    /// Authored reference keyword value and exact source location.
    pub fn authored(&self) -> Value {
        self.source.store.graph.value(self.edge)
    }
    /// Static or dynamic keyword.
    pub fn kind(&self) -> SchemaReferenceKind {
        self.kind
    }
    /// Resolve one static edge without fetching, evaluation, or following a chain.
    pub fn resolve_static(&self) -> Result<ResolvedSchemaReference, Diagnostic> {
        self.resolve_static_with_cancellation(&Cancellation::default())
    }
    /// One-edge resolution with caller cancellation and the configured allowance.
    pub fn resolve_static_with_cancellation(
        &self,
        cancellation: &Cancellation,
    ) -> Result<ResolvedSchemaReference, Diagnostic> {
        checkpoint(cancellation)?;
        bound(
            0,
            1,
            self.source.store.limits.reference_steps,
            LimitKind::ReferenceDepth,
        )
        .map_err(|e| self.authored().locate(e))?;
        let graph = &self.source.store.graph;
        let resolved = graph
            .schema_target(self.source.key, self.edge, self.kind, cancellation)
            .map_err(|e| e.bind_graph(&self.source.store))?;
        let target = SchemaHandle::new(self.source.store.clone(), resolved.target)?;
        Ok(ResolvedSchemaReference {
            reference: self.clone(),
            target,
            canonical: resolved.reason.is_none(),
            dynamic: resolved.dynamic,
            reason: resolved.reason,
        })
    }
}
/// Why a selected physical path is a noncanonical access to a schema resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaAccessReason {
    /// A retrieval alias selected a canonical `$id` resource.
    RetrievalAlias,
    /// A physical JSON Pointer crossed an embedded `$id` boundary.
    CrossingPointer,
}
/// One direct edge's initial static target and access provenance.
#[derive(Clone, Debug)]
pub struct ResolvedSchemaReference {
    reference: SchemaReference,
    target: SchemaHandle,
    canonical: bool,
    dynamic: bool,
    reason: Option<SchemaAccessReason>,
}
impl ResolvedSchemaReference {
    /// Original owning edge.
    pub fn reference(&self) -> &SchemaReference {
        &self.reference
    }
    /// Indexed target under its lexical context.
    pub fn target(&self) -> &SchemaHandle {
        &self.target
    }
    /// Whether the access uses the target's lexical canonical resource identity.
    pub fn canonical(&self) -> bool {
        self.canonical
    }
    /// Whether evaluating this dynamic anchor requires runtime dynamic scope.
    pub fn requires_dynamic_scope(&self) -> bool {
        self.dynamic
    }
    /// Noncanonical access reason, when applicable.
    pub fn access_reason(&self) -> Option<SchemaAccessReason> {
        self.reason
    }
}

// Every retained key, diagnostic and scope below is owner-free. No public handle
// can be retained by the store that it owns.
#[derive(Clone)]
pub(crate) struct Scope {
    pub root: NodeKey,
    pub profile: Arc<SchemaProfile>,
    pub fallback: Arc<SchemaProfile>,
    base: Option<ScopedUri<Arc<str>>>,
}
impl Scope {
    fn reference_base(&self) -> Option<ScopedUri<&str>> {
        self.base.as_ref().map(ScopedUri::borrowed).or_else(|| {
            self.profile.modern().then_some(ScopedUri {
                text: PRIVATE_ROOT,
                private: Some(ResourceId(self.root.0)),
            })
        })
    }
}
struct Node {
    scope: usize,
    issue: Option<Diagnostic>,
}
#[derive(Default)]
pub(crate) struct SchemaIndex {
    state: Option<Box<SchemaState>>,
}
struct IdentityClaim {
    first: NodeKey,
    other: Option<NodeKey>,
}
#[derive(Clone, Copy)]
enum AnchorClaim {
    Unique { node: NodeKey, dynamic: bool },
    // Keyword positions distinguish two declarations on the same schema.
    Duplicate { first: NodeKey, other: NodeKey },
}
#[derive(Default)]
struct SchemaState {
    nodes: HashMap<NodeKey, Node>,
    scopes: Vec<Scope>,
    identities: HashMap<Option<ResourceId>, HashMap<String, IdentityClaim>>,
    anchors: HashMap<NodeKey, HashMap<String, AnchorClaim>>,
    roots: HashSet<NodeKey>,
    inferred: HashMap<NodeKey, (Arc<SchemaProfile>, NodeKey)>,
    bytes: usize,
    edges: usize,
    identity_count: usize,
}
impl SchemaIndex {
    // Reads never initialize storage. Only an admitted first schema seed does.
    fn node(&self, node: NodeKey) -> Option<&Node> {
        self.state.as_ref()?.nodes.get(&node)
    }
    pub(crate) fn contains(&self, node: NodeKey) -> bool {
        self.node(node).is_some()
    }
    fn anchor(&self, root: NodeKey, name: &str) -> Option<AnchorClaim> {
        self.state.as_ref()?.anchors.get(&root)?.get(name).copied()
    }
    pub(crate) fn resolve_anchor(
        &self,
        graph: &Graph,
        root: NodeKey,
        name: &str,
    ) -> Result<Option<(NodeKey, bool)>, Diagnostic> {
        match self.anchor(root, name) {
            Some(AnchorClaim::Unique { node, dynamic }) => Ok(Some((node, dynamic))),
            Some(AnchorClaim::Duplicate { first, other }) => Err(graph
                .value(other)
                .locate(Diagnostic::identity_collision(&graph.value(first)))),
            None => Ok(None),
        }
    }
    pub(crate) fn indexed_identity(
        &self,
        private: Option<ResourceId>,
        normalized: &str,
    ) -> Option<NodeKey> {
        self.claim(private, normalized).map(|claim| claim.first)
    }
    fn claim(&self, private: Option<ResourceId>, normalized: &str) -> Option<&IdentityClaim> {
        self.state
            .as_ref()?
            .identities
            .get(&private)?
            .get(normalized)
    }
    pub(crate) fn check_identity(
        &self,
        graph: &Graph,
        private: Option<ResourceId>,
        normalized: &str,
    ) -> Result<(), Diagnostic> {
        if let Some(claim) = self.claim(private, normalized)
            && let Some(other) = claim.other
        {
            return Err(graph
                .value(other)
                .locate(Diagnostic::identity_collision(&graph.value(claim.first))));
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn identity_keys(&self) -> impl Iterator<Item = &String> {
        self.state
            .iter()
            .filter_map(|state| state.identities.get(&None))
            .flat_map(|public| public.keys())
    }
    // Mutation and direct storage access are confined to admitted seed indexing.
    fn state(&self) -> &SchemaState {
        self.state.as_deref().expect("admitted schema seed")
    }
    fn state_mut(&mut self) -> &mut SchemaState {
        self.state.as_deref_mut().expect("admitted schema seed")
    }
    pub(crate) fn scope(&self, node: NodeKey) -> Option<&Scope> {
        let state = self.state.as_ref()?;
        state.nodes.get(&node).map(|n| &state.scopes[n.scope])
    }
    pub(crate) fn check(&self, node: NodeKey, graph: &Graph) -> Result<(), Diagnostic> {
        let item = self
            .node(node)
            .ok_or_else(|| graph.value(node).error(Code::WrongReferenceKind))?;
        if let Some(issue) = &item.issue {
            return Err(issue.clone());
        }
        if !self.state().scopes[item.scope].profile.keywords_supported() {
            return Err(schema_error(
                &graph.value(node),
                Code::UnsupportedSchema,
                SchemaReason::OpaqueDialect,
            ));
        }
        Ok(())
    }
    fn charge(
        graph: &mut Graph,
        bytes: usize,
        identities: usize,
        value: &Value,
    ) -> Result<(), Diagnostic> {
        let (existing_identities, existing_bytes) = graph.metadata_usage();
        let (schema_bytes, schema_identities) = graph
            .schemas
            .state
            .as_ref()
            .map_or((0, 0), |state| (state.bytes, state.identity_count));
        bound(
            existing_bytes,
            schema_bytes.saturating_add(bytes),
            graph.limits.metadata_bytes,
            LimitKind::GraphMetadataBytes,
        )
        .map_err(|e| value.locate(e))?;
        bound(
            existing_identities,
            schema_identities.saturating_add(identities),
            graph.limits.identities,
            LimitKind::GraphIdentities,
        )
        .map_err(|e| value.locate(e))?;
        // Preserve admission before the first state allocation. An empty index
        // never constructs even the RandomState seeds of its maps and set.
        let state = graph.schemas.state.get_or_insert_with(Box::default);
        state.bytes += bytes;
        state.identity_count += identities;
        Ok(())
    }
    fn identity(graph: &mut Graph, uri: ScopedUri<&str>, value: &Value) -> Result<(), Diagnostic> {
        let identity = identity_key(uri.text).map_err(|e| value.locate(e))?;
        if let Some(claim) = graph
            .schemas
            .state
            .as_mut()
            .and_then(|state| state.identities.get_mut(&uri.private))
            .and_then(|claims| claims.get_mut(&identity))
        {
            if claim.first != key(value) {
                claim.other.get_or_insert(key(value));
            }
            return Ok(());
        }
        if let Some(previous) = graph.document_identity(uri.private, &identity) {
            if previous == key(value) {
                return Ok(());
            }
            // An OpenAPI document is no schema, so the two do not contradict each other: what a
            // reference expects tells them apart, see `Expects`.
            let root = graph.value(previous);
            if root.get("openapi").is_none() && root.get("swagger").is_none() {
                return Err(value.locate(Diagnostic::identity_collision(&root)));
            }
        }
        Self::charge(graph, identity.len(), 1, value)?;
        graph
            .schemas
            .state_mut()
            .identities
            .entry(uri.private)
            .or_default()
            .insert(
                identity,
                IdentityClaim {
                    first: key(value),
                    other: None,
                },
            );
        Ok(())
    }
    pub(crate) fn build(
        graph: &mut Graph,
        limits: &Limits,
        cancellation: &Cancellation,
    ) -> Result<(), Diagnostic> {
        let mut seeds = Vec::new();
        // Only schema-bearing contexts need ordering or owned profiles. Keep the
        // same authored order for their admission and diagnostics.
        let mut contexts = Vec::new();
        for (node, context) in graph.interpretations() {
            checkpoint(cancellation)?;
            if has_protocol_schema(graph, node, context) {
                contexts.push((node, context));
            }
        }
        contexts.sort_by_key(|(k, _)| *k);
        let mut profiles = None;
        for (node, context) in contexts {
            checkpoint(cancellation)?;
            let value = graph.value(node);
            if profiles.as_ref().is_none_or(|(source, edition, _, _)| {
                *source != node.0 || *edition != context.edition
            }) {
                let root = graph.resource_root(&value)?;
                let fallback = Arc::new(SchemaProfile::for_edition(context.edition));
                let mut profile = fallback.clone();
                // Only a recognized actual OpenAPI root can set jsonSchemaDialect.
                if matches!(context.edition, Edition::OpenApi31 | Edition::OpenApi32)
                    && let Some(dialect) = root.get("jsonSchemaDialect")
                    && Edition::detect(&root).is_ok()
                    && let Ok(declared) = profile_from(&dialect, limits.target_bytes)
                {
                    profile = Arc::new(declared);
                }
                profiles = Some((node.0, context.edition, profile, fallback));
            }
            let (_, _, profile, fallback) = profiles.as_ref().expect("selected context profiles");
            let mut seed = |value| {
                checkpoint(cancellation)?;
                push_seed(
                    &mut seeds,
                    Seed {
                        value,
                        profile: profile.clone(),
                        fallback: fallback.clone(),
                        origin: None,
                    },
                    graph.limits.nodes,
                )
            };
            match context.kind {
                ObjectKind::Document => {
                    let map = if context.edition == Edition::Swagger20 {
                        value.get("definitions")
                    } else {
                        value.get("components").and_then(|v| v.get("schemas"))
                    };
                    if let Some(map) = map
                        && let Some(values) = map.members()
                    {
                        for (_, value) in values {
                            seed(value)?;
                        }
                    }
                }
                ObjectKind::Reference(ReferenceKind::Parameter)
                    if context.edition != Edition::Swagger20
                        || value.get("in").is_some_and(|v| v.as_str() == Some("body")) =>
                {
                    if value.get("$ref").is_none()
                        && let Some(schema) = value.get("schema")
                    {
                        seed(schema)?;
                    }
                }
                ObjectKind::Reference(ReferenceKind::Header)
                    if context.edition != Edition::Swagger20 =>
                {
                    if value.get("$ref").is_none()
                        && let Some(schema) = value.get("schema")
                    {
                        seed(schema)?;
                    }
                }
                ObjectKind::Reference(ReferenceKind::Response)
                    if context.edition == Edition::Swagger20 =>
                {
                    if value.get("$ref").is_none()
                        && let Some(schema) = value.get("schema")
                    {
                        seed(schema)?;
                    }
                }
                ObjectKind::Media | ObjectKind::Reference(ReferenceKind::MediaType) => {
                    if let Some(schema) = value.get("schema") {
                        seed(schema)?;
                    }
                    if context.edition == Edition::OpenApi32
                        && let Some(schema) = value.get("itemSchema")
                    {
                        seed(schema)?;
                    }
                }
                _ => {}
            }
        }
        for resource in &graph.resources {
            checkpoint(cancellation)?;
            let root = resource.json.root();
            for layout in &resource.layout.roots {
                checkpoint(cancellation)?;
                if let Some(default_profile) = layout.schema_profile() {
                    validate_profile(default_profile).map_err(|e| root.locate(e))?;
                    let profile = Arc::new(default_profile.clone());
                    push_seed(
                        &mut seeds,
                        Seed {
                            value: root.pointer(layout.pointer())?,
                            profile: profile.clone(),
                            fallback: profile,
                            origin: None,
                        },
                        graph.limits.nodes,
                    )?;
                }
            }
            if root.get("openapi").is_none()
                && root.get("swagger").is_none()
                && let Some(dialect) = root.get("$schema")
            {
                let profile = Arc::new(profile_from(&dialect, limits.target_bytes).unwrap_or(
                    SchemaProfile::JsonSchema {
                        dialect_uri: DRAFT2020.into(),
                    },
                ));
                push_seed(
                    &mut seeds,
                    Seed {
                        value: root,
                        profile: profile.clone(),
                        fallback: profile,
                        origin: None,
                    },
                    graph.limits.nodes,
                )?;
            }
        }
        bound(0, seeds.len(), graph.limits.nodes, LimitKind::GraphNodes)?;
        let mut edges = VecDeque::new();
        for seed in seeds {
            Self::index_root(graph, seed, &mut edges, limits, cancellation)?;
        }
        // All explicit contexts exist before inferring any supplied bare root.
        // Each discovered edge is considered once. Already indexed targets do
        // not need re-traversal; additional fallback claims are still compared.
        while let Some((node, edge)) = edges.pop_front() {
            checkpoint(cancellation)?;
            let scope = graph.schemas.scope(node).expect("indexed edge").clone();
            let value = graph.value(edge);
            let Some(text) = value.as_str() else { continue };
            let Ok(address) = graph.address(
                &value,
                text,
                scope.reference_base(),
                scope.root,
                Expects::Schema,
            ) else {
                continue;
            };
            if address.fragment != ResourceFragment::Root {
                continue;
            }
            let Some(target) = address.exact.or(address.root) else {
                continue;
            };
            if target.1 != 0 {
                continue;
            }
            let target_value = graph.value(target);
            let target_resource = graph.owner(&target_value)?;
            if target_value.get("openapi").is_some()
                || target_value.get("swagger").is_some()
                || target_value.get("$schema").is_some()
                || target_resource
                    .layout
                    .roots
                    .iter()
                    .any(|r| r.pointer().is_empty())
            {
                continue;
            }
            if let Some((previous, previous_edge)) = graph.schemas.state().inferred.get(&target) {
                if previous.as_ref() != scope.fallback.as_ref() {
                    let other = graph.value(*previous_edge);
                    return Err(schema_error(
                        &value,
                        Code::ConflictingObjectContext,
                        SchemaReason::ContextConflict {
                            other_source: other.source_context(),
                            other_location: other.location(),
                        },
                    ));
                }
            } else if !graph.schemas.contains(target) {
                graph
                    .schemas
                    .state_mut()
                    .inferred
                    .insert(target, (scope.fallback.clone(), edge));
                Self::index_root(
                    graph,
                    Seed {
                        value: target_value,
                        profile: scope.fallback.clone(),
                        fallback: scope.fallback,
                        origin: Some(edge),
                    },
                    &mut edges,
                    limits,
                    cancellation,
                )?;
            }
        }
        Ok(())
    }
    fn index_root(
        graph: &mut Graph,
        seed: Seed,
        edges: &mut VecDeque<(NodeKey, NodeKey)>,
        limits: &Limits,
        cancellation: &Cancellation,
    ) -> Result<(), Diagnostic> {
        let owner = graph.owner(&seed.value)?;
        let base_len = owner.reference_base().map_or(0, |base| base.text.len());
        let owner_id = owner.id;
        Self::charge(graph, base_len, 0, &seed.value)?;
        let owner = graph.resource(owner_id).expect("source resource");
        let base = owner.reference_base().map(|base| ScopedUri {
            text: Arc::<str>::from(base.text),
            private: base.private,
        });
        let initial = Scope {
            root: (owner.id.0, 0),
            profile: seed.profile,
            fallback: seed.fallback,
            base,
        };
        let mut queue = VecDeque::new();
        queue.push_back((seed.value, initial, true));
        while let Some((value, mut scope, entry)) = queue.pop_front() {
            checkpoint(cancellation)?;
            bound(
                graph.schemas.state().nodes.len(),
                usize::from(!graph.schemas.contains(key(&value))),
                graph.limits.nodes,
                LimitKind::GraphNodes,
            )
            .map_err(|e| value.locate(e))?;
            let mut issue = if entry && value.get("$schema").is_none() {
                let owner = graph.owner(&value)?;
                let root = owner.json.root();
                if let Some(dialect) = root.get("jsonSchemaDialect")
                    && matches!(
                        Edition::detect(&root),
                        Ok(Edition::OpenApi31 | Edition::OpenApi32)
                    )
                {
                    profile_from(&dialect, limits.target_bytes).err()
                } else {
                    None
                }
            } else {
                None
            };
            let mut new_identity = None;
            let mut boundary = entry;
            if entry
                && scope.profile.modern()
                && let Some(dialect) = value.get("$schema")
            {
                match profile_from(&dialect, limits.target_bytes) {
                    Ok(profile) => scope.profile = Arc::new(profile),
                    Err(error) => issue = Some(error),
                }
            }
            if scope.profile.modern() && scope.profile.keywords_supported() {
                if let Some(id) = value.get("$id") {
                    let result = (|| {
                        let text = id.as_str().ok_or_else(|| {
                            schema_error(
                                &id,
                                Code::InvalidDeclaration,
                                SchemaReason::InvalidKeyword,
                            )
                        })?;
                        bound(0, text.len(), limits.target_bytes, LimitKind::TargetBytes)
                            .map_err(|e| id.locate(e))?;
                        let uri = resolve_scoped(text, scope.reference_base())
                            .map_err(|e| id.locate(e))?;
                        if uri.text.split_once('#').is_some_and(|(_, f)| !f.is_empty()) {
                            return Err(id.error(Code::InvalidResourceUri));
                        }
                        Ok(ScopedUri {
                            text: Arc::<str>::from(without_fragment(&uri.text)),
                            private: uri.private,
                        })
                    })();
                    match result {
                        Ok(uri) => {
                            new_identity = Some((uri.clone(), id));
                            scope.root = key(&value);
                            scope.base = Some(uri);
                            boundary = true;
                        }
                        Err(error) if matches!(error.code(), Code::Limit | Code::Cancelled) => {
                            return Err(error);
                        }
                        Err(error) => issue = Some(error),
                    }
                }
                if let Some(dialect) = value.get("$schema") {
                    if boundary {
                        match profile_from(&dialect, limits.target_bytes) {
                            Ok(profile) => {
                                Self::charge(
                                    graph,
                                    dialect.as_str().map_or(0, str::len),
                                    0,
                                    &dialect,
                                )?;
                                scope.profile = Arc::new(profile);
                            }
                            Err(error) => issue = Some(error),
                        }
                    } else {
                        issue = Some(schema_error(
                            &dialect,
                            Code::InvalidDeclaration,
                            SchemaReason::InvalidDialectSite,
                        ));
                    }
                }
            }
            if let Some(error) = &issue
                && matches!(error.code(), Code::Limit | Code::Cancelled)
            {
                return Err(error.clone());
            }
            if let Some(previous) = graph.schemas.scope(key(&value)) {
                if previous.profile != scope.profile
                    || previous.root != scope.root
                    || previous.base != scope.base
                {
                    return Err(value.error(Code::ConflictingObjectContext));
                }
                continue;
            }
            if let Some((uri, id)) = new_identity {
                Self::charge(graph, uri.text.len(), 0, &id)?;
                Self::identity(graph, uri.borrowed(), &value)?;
            }
            if value.kind() != ValueKind::Object
                && !(scope.profile.modern() && value.kind() == ValueKind::Boolean)
            {
                issue = Some(schema_error(
                    &value,
                    Code::InvalidDeclaration,
                    SchemaReason::InvalidKeyword,
                ));
            }
            graph.schemas.state_mut().roots.insert(scope.root);
            let scope_id = graph.schemas.state().scopes.len();
            graph.schemas.state_mut().scopes.push(scope.clone());
            graph.schemas.state_mut().nodes.insert(
                key(&value),
                Node {
                    scope: scope_id,
                    issue,
                },
            );
            if !scope.profile.keywords_supported()
                || graph
                    .schemas
                    .node(key(&value))
                    .expect("indexed")
                    .issue
                    .is_some()
            {
                continue;
            }
            if scope.profile.modern() {
                for keyword in ["$anchor", "$dynamicAnchor"] {
                    if let Some(anchor) = value.get(keyword) {
                        let Some(name) = anchor.as_str().filter(|s| anchor_name(s)) else {
                            graph
                                .schemas
                                .state_mut()
                                .nodes
                                .get_mut(&key(&value))
                                .expect("indexed")
                                .issue = Some(schema_error(
                                &anchor,
                                Code::InvalidDeclaration,
                                SchemaReason::InvalidKeyword,
                            ));
                            continue;
                        };
                        if let Some(claim) = graph.schemas.anchor(scope.root, name) {
                            let AnchorClaim::Unique {
                                node: previous,
                                dynamic,
                            } = claim
                            else {
                                // Retain only the first two distinct claimants.
                                continue;
                            };
                            let previous = graph
                                .value(previous)
                                .get(if dynamic { "$dynamicAnchor" } else { "$anchor" })
                                .expect("indexed anchor declaration");
                            if !graph.defer_duplicate_schema_anchors {
                                return Err(
                                    anchor.locate(Diagnostic::identity_collision(&previous))
                                );
                            }
                            let claim = graph
                                .schemas
                                .state_mut()
                                .anchors
                                .get_mut(&scope.root)
                                .and_then(|claims| claims.get_mut(name))
                                .expect("indexed anchor claim");
                            *claim = AnchorClaim::Duplicate {
                                first: key(&previous),
                                other: key(&anchor),
                            };
                            continue;
                        }
                        Self::charge(graph, name.len(), 0, &anchor)?;
                        if let Some(base) = scope.base.as_ref().and_then(ScopedUri::public_uri) {
                            let uri = format!("{}#{name}", without_fragment(base));
                            Self::identity(graph, ScopedUri::public(&uri), &value)?;
                        } else {
                            Self::charge(graph, 0, 1, &anchor)?;
                        }
                        graph
                            .schemas
                            .state_mut()
                            .anchors
                            .entry(scope.root)
                            .or_default()
                            .insert(
                                name.to_owned(),
                                AnchorClaim::Unique {
                                    node: key(&value),
                                    dynamic: keyword == "$dynamicAnchor",
                                },
                            );
                    }
                }
            }
            for keyword in ["$ref", "$dynamicRef"] {
                if keyword == "$dynamicRef" && !scope.profile.modern() {
                    continue;
                }
                if let Some(edge) = value.get(keyword) {
                    bound(
                        graph.reference_count,
                        graph.schemas.state().edges.saturating_add(1),
                        graph.limits.reference_edges,
                        LimitKind::GraphReferenceEdges,
                    )
                    .map_err(|e| edge.locate(e))?;
                    graph.schemas.state_mut().edges += 1;
                    edges.push_back((key(&value), key(&edge)));
                }
            }
            if !scope.profile.modern() && value.get("$ref").is_some() {
                continue;
            }
            if let Some(members) = value.members() {
                for (name, child) in members {
                    checkpoint(cancellation)?;
                    let mode = schema_child_mode(name, &scope.profile);
                    let mut enqueue = |child: Value| -> Result<(), Diagnostic> {
                        checkpoint(cancellation)?;
                        bound(
                            graph.schemas.state().nodes.len(),
                            queue.len().saturating_add(1),
                            graph.limits.nodes,
                            LimitKind::GraphNodes,
                        )
                        .map_err(|e| child.locate(e))?;
                        queue.push_back((child, scope.clone(), false));
                        Ok(())
                    };
                    match mode {
                        1 => enqueue(child)?,
                        2 => {
                            if let Some(members) = child.members() {
                                for (_, child) in members {
                                    enqueue(child)?;
                                }
                            }
                        }
                        3 => {
                            if let Some(items) = child.elements() {
                                for child in items {
                                    enqueue(child)?;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let _ = seed.origin; // origin is retained by inferred claims, never by an owning handle.
        Ok(())
    }
}
// This predicate performs no semantic admission: the ordered loop above still
// owns seed bounds, profiles and error sites. Empty/malformed containers produce
// no seeds, just as they do in that loop.
fn has_protocol_schema(graph: &Graph, node: NodeKey, context: Context) -> bool {
    match context.kind {
        ObjectKind::Document => {
            let value = graph.value(node);
            let map = if context.edition == Edition::Swagger20 {
                value.get("definitions")
            } else {
                value.get("components").and_then(|v| v.get("schemas"))
            };
            map.is_some_and(|v| v.members().is_some_and(|m| m.len() != 0))
        }
        ObjectKind::Reference(ReferenceKind::Parameter) => {
            let value = graph.value(node);
            (context.edition != Edition::Swagger20
                || value.get("in").is_some_and(|v| v.as_str() == Some("body")))
                && value.get("$ref").is_none()
                && value.get("schema").is_some()
        }
        ObjectKind::Reference(ReferenceKind::Header) if context.edition != Edition::Swagger20 => {
            let value = graph.value(node);
            value.get("$ref").is_none() && value.get("schema").is_some()
        }
        ObjectKind::Reference(ReferenceKind::Response) if context.edition == Edition::Swagger20 => {
            let value = graph.value(node);
            value.get("$ref").is_none() && value.get("schema").is_some()
        }
        ObjectKind::Media | ObjectKind::Reference(ReferenceKind::MediaType) => {
            let value = graph.value(node);
            value.get("schema").is_some()
                || context.edition == Edition::OpenApi32 && value.get("itemSchema").is_some()
        }
        _ => false,
    }
}
struct Seed {
    value: Value,
    profile: Arc<SchemaProfile>,
    fallback: Arc<SchemaProfile>,
    origin: Option<NodeKey>,
}
fn push_seed(seeds: &mut Vec<Seed>, seed: Seed, maximum: usize) -> Result<(), Diagnostic> {
    bound(seeds.len(), 1, maximum, LimitKind::GraphNodes).map_err(|e| seed.value.locate(e))?;
    seeds.push(seed);
    Ok(())
}
fn schema_child_mode(name: &str, profile: &SchemaProfile) -> u8 {
    match name {
        "properties" => 2,
        "items" | "additionalProperties" => 1,
        "allOf" => 3,
        "anyOf" | "oneOf" if *profile != SchemaProfile::Swagger20 => 3,
        "not" if *profile != SchemaProfile::Swagger20 => 1,
        "$defs" | "patternProperties" | "dependentSchemas" if profile.modern() => 2,
        "prefixItems" if profile.modern() => 3,
        "contains"
        | "propertyNames"
        | "if"
        | "then"
        | "else"
        | "unevaluatedItems"
        | "unevaluatedProperties"
        | "contentSchema"
            if profile.modern() =>
        {
            1
        }
        _ => 0,
    }
}
fn validate_profile(profile: &SchemaProfile) -> Result<(), Diagnostic> {
    if let SchemaProfile::JsonSchema { dialect_uri } = profile {
        identity_key(dialect_uri)?;
    }
    Ok(())
}
fn profile_from(value: &Value, maximum: usize) -> Result<SchemaProfile, Diagnostic> {
    let text = value.as_str().ok_or_else(|| {
        schema_error(
            value,
            Code::InvalidDeclaration,
            SchemaReason::InvalidKeyword,
        )
    })?;
    bound(0, text.len(), maximum, LimitKind::TargetBytes).map_err(|e| value.locate(e))?;
    let profile = SchemaProfile::JsonSchema {
        dialect_uri: text.to_owned(),
    };
    validate_profile(&profile).map_err(|_| {
        schema_error(
            value,
            Code::InvalidDeclaration,
            SchemaReason::InvalidKeyword,
        )
    })?;
    Ok(profile)
}
fn anchor_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
pub(crate) struct StaticTarget {
    pub target: NodeKey,
    pub dynamic: bool,
    pub reason: Option<SchemaAccessReason>,
}
impl Graph {
    pub(crate) fn schema_target(
        &self,
        node: NodeKey,
        edge: NodeKey,
        kind: SchemaReferenceKind,
        cancellation: &Cancellation,
    ) -> Result<StaticTarget, Diagnostic> {
        checkpoint(cancellation)?;
        self.schemas.check(node, self)?;
        let source = self.value(edge);
        let reference = source
            .as_str()
            .ok_or_else(|| source.error(Code::InvalidReference))?;
        let scope = self.schemas.scope(node).expect("checked");
        let address = self.address(
            &source,
            reference,
            scope.reference_base(),
            scope.root,
            Expects::Schema,
        )?;
        checkpoint(cancellation)?;
        // A requested-resource string is diagnostic data. Successful traversal
        // needs only the borrowed address and must not allocate this copy.
        let request = || {
            address
                .uri
                .as_ref()
                .and_then(ScopedUri::public_uri)
                .map(|u| without_fragment(u).to_owned())
        };
        let need = |kind, target, uri| NeedFact {
            source: ResourceId(node.0),
            pointer: source.location().pointer,
            requested_uri: uri,
            fragment: address.fragment.clone(),
            target,
            interpretation: ResourceInterpretation::Schema {
                default_profile: scope.fallback.as_ref().clone(),
            },
            need: kind,
        };
        let Some(root) = address.root.or(address.exact) else {
            let uri = request().ok_or_else(|| source.error(Code::MissingReference))?;
            return Err(source.error(Code::ResourceUnavailable).need_fact(need(
                ResourceNeedKind::Bytes,
                None,
                Some(uri),
            )));
        };
        // A schema can have the URI of an OpenAPI document. A fragment that the schema does not have
        // then still names a schema of the document, as `#/components/schemas/Name` does.
        let holds = |root: NodeKey| match &address.fragment {
            ResourceFragment::Root => true,
            ResourceFragment::Pointer(pointer) => self.value(root).pointer(pointer).is_ok(),
            ResourceFragment::Anchor(name) => self.schemas.anchor(root, name).is_some(),
        };
        let root = match address.document {
            Some(document) if !holds(root) && holds(document) => document,
            _ => root,
        };
        let resource = self
            .resource(ResourceId(root.0))
            .expect("target physical resource");
        let untyped = resource.json.root().get("openapi").is_none()
            && resource.json.root().get("swagger").is_none();
        let (target, dynamic) = if let Some(exact) = address.exact {
            let dynamic = matches!(&address.fragment, ResourceFragment::Anchor(name)
                if matches!(self.schemas.anchor(root, name), Some(AnchorClaim::Unique { dynamic:true,.. })));
            (exact, dynamic)
        } else {
            match &address.fragment {
                ResourceFragment::Root => (root, false),
                ResourceFragment::Pointer(pointer) => {
                    let target = self.value(root).pointer(pointer).map_err(|e| {
                        if e.code() == Code::InvalidPointer {
                            source.error(Code::InvalidReference)
                        } else {
                            source.locate(e)
                        }
                    })?;
                    (key(&target), false)
                }
                ResourceFragment::Anchor(name) => {
                    if !anchor_name(name) {
                        return Err(source.error(Code::InvalidReference));
                    }
                    if let Some(target) = self.schemas.resolve_anchor(self, root, name)? {
                        target
                    } else if self.schemas.contains(root) || !untyped {
                        if self.schemas.scope(root).is_some() {
                            self.schemas.check(root, self)?;
                        }
                        return Err(source.error(Code::MissingReference));
                    } else if untyped {
                        return Err(source.error(Code::ResourceLayoutRequired).need_fact(need(
                            ResourceNeedKind::Layout,
                            Some(resource.id),
                            request(),
                        )));
                    } else {
                        return Err(source.error(Code::MissingReference));
                    }
                }
            }
        };
        if !self.schemas.contains(target) {
            // Data under a known schema/protocol tree is deliberately inert.
            // Only an untyped region is recoverable by adding a layout.
            let mut parent = self.value(target).parent_value();
            let mut inside = false;
            while let Some(value) = parent {
                checkpoint(cancellation)?;
                if self.schemas.contains(key(&value)) {
                    inside = true;
                    break;
                }
                parent = value.parent_value();
            }
            if untyped && !inside && !self.contexts.contains_key(&target) {
                return Err(source.error(Code::ResourceLayoutRequired).need_fact(need(
                    ResourceNeedKind::Layout,
                    Some(resource.id),
                    request().or_else(|| resource.retrieval.clone()),
                )));
            }
            let mut error = source.error(Code::WrongReferenceKind);
            if target.0 == edge.0 {
                let previous = self.value(target).diagnostic_position();
                if error.source_context() == Some(previous.context) {
                    error.related.push(previous.location);
                }
            }
            return Err(error);
        }
        if let Err(error) = self.schemas.check(target, self)
            && error.code() != Code::UnsupportedSchema
        {
            return Err(error);
        }
        let target_scope = self.schemas.scope(target).expect("checked");
        let reason = if matches!(address.fragment, ResourceFragment::Pointer(_))
            && root != target_scope.root
        {
            Some(SchemaAccessReason::CrossingPointer)
        } else if let (Some(uri), Some(canonical)) = (&address.uri, target_scope.reference_base()) {
            (uri.private != canonical.private
                || (without_fragment(&uri.text) != canonical.text
                    && identity_key(without_fragment(&uri.text))? != identity_key(canonical.text)?))
            .then_some(SchemaAccessReason::RetrievalAlias)
        } else {
            None
        };
        Ok(StaticTarget {
            target,
            dynamic: kind == SchemaReferenceKind::DynamicRef && dynamic,
            reason,
        })
    }
}

// Deterministic cancellation injection is private to tests. Production has only
// the ordinary caller token check, shared by indexing and selected fact work.
pub(crate) fn checkpoint(cancellation: &Cancellation) -> Result<(), Diagnostic> {
    #[cfg(test)]
    TEST_CANCEL_AFTER.with(|remaining| {
        if let Some(value) = remaining.get() {
            if value <= 1 {
                remaining.set(None);
                cancellation.cancel();
            } else {
                remaining.set(Some(value - 1));
            }
        }
    });
    cancellation.check()
}
#[cfg(test)]
thread_local! { static TEST_CANCEL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) }; }
#[cfg(test)]
pub(crate) struct TestCancelGuard;
#[cfg(test)]
impl Drop for TestCancelGuard {
    fn drop(&mut self) {
        TEST_CANCEL_AFTER.with(|remaining| remaining.set(None));
    }
}
#[cfg(test)]
pub(crate) fn cancel_after_for_test(steps: usize) -> TestCancelGuard {
    TEST_CANCEL_AFTER.with(|remaining| remaining.set(Some(steps)));
    TestCancelGuard
}

#[cfg(test)]
mod lazy_index_tests {
    use super::*;
    use crate::graph::{DocumentBuilder, GraphLimits, ResourceInput, ResourceLayout};
    use crate::{Document, Input};
    use serde_json::json;

    fn document(value: serde_json::Value) -> Document {
        Document::parse(
            value.to_string(),
            Some("https://docs.example/api"),
            Limits::default(),
        )
        .unwrap()
    }

    #[test]
    fn empty_and_inert_reads_never_initialize_schema_state() {
        for components in [json!({}), json!({"schemas":{}}), json!({"schemas":42})] {
            let doc = document(json!({"openapi":"3.1.2","paths":{},"components":components,
                "x-schema":{"$schema":DRAFT2020,"$id":"https://ignored.example","type":"string"}}));
            assert!(doc.0.graph.schemas.state.is_none());
            for pointer in ["", "/x-schema"] {
                for _ in 0..3 {
                    let error = doc.entry_resource().schema_at(pointer).unwrap_err();
                    assert_eq!(error.code(), Code::WrongReferenceKind);
                    assert_eq!(error.location().unwrap().pointer, pointer);
                    let node = key(&doc.entry_resource().root().pointer(pointer).unwrap());
                    assert!(doc.0.graph.schemas.scope(node).is_none());
                    assert!(!doc.0.graph.schemas.contains(node));
                    assert!(doc.0.graph.schemas.anchor(node, "unused").is_none());
                    assert_eq!(
                        doc.0
                            .graph
                            .schemas
                            .check(node, &doc.0.graph)
                            .unwrap_err()
                            .code(),
                        Code::WrongReferenceKind
                    );
                    assert!(
                        doc.0
                            .graph
                            .schemas
                            .indexed_identity(None, "https://ignored.example")
                            .is_none()
                    );
                    assert!(doc.0.graph.schemas.state.is_none());
                }
            }
        }
        let swagger = document(json!({"swagger":"2.0","paths":{},"definitions":{}}));
        assert!(swagger.0.graph.schemas.state.is_none());
    }

    #[test]
    fn protocol_references_keep_physical_identities_without_schema_state() {
        let mut builder = DocumentBuilder::new(Limits::default(), GraphLimits::default());
        let entry = builder
            .add(
                ResourceInput::at(
                    "https://docs.example/api",
                    json!({
                        "openapi":"3.1.2","servers":[{"url":"https://api.example"}],
                        "paths":{"/send":{"$ref":"parts#/item"}}
                    })
                    .to_string()
                    .into_bytes(),
                )
                .unwrap(),
            )
            .unwrap();
        builder.add(ResourceInput::at("https://docs.example/parts", json!({
            "item":{"get":{"operationId":"send","responses":{"204":{"description":"done"}}}}
        }).to_string().into_bytes()).unwrap().layout(ResourceLayout::new().protocol("/item", ReferenceKind::PathItem, Edition::OpenApi31))).unwrap();
        let doc = builder.build(entry).unwrap();
        assert!(doc.0.graph.schemas.state.is_none());
        for _ in 0..3 {
            let op = doc.operation_id("send").unwrap();
            assert_eq!(
                op.prepare(&Input::default()).unwrap().target(),
                "https://api.example/send"
            );
            assert_eq!(op.describe().unwrap().responses.len(), 1);
            assert!(
                doc.0
                    .graph
                    .document_identity(None, "https://docs.example/parts")
                    .is_some()
            );
            assert!(
                doc.0
                    .graph
                    .schemas
                    .indexed_identity(None, "https://docs.example/parts")
                    .is_none()
            );
            assert!(doc.0.graph.schemas.state.is_none());
        }
    }

    #[test]
    fn genuine_malformed_and_opaque_seeds_keep_their_meaning() {
        for schema in [
            json!({}),
            json!(true),
            json!(42),
            json!({"$schema":"https://unknown.example/dialect"}),
        ] {
            let doc = document(
                json!({"openapi":"3.1.2","paths":{},"components":{"schemas":{"S":schema}}}),
            );
            assert!(doc.0.graph.schemas.state.is_some());
            let result = doc.entry_resource().schema_at("/components/schemas/S");
            if schema == json!(42) {
                let error = result.unwrap_err();
                assert_eq!(error.code(), Code::InvalidDeclaration);
                assert_eq!(
                    error.reason(),
                    Some(&DiagnosticReason::Schema(SchemaReason::InvalidKeyword))
                );
                assert_eq!(error.location().unwrap().pointer, "/components/schemas/S");
            } else {
                let schema = result.unwrap();
                if !schema.keywords_supported() {
                    assert_eq!(
                        schema.references().err().unwrap().code(),
                        Code::UnsupportedSchema
                    );
                } else {
                    assert_eq!(schema.references().unwrap().count(), 0);
                }
            }
        }
    }

    #[test]
    fn layout_completion_initializes_only_the_new_snapshot() {
        let old = document(json!({"openapi":"3.1.2","paths":{},"x-schema":{"type":"string"}}));
        let id = old.entry_resource().id();
        let mut builder = DocumentBuilder::from_document(&old);
        builder
            .enrich_layout(
                id,
                ResourceLayout::new().schema(
                    "/x-schema",
                    SchemaProfile::JsonSchema {
                        dialect_uri: DRAFT2020.into(),
                    },
                ),
            )
            .unwrap();
        let next = builder.build(id).unwrap();
        assert!(old.0.graph.schemas.state.is_none());
        assert_eq!(
            old.entry_resource()
                .schema_at("/x-schema")
                .unwrap_err()
                .code(),
            Code::WrongReferenceKind
        );
        assert!(next.0.graph.schemas.state.is_some());
        let current = next
            .entry_resource()
            .schema_at("/x-schema")
            .unwrap()
            .authored();
        let original = old.entry_resource().root().pointer("/x-schema").unwrap();
        assert_eq!(current.source_context(), original.source_context());
        assert_eq!(current.identity(), original.identity());
        assert_eq!(current.raw(), original.raw());
    }

    #[test]
    fn first_seed_bounds_precede_allocation_and_cancelled_state_releases_owners() {
        let doc = document(
            json!({"openapi":"3.1.2","paths":{},"x-schema":{"properties":{"p":{"type":"string"}}}}),
        );
        let value = doc.entry_resource().root().pointer("/x-schema").unwrap();
        let mut graph = Arc::try_unwrap(doc.0).ok().unwrap().graph;
        let profile = Arc::new(SchemaProfile::JsonSchema {
            dialect_uri: DRAFT2020.into(),
        });
        let seed = || Seed {
            value: value.clone(),
            profile: profile.clone(),
            fallback: profile.clone(),
            origin: None,
        };
        let before = graph.limits.metadata_bytes;
        let admitted = graph.metadata_usage().1;
        graph.limits.metadata_bytes = admitted;
        let error = SchemaIndex::index_root(
            &mut graph,
            seed(),
            &mut VecDeque::new(),
            &Limits::default(),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Limit {
                kind: LimitKind::GraphMetadataBytes,
                maximum: admitted,
                actual: admitted + "https://docs.example/api".len()
            })
        );
        assert_eq!(error.location().unwrap().pointer, "/x-schema");
        assert!(graph.schemas.state.is_none());
        graph.limits.metadata_bytes = before;
        let weak = Arc::downgrade(&profile);
        let token = Cancellation::default();
        let guard = cancel_after_for_test(2);
        let error = SchemaIndex::index_root(
            &mut graph,
            seed(),
            &mut VecDeque::new(),
            &Limits::default(),
            &token,
        )
        .unwrap_err();
        assert_eq!(error.code(), Code::Cancelled);
        assert!(graph.schemas.state.is_some());
        assert_eq!(graph.schemas.state().nodes.len(), 1);
        drop(guard);
        drop(profile);
        assert!(weak.upgrade().is_some());
        drop(graph);
        assert!(weak.upgrade().is_none());
    }
}
