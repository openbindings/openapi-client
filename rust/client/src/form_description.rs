//! Source-only selected form descriptions. All semantic queries use the one
//! indexed graph and the caller's shared, call-scoped fact budget.
use crate::diagnostics::Code;
use crate::exact::Value;
use crate::graph::{Graph, NodeKey, key};
use crate::inspect::{Edition, FieldRequirement, FieldShapeIssue, FieldShapeReason};
use crate::prepare::{BodyDeclaration, DescriptorWork, FieldDeclarations, MediaDeclaration};
use crate::schema::SchemaProfile;
use crate::schema_facts::{
    self, Fact, FactQuery, FactValue, FactWork, SchemaSelection, SchemaType,
};
use crate::source::SourcePosition;
use crate::{Diagnostic, Operation};

/// Original schema location and actual lexical interpretation; no flattened schema.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct SchemaDescription {
    /// Original source node.
    pub value: Value,
    /// Indexed lexical vocabulary, including an explicitly opaque dialect.
    pub profile: SchemaProfile,
}
/// Whether a supported static object shape permits additional names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldOpenness {
    /// Additional names are not prohibited by the supported static declarations.
    Open,
    /// A closed-schema hint; preparation does not enforce schema validation.
    ClosedHint,
    /// Static inspection cannot establish openness.
    Unknown,
}
/// Facts applicable to one selected field representation.
#[derive(Clone)]
#[non_exhaustive]
pub struct FormRepresentationDescription {
    /// Ordered Encoding content types or the one inferred default. Empty when no
    /// declared type decides the default, which then follows the supplied value.
    pub media_types: Vec<String>,
    /// Applicable effective coding. None means proved absence for content-based
    /// paths, or inapplicability for an explicit style; it is not a raw-source claim.
    pub content_encoding: Option<String>,
    /// Source-only contributing declaration positions.
    pub sources: Vec<SourcePosition>,
}
/// Selected or directly inventoried logical field sources.
#[derive(Clone)]
#[non_exhaustive]
pub struct BodyFieldDescription {
    /// Array conventions for this field. Partial inventories retain only known source facts.
    pub array_formats: crate::ArrayFormats,
    /// Exact decoded logical name.
    pub name: String,
    /// Protocol obligation or an inspection-only schema hint.
    pub requirement: FieldRequirement,
    /// Original contributing roots. Partial inventories retain only directly
    /// authored applicable roots, not a complete effective contributor set.
    pub schemas: Vec<SchemaDescription>,
    /// Original declaration establishing the selection or inventory.
    pub authored: Value,
    /// Field-specific original Encoding Object.
    pub encoding: Option<Value>,
    /// None means representation facts were not queried.
    pub representation: Option<FormRepresentationDescription>,
}
/// Completeness of a shallow logical field inventory, not instance validation.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum BodyFields {
    /// Not a form representation.
    NotApplicable,
    /// Complete supported static inventory.
    Declared {
        /// Fields in declaration/contributor order.
        fields: Vec<BodyFieldDescription>,
        /// Static additional-name hint.
        openness: FieldOpenness,
    },
    /// No useful supported field inventory could be established.
    Opaque(FieldShapeIssue),
    /// Incomplete directly authored source inventory. Selected fact queries may
    /// still refuse; these roots are not a successful effective Property query.
    Partial {
        /// Direct applicable fields only.
        fields: Vec<BodyFieldDescription>,
        /// Unknown if the omitted semantics can change openness.
        openness: FieldOpenness,
        /// Source of the uninspected remainder.
        issue: FieldShapeIssue,
    },
}
/// One representation retaining source-only declarations and optional field inventory.
#[derive(Clone)]
#[non_exhaustive]
pub struct MediaDescription {
    /// Effective media type or range.
    pub media_type: String,
    /// Original declaration.
    pub authored: Value,
    /// Original schema use site.
    pub schema: Option<SchemaDescription>,
    /// Opaque Encoding Objects.
    pub encoding: Option<Value>,
    /// OAS 3.2 sequential-item use site, if applicable.
    pub item_schema: Option<SchemaDescription>,
    /// Named form inventory.
    pub fields: BodyFields,
    /// OAS 3.2 positional encodings.
    pub prefix_encoding: Option<Value>,
    /// OAS 3.2 repeated encoding.
    pub item_encoding: Option<Value>,
}
/// Effective body declaration with original reference provenance.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct RequestBodyDescription {
    /// Original wrapper, target and reference chain.
    pub declaration: crate::graph::ResolvedReference,
    /// Whether omission is permitted.
    pub required: bool,
    /// Effective representations.
    pub media: Vec<MediaDescription>,
    /// Malformed content keys and the reason each was ignored.
    pub ignored_media: Vec<(String, Code)>,
    /// No representation constraint was authored.
    pub media_unrestricted: bool,
}
macro_rules! safe_debug {
    ($($t:ty),*) => {$(impl std::fmt::Debug for $t {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(concat!(stringify!($t), " { .. }")) }
    })*};
}
safe_debug!(
    FormRepresentationDescription,
    BodyFieldDescription,
    MediaDescription
);

pub(crate) fn root_selection(media: &MediaDeclaration) -> SchemaSelection {
    SchemaSelection(media.schema.iter().map(|s| key(&s.value)).collect())
}
pub(crate) fn fact(
    graph: &Graph,
    selection: &SchemaSelection,
    query: FactQuery<'_>,
    work: &mut FactWork<'_>,
    source: &Value,
) -> Result<(Option<FactValue>, Vec<NodeKey>), Diagnostic> {
    fact_beside(graph, selection, Vec::new(), query, work, source)
}
/// [`fact`], where `chosen` settles some keywords beforehand.
fn fact_beside(
    graph: &Graph,
    selection: &SchemaSelection,
    chosen: Vec<schema_facts::composition::Choice>,
    query: FactQuery<'_>,
    work: &mut FactWork<'_>,
    source: &Value,
) -> Result<(Option<FactValue>, Vec<NodeKey>), Diagnostic> {
    let result = schema_facts::query(graph, selection, query, work)?;
    if !matches!(query, FactQuery::Property(_))
        && matches!(
            result,
            Fact::Indeterminate {
                reason: crate::schema::SchemaReason::Composition,
                ..
            }
        )
    {
        use schema_facts::composition::{each_beside, possible};
        let mut combined = None;
        let mut provenance = Vec::new();
        let mut open_types = false;
        let mut read = false;
        let mut refusal = None;
        let mut conflict = None;
        let mut arrays = false;
        each_beside(graph, selection, chosen, work, |nodes, work| {
            // Items are asked of an array. Once a reading admits one, only such readings count.
            if query == FactQuery::Items {
                let admits = admits_array(graph, nodes, work, source)?;
                if arrays && !admits {
                    return Ok(());
                }
                if admits && !arrays {
                    arrays = true;
                    (combined, conflict) = (None, None);
                    provenance.clear();
                }
            }
            // The answer is what the readings that a value can satisfy say together.
            let (value, sites) = match possible(graph, nodes, query, work, source)? {
                Ok(facts) => facts,
                Err(error) => {
                    refusal.get_or_insert(error);
                    return Ok(());
                }
            };
            read = true;
            work.charge(sites.len(), source)?;
            provenance.extend(sites);
            match (&mut combined, value) {
                (_, None) => open_types |= query == FactQuery::Types,
                (Some(FactValue::Types(previous)), Some(FactValue::Types(types))) => {
                    previous.extend(types);
                    previous.sort_unstable();
                    previous.dedup();
                }
                (None, value) => combined = value,
                (Some(previous), Some(value)) if *previous == value => {}
                _ => {
                    conflict = Some(crate::schema::schema_error(
                        source,
                        Code::UnsupportedSchema,
                        crate::schema::SchemaReason::ConflictingFacts,
                    ));
                }
            }
            Ok(())
        })?;
        if let Some(conflict) = conflict {
            return Err(conflict);
        }
        return match refusal {
            Some(error) if !read => Err(error),
            _ => Ok((if open_types { None } else { combined }, provenance)),
        };
    }
    fact_result(graph, result, source)
}
/// Whether an array can satisfy this reading, by its types. A malformed type decides nothing here.
fn admits_array(
    graph: &Graph,
    nodes: &[NodeKey],
    work: &mut FactWork<'_>,
    source: &Value,
) -> Result<bool, Diagnostic> {
    match schema_facts::composition::possible(graph, nodes, FactQuery::Types, work, source) {
        Ok(Ok((Some(FactValue::Types(types)), _))) => Ok(types.contains(&SchemaType::Array)),
        Ok(types) => Ok(types.is_ok()),
        Err(error) if matches!(error.code(), Code::Cancelled | Code::Limit) => Err(error),
        Err(_) => Ok(true),
    }
}
pub(crate) fn fact_result(
    graph: &Graph,
    result: Fact<FactValue>,
    source: &Value,
) -> Result<(Option<FactValue>, Vec<NodeKey>), Diagnostic> {
    match result {
        Fact::Known { value, provenance } => Ok((Some(value), provenance)),
        Fact::Absent { provenance } => Ok((None, provenance)),
        Fact::Need(need) => {
            let site = graph
                .resource(need.source)
                .expect("need source")
                .json
                .root()
                .pointer(&need.pointer)
                .expect("need site");
            let code = match need.need {
                crate::graph::ResourceNeedKind::Bytes => Code::ResourceUnavailable,
                crate::graph::ResourceNeedKind::Layout => Code::ResourceLayoutRequired,
            };
            Err(site.error(code).need_fact(need))
        }
        Fact::Indeterminate { reason, sites } => {
            let site = sites
                .first()
                .map(|n| graph.value(*n))
                .unwrap_or_else(|| source.clone());
            Err(crate::schema::schema_error(
                &site,
                Code::UnsupportedSchema,
                reason,
            ))
        }
        Fact::Invalid(error) => Err(error),
    }
}
pub(crate) fn selected_property(
    graph: &Graph,
    roots: &SchemaSelection,
    name: &str,
    facts: &mut FactWork<'_>,
    source: &Value,
) -> Result<SchemaSelection, Diagnostic> {
    match fact(graph, roots, FactQuery::Property(name), facts, source)?.0 {
        Some(FactValue::Selection(s)) => Ok(s),
        None => Ok(SchemaSelection(vec![])),
        _ => unreachable!("property query"),
    }
}
/// A coding that `found` holds, or a contradiction between codings, may come from an ambiguous
/// `anyOf` or `oneOf`. In OpenAPI 3.2 those say nothing, so the question is asked without them.
fn without_ambiguous(
    graph: &Graph,
    roots: &SchemaSelection,
    query: FactQuery<'_>,
    facts: &mut FactWork<'_>,
    source: &Value,
    found: Result<schema_facts::composition::LocalFacts, Diagnostic>,
) -> Result<schema_facts::composition::LocalFacts, Diagnostic> {
    let ambiguous = schema_facts::composition::ambiguous(graph, roots, facts)?;
    if ambiguous.is_empty() {
        return found;
    }
    fact_beside(graph, roots, ambiguous, query, facts, source)
}
pub(crate) fn selected_items(
    graph: &Graph,
    roots: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
    edition32: bool,
) -> Result<SchemaSelection, Diagnostic> {
    let query = FactQuery::Items;
    let mut found = fact(graph, roots, query, facts, source)?;
    if edition32 && let Some(FactValue::Items(schema_facts::Items::Homogeneous(items))) = &found.0 {
        match effective_coding(graph, items, facts, source, edition32) {
            Ok((None, _)) => {}
            Err(error) if !contradicts(&error) => {
                if matches!(error.code(), Code::Cancelled | Code::Limit) {
                    return Err(error);
                }
            }
            _ => found = without_ambiguous(graph, roots, query, facts, source, Ok(found))?,
        }
    }
    match found.0 {
        Some(FactValue::Items(schema_facts::Items::Homogeneous(s))) => Ok(s),
        None => Ok(SchemaSelection(vec![])),
        Some(_) => Err(source.error(Code::UnsupportedMedia).reasoned(
            crate::diagnostics::DiagnosticReason::Form(
                crate::form::FormReason::StructuredMultipart,
            ),
        )),
    }
}
pub(crate) enum ItemSchemas {
    Uniform(SchemaSelection),
    Positional(Vec<Value>),
}
impl ItemSchemas {
    pub(crate) fn at(&self, index: usize) -> SchemaSelection {
        match self {
            Self::Uniform(s) => s.clone(),
            Self::Positional(schemas) => SchemaSelection(
                schemas
                    .iter()
                    .filter_map(|s| {
                        s.get("prefixItems")
                            .and_then(|v| v.at(index))
                            .or_else(|| s.get("items"))
                    })
                    .map(|v| key(&v))
                    .collect(),
            ),
        }
    }
}
pub(crate) fn form_items(
    graph: &Graph,
    roots: &SchemaSelection,
    work: &mut FactWork<'_>,
    source: &Value,
    edition: Edition,
) -> Result<ItemSchemas, Diagnostic> {
    let edition32 = edition == Edition::OpenApi32;
    match selected_items(graph, roots, work, source, edition32) {
        Ok(s) => Ok(ItemSchemas::Uniform(s)),
        Err(e) if edition32 => {
            let schema_facts::composition::Reading::Nodes(nodes) =
                schema_facts::composition::read(graph, roots, Some(&[]), work)?
            else {
                return Err(e);
            };
            let schemas: Vec<_> = nodes.into_iter().map(|n| graph.value(n)).collect();
            if schemas.iter().any(|s| s.get("prefixItems").is_some()) {
                Ok(ItemSchemas::Positional(schemas))
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}
fn contradicts(error: &Diagnostic) -> bool {
    let conflict = crate::schema::SchemaReason::ConflictingFacts;
    error.reason() == Some(&crate::diagnostics::DiagnosticReason::Schema(conflict))
}
pub(crate) fn effective_coding(
    graph: &Graph,
    roots: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
    edition32: bool,
) -> Result<(Option<String>, Vec<NodeKey>), Diagnostic> {
    let query = FactQuery::EffectiveEncoding;
    let mut found = fact(graph, roots, query, facts, source);
    if edition32 && (found.as_ref()).map_or_else(contradicts, |(coding, _)| coding.is_some()) {
        found = without_ambiguous(graph, roots, query, facts, source, found);
    }
    let (value, sites) = found?;
    Ok((
        match value {
            Some(FactValue::Text(s)) => Some(s),
            None => None,
            _ => unreachable!("coding query"),
        },
        sites,
    ))
}
/// Refuse a coded value that its schemas leave no type. OpenAPI 3.0 reads neither `anyOf` nor
/// `oneOf` for a part, so there they refuse none whose coding stands outside them.
pub(crate) fn coded_types(
    graph: &Graph,
    roots: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
    edition: Edition,
) -> Result<(), Diagnostic> {
    use schema_facts::composition::{Reading, local, read_branches};
    let Err(error) = fact(graph, roots, FactQuery::Types, facts, source) else {
        return Ok(());
    };
    if edition != Edition::OpenApi30 || matches!(error.code(), Code::Cancelled | Code::Limit) {
        return Err(error);
    }
    let Reading::Nodes(nodes) = read_branches(graph, roots, None, facts, false)? else {
        unreachable!("no entry is chosen")
    };
    if local(graph, &nodes, FactQuery::EffectiveEncoding, facts, source)?
        .0
        .is_none()
    {
        return Err(error);
    }
    local(graph, &nodes, FactQuery::Types, facts, source).map(drop)
}
/// The default media the declared types choose, or None when no type is declared or
/// the declared types disagree, leaving the choice to the supplied value.
pub(crate) fn default_media(
    graph: &Graph,
    roots: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
) -> Result<(Option<&'static str>, Vec<NodeKey>), Diagnostic> {
    if let [node] = roots.0.as_slice()
        && graph
            .schemas
            .scope(*node)
            .is_some_and(|s| *s.profile == SchemaProfile::OpenApi30)
    {
        let schema = graph.value(*node);
        if schema.get("$ref").is_none() && schema.get("type").is_some_and(|v| v.as_str().is_none())
        {
            return Ok((None, vec![*node]));
        }
    }
    let (value, mut sites) = fact(graph, roots, FactQuery::Types, facts, source)?;
    let Some(FactValue::Types(types)) = value else {
        let explicit = roots.0.first().is_some_and(|node| {
            graph
                .schemas
                .scope(*node)
                .is_some_and(|s| s.profile.modern())
        });
        return Ok((explicit.then_some("application/octet-stream"), sites));
    };
    let needs_legacy_format = types.contains(&SchemaType::String);
    let only_string = types
        .iter()
        .all(|ty| matches!(ty, SchemaType::String | SchemaType::Null));
    let mut result = None;
    for ty in types {
        let media = match ty {
            SchemaType::String | SchemaType::Boolean | SchemaType::Number | SchemaType::Integer => {
                "text/plain"
            }
            SchemaType::Object | SchemaType::Array => "application/json",
            // A null alternative decides nothing for a value that is sent:
            // the other declared types choose the row.
            SchemaType::Null => continue,
        };
        if result.is_some_and(|previous| previous != media) {
            return Ok((None, sites));
        }
        result = Some(media);
    }
    // Legacy binary/byte only applies in the lexical OAS3.0 profile, including refs.
    let (binary, legacy_sites) = if needs_legacy_format {
        fact(graph, roots, FactQuery::LegacyBinary, facts, source)?
    } else {
        (None, vec![])
    };
    let conflict = || {
        crate::schema::schema_error(
            source,
            Code::UnsupportedSchema,
            crate::schema::SchemaReason::ConflictingFacts,
        )
    };
    // Formats that select different media types give a string no default.
    if binary.is_some()
        && formats(graph, roots, facts)?
            .iter()
            .any(|name| !matches!(name.as_str(), "binary" | "byte"))
    {
        return Err(conflict());
    }
    let mut early_binary = false;
    if needs_legacy_format
        && result == Some("text/plain")
        && graph
            .resource_root(source)?
            .get("openapi")
            .is_some_and(|v| matches!(v.as_str(), Some("3.1.0" | "3.1.1")))
    {
        // `binary` decides for a string, and the other formats are annotations. Beside a second
        // type it is not known for which of them it stands.
        let names = formats(graph, roots, facts)?;
        early_binary = names.contains("binary");
        if early_binary && names.len() > 1 && !only_string {
            return Err(conflict());
        }
    }
    let media = if binary.is_some() || early_binary {
        "application/octet-stream"
    } else {
        // Only `null` is declared: the default table has no row for it.
        result.ok_or_else(conflict)?
    };
    facts.charge(legacy_sites.len(), source)?;
    sites.extend(legacy_sites);
    Ok((Some(media), sites))
}
/// The formats that the schemas which apply name, those of `anyOf` and `oneOf` entries included.
fn formats(
    graph: &Graph,
    roots: &SchemaSelection,
    facts: &mut FactWork<'_>,
) -> Result<std::collections::BTreeSet<String>, Diagnostic> {
    use schema_facts::composition::{Reading, read};
    let Reading::Nodes(nodes) = read(graph, roots, None, facts)? else {
        unreachable!("every entry is read")
    };
    let mut names = std::collections::BTreeSet::new();
    for node in nodes {
        let schema = graph.value(node);
        facts.charge(1, &schema)?;
        if let Some(site) = schema.get("format") {
            let name = site.as_str().ok_or_else(|| {
                let reason = crate::schema::SchemaReason::InvalidKeyword;
                crate::schema::schema_error(&site, Code::InvalidDeclaration, reason)
            })?;
            facts.charge(name.len(), &site)?;
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}
impl Operation {
    fn select_form_media(
        &self,
        body: BodyDeclaration,
        media_type: &str,
        selected: &crate::media::MediaType,
        work: &mut DescriptorWork<'_>,
    ) -> Result<MediaDeclaration, Diagnostic> {
        let completed = self.complete_media(&body, media_type, work)?;
        let mut matching = body
            .media
            .into_iter()
            .filter_map(|m| {
                crate::prepare::parse_media(&m.media_type, true)
                    .ok()
                    .and_then(|key| {
                        crate::prepare::media_matches(&key, selected).map(|rank| (rank, m))
                    })
            })
            .collect::<Vec<_>>();
        matching.sort_by_key(|(rank, _)| *rank);
        let Some((rank, media)) = matching.pop() else {
            return completed.ok_or_else(|| self.value().error(Code::InvalidSelection));
        };
        if matching
            .last()
            .is_some_and(|(previous, _)| previous == &rank)
        {
            return Err(media.authored.error(Code::AmbiguousSelection));
        }
        Ok(media)
    }

    /// Inspect the array conventions for one member of a 3.2 whole-query form.
    pub fn querystring_array_formats(
        &self,
        parameter: &str,
        field: &str,
    ) -> Result<crate::ArrayFormats, Diagnostic> {
        let parameters = self.parameters()?;
        let media = parameters
            .iter()
            .find(|p| {
                p.name() == parameter && p.location() == crate::ParameterLocation::QueryString
            })
            .and_then(|p| p.query_form.as_ref())
            .ok_or_else(|| self.value().error(Code::InvalidSelection))?;
        self.field_array_formats(
            media,
            field,
            false,
            &mut FactWork::new(&self.store.limits, &crate::Cancellation::default()),
        )
    }
    fn field_array_formats(
        &self,
        media: &MediaDeclaration,
        name: &str,
        multipart: bool,
        facts: &mut FactWork<'_>,
    ) -> Result<crate::ArrayFormats, Diagnostic> {
        let edition = self.store.edition.clone()?;
        let encoding = media.encoding.as_ref().and_then(|v| v.get(name));
        let Some(cfg) = crate::form::style(encoding.as_ref(), edition, multipart)? else {
            return Ok(crate::array_format::NONE);
        };
        let roots = crate::form::composition::property(
            &self.store.graph,
            &root_selection(media),
            name,
            facts,
            &media.authored,
            crate::form::composition::Writing {
                styled: true,
                encoding: encoding.as_ref(),
            },
            None,
        )?;
        crate::array_format::inspect(
            &self.store.graph,
            &roots,
            cfg,
            edition == Edition::OpenApi32,
            facts,
        )
        .map_err(|e| e.bind_graph(&self.store))
    }
    pub(crate) fn describe_body(
        &self,
        body: BodyDeclaration,
        work: &mut DescriptorWork<'_>,
        facts: &mut FactWork<'_>,
    ) -> Result<RequestBodyDescription, Diagnostic> {
        Ok(RequestBodyDescription {
            ignored_media: crate::prepare::ignored_media(&body.declaration.target, work)?,
            declaration: body.declaration,
            required: body.required,
            media: body
                .media
                .into_iter()
                .map(|m| self.describe_media(m, work, facts))
                .collect::<Result<_, _>>()?,
            media_unrestricted: body.media_unrestricted,
        })
    }
    pub(crate) fn describe_media(
        &self,
        media: MediaDeclaration,
        work: &mut DescriptorWork<'_>,
        facts: &mut FactWork<'_>,
    ) -> Result<MediaDescription, Diagnostic> {
        let fields = self.describe_inventory(&media, work, facts)?;
        Ok(MediaDescription {
            media_type: media.media_type,
            authored: media.authored,
            schema: media.schema.map(|s| s.into_description()),
            encoding: media.encoding,
            item_schema: media.item_schema.map(|s| s.into_description()),
            fields,
            prefix_encoding: media.prefix_encoding,
            item_encoding: media.item_encoding,
        })
    }
    fn field_sources(
        &self,
        selection: &SchemaSelection,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Vec<SchemaDescription>, Diagnostic> {
        selection
            .0
            .iter()
            .map(|n| {
                self.schema_description(self.store.graph.value(*n), work)
                    .map(|d| d.into_description())
            })
            .collect()
    }
    fn hint(
        &self,
        roots: &SchemaSelection,
        name: &str,
        facts: &mut FactWork<'_>,
        source: &Value,
    ) -> Result<FieldRequirement, Diagnostic> {
        let graph = &self.store.graph;
        match schema_facts::query(graph, roots, FactQuery::RequiredHint(name), facts)? {
            Fact::Known {
                value: FactValue::RequiredHint,
                ..
            } => Ok(FieldRequirement::SchemaRequired),
            Fact::Absent { .. } => Ok(FieldRequirement::Optional),
            Fact::Indeterminate { .. } => Ok(FieldRequirement::UnknownHint),
            Fact::Invalid(e) => Err(e),
            Fact::Need(need) => {
                let site = graph
                    .resource(need.source)
                    .expect("need source")
                    .json
                    .root()
                    .pointer(&need.pointer)
                    .expect("need source");
                Err(site
                    .error(if need.need == crate::graph::ResourceNeedKind::Bytes {
                        Code::ResourceUnavailable
                    } else {
                        Code::ResourceLayoutRequired
                    })
                    .need_fact(need))
            }
            Fact::Known { .. } => Err(source.error(Code::UnsupportedSchema)),
        }
    }
    fn describe_inventory(
        &self,
        media: &MediaDeclaration,
        work: &mut DescriptorWork<'_>,
        facts: &mut FactWork<'_>,
    ) -> Result<BodyFields, Diagnostic> {
        let parsed = crate::prepare::parse_media(&media.media_type, true)?;
        if !parsed.essence.starts_with("multipart/")
            && parsed.essence != "application/x-www-form-urlencoded"
        {
            return Ok(BodyFields::NotApplicable);
        }
        if let FieldDeclarations::Declared(fields) = &media.fields {
            let mut output = Vec::new();
            for f in fields {
                work.entry(&f.authored)?;
                output.push(BodyFieldDescription {
                    array_formats: crate::array_format::NONE,
                    name: work.text(&f.authored, &f.name)?,
                    requirement: f.requirement,
                    schemas: vec![f.schema.describe()],
                    authored: f.authored.clone(),
                    encoding: f.encoding.clone(),
                    representation: None,
                });
            }
            return Ok(BodyFields::Declared {
                fields: output,
                openness: FieldOpenness::ClosedHint,
            });
        }
        let Some(schema) = media.schema.as_ref() else {
            return Ok(BodyFields::Opaque(FieldShapeIssue {
                reason: FieldShapeReason::MissingSchema,
                source: media.authored.clone(),
            }));
        };
        if media.prefix_encoding.is_some() || media.item_encoding.is_some() {
            return Ok(BodyFields::Opaque(FieldShapeIssue {
                reason: FieldShapeReason::PositionalEncoding,
                source: media.authored.clone(),
            }));
        }
        let roots = root_selection(media);
        let shape = schema_facts::query(&self.store.graph, &roots, FactQuery::ObjectShape, facts)?;
        let (names, openness) = match shape {
            Fact::Known {
                value: FactValue::Shape(shape),
                ..
            } if !shape.incomplete => (
                shape.names,
                if shape.open {
                    FieldOpenness::Open
                } else {
                    FieldOpenness::ClosedHint
                },
            ),
            Fact::Known { .. } => {
                return self.partial_inventory(media, FieldShapeReason::SchemaShape, work, facts);
            }
            Fact::Indeterminate { reason, .. } => {
                return self.partial_inventory(
                    media,
                    if reason == crate::schema::SchemaReason::Composition {
                        FieldShapeReason::Composition
                    } else {
                        FieldShapeReason::SchemaShape
                    },
                    work,
                    facts,
                );
            }
            other => {
                // Preserve actual needs and malformed declarations with the same conversion.
                fact_result(&self.store.graph, other, &schema.value)?;
                (vec![], FieldOpenness::Open)
            }
        };
        let mut fields = Vec::new();
        for name in names {
            work.entry(&schema.value)?;
            let selection =
                selected_property(&self.store.graph, &roots, &name, facts, &schema.value)?;
            let authored = selection
                .0
                .first()
                .map(|n| self.store.graph.value(*n))
                .unwrap_or_else(|| schema.value.clone());
            let requirement = self.hint(&roots, &name, facts, &schema.value)?;
            fields.push(BodyFieldDescription {
                array_formats: facts.hint(|facts| {
                    crate::array_format::hint(self.field_array_formats(
                        media,
                        &name,
                        parsed.essence == "multipart/form-data",
                        facts,
                    ))
                })?,
                name,
                requirement,
                schemas: self.field_sources(&selection, work)?,
                authored,
                encoding: None,
                representation: None,
            });
            let last = fields.last_mut().unwrap();
            last.encoding = media.encoding.as_ref().and_then(|e| e.get(&last.name));
        }
        Ok(BodyFields::Declared { fields, openness })
    }
    fn partial_inventory(
        &self,
        media: &MediaDeclaration,
        reason: FieldShapeReason,
        work: &mut DescriptorWork<'_>,
        facts: &mut FactWork<'_>,
    ) -> Result<BodyFields, Diagnostic> {
        let schema = media.schema.as_ref().expect("schema checked");
        let mut fields = Vec::new();
        if !(schema.value.get("$ref").is_some() && !schema.profile.modern())
            && let Some(properties) = schema.value.get("properties")
        {
            let multipart = crate::prepare::parse_media(&media.media_type, true)?.essence
                == "multipart/form-data";
            for (name, property) in properties
                .members()
                .ok_or_else(|| properties.error(Code::InvalidDeclaration))?
            {
                work.declaration(&property)?;
                if self.store.graph.schemas.scope(key(&property)).is_none() {
                    continue;
                }
                fields.push(BodyFieldDescription {
                    array_formats: facts.hint(|facts| {
                        crate::array_format::hint(
                            self.field_array_formats(media, name, multipart, facts),
                        )
                    })?,
                    name: work.text(&property, name)?,
                    requirement: FieldRequirement::UnknownHint,
                    schemas: vec![
                        self.schema_description(property.clone(), work)?
                            .into_description(),
                    ],
                    authored: property,
                    encoding: media.encoding.as_ref().and_then(|e| e.get(name)),
                    representation: None,
                });
            }
        }
        Ok(BodyFields::Partial {
            fields,
            openness: FieldOpenness::Unknown,
            issue: FieldShapeIssue {
                reason,
                source: schema.value.clone(),
            },
        })
    }
    /// Inspect only one form field's applicable default representation and schema sources.
    /// This does not compile credentials/responses or inspect unrelated field schemas.
    pub fn describe_form_field(
        &self,
        media_type: &str,
        name: &str,
    ) -> Result<BodyFieldDescription, Diagnostic> {
        self.describe_form_field_with_cancellation(
            media_type,
            name,
            &crate::Cancellation::default(),
        )
    }
    /// Selected form inspection with the same typed resource recovery as preparation.
    pub fn describe_form_field_with_cancellation(
        &self,
        media_type: &str,
        name: &str,
        cancellation: &crate::Cancellation,
    ) -> Result<BodyFieldDescription, Diagnostic> {
        self.describe_form_field_inner(media_type, name, cancellation)
            .map_err(|e| e.bind_graph(&self.store))
    }
    fn describe_form_field_inner(
        &self,
        media_type: &str,
        name: &str,
        cancellation: &crate::Cancellation,
    ) -> Result<BodyFieldDescription, Diagnostic> {
        crate::schema::checkpoint(cancellation)?;
        let mut work = DescriptorWork::with_cancellation(&self.store.limits, cancellation);
        let mut facts = FactWork::new(&self.store.limits, cancellation);
        let body = self
            .body_description(&mut work)?
            .ok_or_else(|| self.value().error(Code::InvalidSelection))?;
        let selected = crate::prepare::parse_media(media_type, false)?;
        if !matches!(
            selected.essence.as_str(),
            "multipart/form-data" | "application/x-www-form-urlencoded"
        ) {
            return Err(self.value().error(Code::UnsupportedMedia));
        }
        let media = self.select_form_media(body, media_type, &selected, &mut work)?;
        let media = &media;
        let edition = self.store.edition.clone()?;
        let encoding = media.encoding.as_ref().and_then(|e| e.get(name));
        let styled = crate::form::style(
            encoding.as_ref(),
            edition,
            selected.essence == "multipart/form-data",
        )?
        .is_some();
        let roots = root_selection(media);
        let legacy = if let FieldDeclarations::Declared(fields) = &media.fields {
            fields.iter().find(|f| f.name == name)
        } else {
            None
        };
        if edition == Edition::Swagger20 && legacy.is_none() {
            return Err(media.authored.error(Code::InvalidSelection).reasoned(
                crate::diagnostics::DiagnosticReason::Form(crate::form::FormReason::UnknownField),
            ));
        }
        let selection = if styled {
            SchemaSelection(vec![])
        } else {
            crate::form::composition::property(
                &self.store.graph,
                &roots,
                name,
                &mut facts,
                &media.authored,
                crate::form::composition::Writing {
                    styled,
                    encoding: encoding.as_ref(),
                },
                None,
            )?
        };
        let authored = legacy
            .map(|f| f.authored.clone())
            .or_else(|| selection.0.first().map(|n| self.store.graph.value(*n)))
            .unwrap_or_else(|| media.authored.clone());
        let requirement = if let Some(f) = legacy {
            f.requirement
        } else {
            self.hint(&roots, name, &mut facts, &media.authored)?
        };
        let schemas = if let Some(f) = legacy {
            vec![f.schema.describe()]
        } else if styled {
            // Styles don't demand selected property semantics. Retain only an indexed
            // direct local source when it is applicable, never follow raw references.
            match media
                .schema
                .as_ref()
                .filter(|s| s.profile.modern() || s.value.get("$ref").is_none())
                .and_then(|s| s.value.get("properties"))
                .and_then(|p| p.get(name))
            {
                Some(v) if self.store.graph.schemas.scope(key(&v)).is_some() => {
                    vec![self.schema_description(v, &mut work)?.into_description()]
                }
                _ => vec![],
            }
        } else {
            self.field_sources(&selection, &mut work)?
        };
        let representation = crate::form::describe_representation(
            &self.store.graph,
            &selection,
            legacy.map(|f| &f.schema.value),
            encoding.as_ref(),
            &authored,
            edition,
            selected.essence == "multipart/form-data",
            &mut work,
            &mut facts,
        )?;
        Ok(BodyFieldDescription {
            array_formats: self.field_array_formats(
                media,
                name,
                selected.essence == "multipart/form-data",
                &mut facts,
            )?,
            name: work.text(&authored, name)?,
            requirement,
            schemas,
            authored,
            encoding,
            representation: Some(representation),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use crate::{diagnostics::*, form::*, schema::*};
    use serde_json::json;
    #[test]
    fn frozen_required_profile_syntax_twins() {
        let packet: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/g2b/required-syntax.json"))
                .unwrap();
        for case in packet["controls"].as_array().unwrap() {
            let edition = case["edition"].as_str().unwrap();
            let spec = if edition == "2.0" {
                json!({"swagger":edition,"paths":{},"definitions":{"Root":case["schema"],"Base":case["referenced_Base"]}})
            } else {
                json!({"openapi":edition,"paths":{},"components":{"schemas":{"Root":case["schema"],"Base":case["referenced_Base"]}}})
            };
            let doc = Document::parse(spec.to_string(), None, Limits::default()).unwrap();
            let pointer = if edition == "2.0" {
                "/definitions/Root"
            } else {
                "/components/schemas/Root"
            };
            let schema = doc.root().pointer(pointer).unwrap();
            let cancel = Cancellation::default();
            let limits = Limits::default();
            let mut work = FactWork::new(&limits, &cancel);
            let result = fact(
                &doc.0.graph,
                &SchemaSelection(vec![key(&schema)]),
                FactQuery::RequiredHint("p"),
                &mut work,
                &schema,
            );
            match case["expected_requested_hint"].as_str().unwrap() {
                "SchemaRequired" => assert!(
                    matches!(result.unwrap().0, Some(FactValue::RequiredHint)),
                    "{}",
                    case["id"]
                ),
                "Optional" => assert!(result.unwrap().0.is_none(), "{}", case["id"]),
                _ => {
                    let e = result.unwrap_err();
                    assert_eq!(e.code(), Code::InvalidDeclaration, "{}", case["id"]);
                    assert_eq!(
                        e.reason(),
                        Some(&DiagnosticReason::Schema(SchemaReason::InvalidKeyword))
                    );
                }
            }
        }
    }
    #[test]
    fn completed_required_membership_retains_only_positive_contributors() {
        let doc=Document::parse(br##"{"openapi":"3.1.2","paths":{},"components":{"schemas":{"R":{"$ref":"#/components/schemas/B","required":["p"]},"B":{"required":["q"]}}}}"##,None,Limits::default()).unwrap();
        let schema = doc.root().pointer("/components/schemas/R").unwrap();
        let cancel = Cancellation::default();
        let limits = Limits::default();
        let mut work = FactWork::new(&limits, &cancel);
        let (value, sites) = fact(
            &doc.0.graph,
            &SchemaSelection(vec![key(&schema)]),
            FactQuery::RequiredHint("p"),
            &mut work,
            &schema,
        )
        .unwrap();
        assert_eq!(value, Some(FactValue::RequiredHint));
        assert_eq!(sites.len(), 1);
        assert_eq!(
            doc.0.graph.value(sites[0]).location().pointer,
            "/components/schemas/R/required"
        );
    }
    #[test]
    fn escaped_successful_descriptors_and_form_do_not_retain_store() {
        let doc=Document::parse(br#"{"openapi":"3.1.2","servers":[{"url":"https://api.example"}],"paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{"application/x-www-form-urlencoded":{"schema":{"type":"object","properties":{"SECRET-NAME":{"type":"string"}}}}}}}}}}"#,None,Limits::default()).unwrap();
        let weak = std::sync::Arc::downgrade(&doc.0);
        let op = doc.operation_id("send").unwrap();
        let field = op
            .describe_form_field("application/x-www-form-urlencoded", "SECRET-NAME")
            .unwrap();
        let all = op.describe().unwrap();
        let form = [FormField::value("SECRET-NAME", "SECRET-VALUE", Limits::default()).unwrap()];
        let request = op.request().form_fields(form.clone()).prepare().unwrap();
        drop(request);
        drop(op);
        drop(doc);
        assert!(weak.upgrade().is_none());
        assert_eq!(field.name, "SECRET-NAME");
        assert!(field.schemas[0].value.raw().contains("string"));
        assert!(all.request_body.is_some());
        assert_eq!(form.len(), 1);
        assert!(!format!("{field:?} {form:?}").contains("SECRET"));
    }
    #[test]
    fn partial_descriptors_drop_store_and_cancelled_copy_publishes_no_form() {
        let doc=Document::parse(br#"{"openapi":"3.1.2","paths":{"/send":{"post":{"operationId":"send","requestBody":{"content":{"application/x-www-form-urlencoded":{"schema":{"properties":{"p":{"type":"string"}},"allOf":[{}]}}}}}}}}"#,None,Limits::default()).unwrap();
        let weak = std::sync::Arc::downgrade(&doc.0);
        let description = doc.operation_id("send").unwrap().describe().unwrap();
        drop(doc);
        assert!(weak.upgrade().is_none());
        assert!(matches!(
            description.request_body.unwrap().media[0].fields,
            BodyFields::Partial { .. }
        ));
        let cancel = Cancellation::default();
        let _guard = crate::schema::cancel_after_for_test(5);
        let bytes = vec![7_u8; 131072];
        assert_eq!(
            Document::parse(
                br#"{"openapi":"3.1.2","paths":{"/send":{"post":{"operationId":"send"}}}}"#,
                None,
                Limits::default()
            )
            .unwrap()
            .operation_id("send")
            .unwrap()
            .request()
            .cancellation(cancel)
            .form_fields([FormField::part("file", Part::bytes(bytes.as_slice()))])
            .prepare()
            .unwrap_err()
            .code(),
            Code::Cancelled
        );
    }
}
