//! Resolve only the representations of supplied members of a composed form.
use super::*;
use crate::form_description::{default_media, effective_coding, selected_items};
use crate::graph::{Graph, NodeKey, key};
use crate::schema::SchemaProfile;
use crate::schema_facts::{
    FactQuery, FactValue, SchemaType,
    composition::{self, Reading},
};

pub(crate) fn declares_property(
    graph: &Graph,
    media: &MediaDeclaration,
    name: &str,
    facts: &mut FactWork<'_>,
) -> Result<bool, Diagnostic> {
    let Reading::Nodes(nodes) = composition::read_branches(
        graph,
        &crate::form_description::root_selection(media),
        None,
        facts,
        false,
    )?
    else {
        unreachable!()
    };
    Ok(nodes.into_iter().any(|node| {
        graph
            .value(node)
            .get("properties")
            .is_some_and(|properties| properties.get(name).is_some())
    }))
}

/// A compiled pattern, and the work charged for each byte of a name it reads. The engine
/// takes linear time, so a lookaround or a backreference does not compile.
pub(crate) struct Pattern {
    regex: regex::Regex,
    per_byte: usize,
}

impl Pattern {
    /// Only compiling tells how large a pattern gets, so the size it may take grows until it
    /// fits or the form's work is spent. `None` when it is no pattern this engine evaluates.
    fn compile(
        pattern: &str,
        declaration: &Value,
        facts: &mut FactWork<'_>,
    ) -> Result<Option<Self>, Diagnostic> {
        // Translating takes quadratic time, and folding the case of a class walks all of it.
        let folds = pattern.split("(?").skip(1).any(|group| {
            let flags = group.split([':', ')']).next();
            flags.is_some_and(|flags| flags.contains('i'))
        });
        let price = pattern.len() / 2 + if folds { 1500 } else { 0 };
        let parsing = pattern.len().saturating_mul(price).saturating_add(1000);
        let mut size: usize = 1 << 12;
        loop {
            facts.charge(parsing.saturating_add(size / 128), declaration)?;
            let Ok(translated) = jsonschema_regex::to_rust_regex(pattern) else {
                return Ok(None);
            };
            match regex::RegexBuilder::new(&translated)
                .size_limit(size)
                .build()
            {
                Ok(regex) => {
                    return Ok(Some(Self {
                        regex,
                        per_byte: (size >> 13).max(1),
                    }));
                }
                Err(regex::Error::CompiledTooBig(_)) => size = size.saturating_mul(4),
                Err(_) => return Ok(None),
            }
        }
    }
}

struct Candidate {
    property: SchemaSelection,
    nodes: Vec<NodeKey>,
    branches: Vec<NodeKey>,
}

/// How a field is written: by a style, which reads no type, or under a media type.
#[derive(Clone, Copy)]
pub(crate) struct Writing<'a> {
    pub styled: bool,
    pub encoding: Option<&'a Value>,
}

fn edition32(graph: &Graph, source: &Value) -> bool {
    (graph.contexts.get(&key(source))).is_some_and(|ctx| ctx.edition == Edition::OpenApi32)
}

pub(crate) fn property(
    graph: &Graph,
    roots: &SchemaSelection,
    name: &str,
    facts: &mut FactWork<'_>,
    source: &Value,
    writing: Writing<'_>,
    input: Option<(&ReadyField<'_>, &[ReadyField<'_>])>,
) -> Result<SchemaSelection, Diagnostic> {
    use crate::schema::SchemaReason;
    let edition32 = edition32(graph, source);
    if !edition32 || input.is_some_and(|(field, _)| !field.named_properties) {
        return crate::form_description::selected_property(graph, roots, name, facts, source)
            .or_else(|error| {
                if error.reason() == Some(&DiagnosticReason::Schema(SchemaReason::Composition)) {
                    composed_property(graph, roots, name, facts, source, writing, input)
                } else {
                    Err(error)
                }
            });
    }
    let Reading::Nodes(nodes) = composition::read_branches(graph, roots, None, facts, false)?
    else {
        unreachable!()
    };
    let mut properties = Vec::new();
    for node in nodes {
        let schema = graph.value(node);
        let property = schema.get("properties").and_then(|p| p.get(name));
        let mut matched = false;
        if let Some(patterns) = schema.get("patternProperties") {
            for (pattern, declaration) in patterns
                .members()
                .ok_or_else(|| patterns.error(Code::InvalidDeclaration))?
            {
                let identity = key(&declaration);
                if !facts.form_patterns.contains_key(&identity) {
                    let compiled =
                        Pattern::compile(pattern, &declaration, facts)?.ok_or_else(|| {
                            let code = if jsonschema_regex::is_valid_ecma_regex(pattern) {
                                Code::UnsupportedSchema
                            } else {
                                Code::InvalidDeclaration
                            };
                            patterns
                                .error(code)
                                .reasoned(DiagnosticReason::Form(FormReason::PropertyPattern))
                        })?;
                    facts.form_patterns.insert(identity, compiled);
                }
                let per_byte = facts.form_patterns[&identity].per_byte;
                let reading = name.len().saturating_add(1).saturating_mul(per_byte);
                facts.charge(reading, &declaration)?;
                if facts.form_patterns[&identity].regex.is_match(name) {
                    matched = true;
                    if declaration.members().is_some_and(|m| m.len() > 0) {
                        properties.push(key(&declaration));
                    }
                }
            }
        }
        if let Some(property) = property {
            properties.push(key(&property));
        } else if !matched
            && let Some(extra) = schema.get("additionalProperties")
            && extra.members().is_some_and(|m| m.len() > 0)
        {
            properties.push(key(&extra));
        }
    }
    let selection = SchemaSelection(properties);
    // A style writes the value whatever its declared types are, as it does without a schema.
    if writing.styled {
        return Ok(selection);
    }
    types_in_common(graph, &selection, facts, source)?;
    Ok(selection)
}
/// Refuse a value whose schemas leave it no type, whatever media type is declared for it.
pub(super) fn types_in_common(
    graph: &Graph,
    selection: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
) -> Result<(), Diagnostic> {
    use crate::schema::SchemaReason;
    let types = crate::form_description::fact(graph, selection, FactQuery::Types, facts, source);
    match types {
        Ok(_) => Ok(()),
        Err(error) => Err(match error.reason() {
            Some(DiagnosticReason::Schema(
                SchemaReason::ConflictingFacts | SchemaReason::ProhibitingSchema,
            )) => error.reasoned(DiagnosticReason::Form(FormReason::TypeIntersection)),
            _ => error,
        }),
    }
}

fn composed_property(
    graph: &Graph,
    roots: &SchemaSelection,
    name: &str,
    facts: &mut FactWork<'_>,
    source: &Value,
    writing: Writing<'_>,
    input: Option<(&ReadyField<'_>, &[ReadyField<'_>])>,
) -> Result<SchemaSelection, Diagnostic> {
    // Most fields have at most one declaration across the entire schema. This
    // pass also keeps unrelated alternatives from multiplying the work.
    let Reading::Nodes(all) = composition::read(graph, roots, None, facts)? else {
        unreachable!()
    };
    let Some(FactValue::Selection(union)) =
        composition::local(graph, &all, FactQuery::Property(name), facts, source)?.0
    else {
        return Ok(SchemaSelection(Vec::new()));
    };
    if union.0.len() == 1 {
        return Ok(union);
    }
    let mut pending = vec![Vec::new()];
    let mut candidates = Vec::new();
    while let Some(choices) = pending.pop() {
        match composition::read(graph, roots, Some(&choices), facts)? {
            Reading::Choose(site) => {
                // Choices elsewhere in an allOf cannot distinguish this member
                // when they contribute no representation and every guard fits.
                let children = site.elements().expect("checked");
                facts.charge(children.len(), &site)?;
                let branches = SchemaSelection(children.map(|v| key(&v)).collect());
                let Reading::Nodes(local) = composition::read(graph, &branches, None, facts)?
                else {
                    unreachable!()
                };
                if composition::local(graph, &local, FactQuery::Property(name), facts, source)?
                    .0
                    .is_none()
                    && match input {
                        Some((_, fields)) => matches_body(graph, &local, fields, facts)?,
                        None => true,
                    }
                {
                    let mut next = choices;
                    next.push((key(&site), None));
                    pending.push(next);
                    continue;
                }
                for child in site.elements().expect("checked") {
                    facts.charge(choices.len() + 1, &child)?;
                    let mut next = choices.clone();
                    next.push((key(&site), Some(key(&child))));
                    pending.push(next);
                }
            }
            Reading::Nodes(nodes) => {
                let (value, _) =
                    composition::local(graph, &nodes, FactQuery::Property(name), facts, source)?;
                let property = match value {
                    Some(FactValue::Selection(s)) => s,
                    _ => SchemaSelection(Vec::new()),
                };
                let branches = if choices.is_empty() {
                    roots.0.clone()
                } else {
                    choices.into_iter().filter_map(|(_, n)| n).collect()
                };
                candidates.push(Candidate {
                    property,
                    nodes,
                    branches,
                });
            }
        }
    }
    let field = input.map(|(f, _)| f);
    let fixed_media = writing.encoding.and_then(|e| e.get("contentType"));
    // Under a style only the coding counts, unless a caller asks for the shapes that several
    // readings declare: those of one of them cannot stand for the others.
    let readings = candidates.iter().filter(|c| !c.property.0.is_empty());
    let coding_only =
        writing.styled && (readings.count() == 1 || field.is_some_and(|f| f.format.is_none()));
    let signature = |s: &SchemaSelection, facts: &mut FactWork<'_>| {
        let fixed = fixed_media.as_ref();
        wire(graph, s, facts, source, fixed, coding_only, field)
    };
    // An allOf can split a type and a format across two declarations. Merge
    // them first. If the type intersection is empty, compare the wire forms.
    let mut evidence = Vec::new();
    for (i, c) in candidates
        .iter_mut()
        .enumerate()
        .filter(|(_, c)| !c.property.0.is_empty())
    {
        let mut result = signature(&c.property, facts);
        if c.property.0.len() > 1
            && result.as_ref().is_err_and(|e| {
                e.reason()
                    == Some(&DiagnosticReason::Schema(
                        crate::schema::SchemaReason::ConflictingFacts,
                    ))
            })
        {
            let mut parts = Vec::new();
            for &n in &c.property.0 {
                parts.push((vec![n], signature(&SchemaSelection(vec![n]), facts)?));
            }
            if parts.iter().all(|(_, w)| *w == parts[0].1) {
                c.property.0.truncate(1);
                result = Ok(parts.swap_remove(0).1);
            } else {
                result = Err(conflict(graph, source, parts));
            }
        }
        if let Err(e) = &result
            && matches!(e.code(), Code::Cancelled | Code::Limit)
        {
            return Err(e.clone());
        }
        evidence.push((i, result));
    }
    let (first, wire) = &evidence[0];
    if wire.is_ok() && evidence.iter().all(|(_, w)| w == wire) {
        return Ok(candidates[*first].property.clone());
    }
    if evidence.len() > 1
        && let Some((_, fields)) = input
    {
        let mut declared = evidence.iter().peekable();
        let mut matching = Vec::new();
        for (i, candidate) in candidates.iter().enumerate() {
            let wire = declared.next_if(|(index, _)| *index == i);
            if matches_body(graph, &candidate.nodes, fields, facts)? {
                let wire = wire.map_or_else(
                    || signature(&candidate.property, facts),
                    |(_, wire)| wire.clone(),
                );
                if let Err(error) = &wire
                    && matches!(error.code(), Code::Cancelled | Code::Limit)
                {
                    return Err(error.clone());
                }
                matching.push((i, wire));
            }
        }
        if let Some((first, wire)) = matching.first() {
            if matching.iter().all(|(_, other)| other == wire) {
                return wire
                    .as_ref()
                    .map(|_| candidates[*first].property.clone())
                    .map_err(Diagnostic::clone);
            }
            evidence = matching;
        }
    }
    let mut branches = Vec::new();
    for (i, wire) in evidence {
        branches.push((std::mem::take(&mut candidates[i].branches), wire?));
    }
    Err(conflict(graph, source, branches))
}

#[derive(Clone, PartialEq, Eq)]
struct Wire {
    media: Vec<String>,
    coding: Option<String>,
}
fn conflict(graph: &Graph, source: &Value, alternatives: Vec<(Vec<NodeKey>, Wire)>) -> Diagnostic {
    let branches = alternatives
        .into_iter()
        .map(|(nodes, wire)| {
            let mut description = wire.media.join(", ");
            if let Some(coding) = wire.coding {
                description.push_str(&format!(" with content encoding {coding}"));
            }
            FormBranch {
                sources: nodes
                    .into_iter()
                    .map(|n| graph.value(n).diagnostic_position())
                    .collect(),
                representation: description,
            }
        })
        .collect();
    source
        .error(Code::AmbiguousSelection)
        .reasoned(DiagnosticReason::FormBranchConflict { branches })
}
fn wire(
    graph: &Graph,
    s: &SchemaSelection,
    facts: &mut FactWork<'_>,
    source: &Value,
    fixed: Option<&Value>,
    coding_only: bool,
    field: Option<&ReadyField<'_>>,
) -> Result<Wire, Diagnostic> {
    let edition32 = edition32(graph, source);
    let field = field.map(|f| &f.content);
    let values = match field {
        Some(ReadyValue::One(part)) => match &part.payload {
            Payload::Value(value) => value.elements(),
            // Nested content is given for one part, whose own schema this is.
            Payload::Bytes(_) | Payload::Parts(_) | Payload::Fields(_) | Payload::Items(_) => None,
        },
        _ => None,
    };
    let array = values.is_some() || matches!(field, Some(ReadyValue::Many(_)));
    let items;
    let s = if array {
        items = selected_items(graph, s, facts, source, edition32)?;
        &items
    } else {
        s
    };
    if values.as_ref().is_some_and(|values| values.len() == 0)
        || matches!(field, Some(ReadyValue::Many(parts)) if parts.is_empty())
    {
        return Ok(Wire {
            media: Vec::new(),
            coding: None,
        });
    }
    let coding = effective_coding(graph, s, facts, source, edition32)?.0;
    if coding_only {
        let media = Vec::new();
        return Ok(Wire { media, coding });
    }
    let declared = match fixed {
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| v.error(Code::InvalidDeclaration))?,
        ),
        None => default_media(graph, s, facts, source)?.0,
    };
    let mut media = Vec::new();
    let mut record = |fallback: &str| -> Result<(), Diagnostic> {
        let text = declared.unwrap_or(fallback);
        facts.charge(text.len() + 1, source)?;
        if media.last().is_none_or(|prev| prev != text) {
            media.push(text.to_owned());
        }
        Ok(())
    };
    match field {
        None => record("media determined by the supplied value")?,
        Some(ReadyValue::One(p)) => {
            if let Some(values) = values {
                for item in values {
                    record(value_media(item.kind()).unwrap_or("no part"))?;
                }
            } else {
                record(p.payload.default_media().unwrap_or("no part"))?;
            }
        }
        Some(ReadyValue::Many(parts)) => {
            for part in parts {
                record(part.payload.default_media().unwrap_or("no part"))?;
            }
        }
    }
    Ok(Wire { media, coding })
}

fn matches_body(
    graph: &Graph,
    nodes: &[NodeKey],
    fields: &[ReadyField<'_>],
    facts: &mut FactWork<'_>,
) -> Result<bool, Diagnostic> {
    for &node in nodes {
        let schema = graph.value(node);
        if schema.as_bool() == Some(false) {
            return Ok(false);
        }
        if let (Some(FactValue::Types(types)), _) =
            composition::local(graph, &[node], FactQuery::Types, facts, &schema)?
            && !types.contains(&SchemaType::Object)
        {
            return Ok(false);
        }
        if let Some(required) = schema.get("required") {
            for name in required
                .elements()
                .ok_or_else(|| required.error(Code::InvalidDeclaration))?
            {
                let name = name
                    .as_str()
                    .ok_or_else(|| name.error(Code::InvalidDeclaration))?;
                facts.charge(fields.len() + 1, &schema)?;
                if !fields.iter().any(|f| f.name == name)
                    && !(*graph.schemas.scope(node).expect("checked").profile
                        == SchemaProfile::OpenApi30
                        && read_only(graph, nodes, name, facts)?)
                {
                    return Ok(false);
                }
            }
        }
        let properties = schema.get("properties");
        for field in fields {
            facts.charge(field.name.len() + 1, &schema)?;
            let Some(member) = properties.as_ref().and_then(|p| p.get(&field.name)) else {
                if schema.get("additionalProperties").and_then(|a| a.as_bool()) == Some(false) {
                    return Ok(false);
                }
                continue;
            };
            let matches = match &field.content {
                ReadyValue::One(part) => matches_part(graph, &member, &part.payload, facts)?,
                ReadyValue::Many(parts) => {
                    let items = member_items(graph, &member, ValueKind::Array, None, facts)?;
                    match items {
                        None => false,
                        Some(items) => {
                            for item in items {
                                for part in parts {
                                    if !matches_part(graph, &item, &part.payload, facts)? {
                                        return Ok(false);
                                    }
                                }
                            }
                            true
                        }
                    }
                }
            };
            if !matches {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
// In OpenAPI 3.0 a required read-only property applies only to responses.
fn read_only(
    graph: &Graph,
    nodes: &[NodeKey],
    name: &str,
    facts: &mut FactWork<'_>,
) -> Result<bool, Diagnostic> {
    let mut properties = Vec::new();
    for &node in nodes {
        let schema = graph.value(node);
        facts.charge(name.len() + 1, &schema)?;
        if let Some(property) = schema.get("properties").and_then(|p| p.get(name)) {
            properties.push(key(&property));
        }
    }
    let Reading::Nodes(declarations) =
        composition::read(graph, &SchemaSelection(properties), None, facts)?
    else {
        unreachable!()
    };
    Ok(declarations
        .into_iter()
        .any(|node| graph.value(node).get("readOnly").and_then(|v| v.as_bool()) == Some(true)))
}

fn matches_part(
    graph: &Graph,
    schema: &Value,
    payload: &Payload<'_>,
    facts: &mut FactWork<'_>,
) -> Result<bool, Diagnostic> {
    match payload {
        Payload::Bytes(_) => {
            // Supplied bytes already hold wire content and have no JSON type.
            let Reading::Nodes(sites) =
                composition::read(graph, &SchemaSelection(vec![key(schema)]), Some(&[]), facts)?
            else {
                return Ok(true);
            };
            Ok(sites
                .into_iter()
                .all(|site| graph.value(site).as_bool() != Some(false)))
        }
        Payload::Parts(_) | Payload::Items(_) => {
            Ok(member_items(graph, schema, ValueKind::Array, None, facts)?.is_some())
        }
        Payload::Fields(_) => {
            Ok(member_items(graph, schema, ValueKind::Object, None, facts)?.is_some())
        }
        Payload::Value(v) => {
            let mut pending = vec![(schema.clone(), v.clone())];
            while let Some((schema, v)) = pending.pop() {
                let Some(items) = member_items(graph, &schema, v.kind(), Some(&v), facts)? else {
                    return Ok(false);
                };
                for item in items {
                    if let Some(values) = v.elements() {
                        facts.charge(values.len(), &schema)?;
                        pending.extend(values.map(|v| (item.clone(), v)));
                    }
                }
            }
            Ok(true)
        }
    }
}
// None rules the member out. Otherwise return any homogeneous item constraints.
fn member_items(
    graph: &Graph,
    member: &Value,
    kind: ValueKind,
    value: Option<&Value>,
    facts: &mut FactWork<'_>,
) -> Result<Option<Vec<Value>>, Diagnostic> {
    let Reading::Nodes(sites) =
        composition::read(graph, &SchemaSelection(vec![key(member)]), Some(&[]), facts)?
    else {
        return Ok(Some(Vec::new()));
    };
    let mut items = Vec::new();
    for site in sites {
        let schema = graph.value(site);
        if schema.as_bool() == Some(false) {
            return Ok(None);
        }
        let (types, _) = composition::local(graph, &[site], FactQuery::Types, facts, member)?;
        if let Some(v) = value
            && kind == ValueKind::Number
        {
            facts.charge(v.raw().len(), member)?;
        }
        if let Some(FactValue::Types(types)) = types
            && !types.iter().any(|t| match t {
                SchemaType::Null => kind == ValueKind::Null,
                SchemaType::String => kind == ValueKind::String,
                SchemaType::Object => kind == ValueKind::Object,
                SchemaType::Array => kind == ValueKind::Array,
                SchemaType::Boolean => kind == ValueKind::Boolean,
                SchemaType::Number => kind == ValueKind::Number,
                SchemaType::Integer => {
                    kind == ValueKind::Number && value.is_none_or(|v| integer(v.raw()))
                }
            })
        {
            return Ok(None);
        }
        if let Some(v) = value {
            if graph.schemas.scope(site).expect("checked").profile.modern()
                && let Some(c) = schema.get("const")
                && !may_equal(v, &c, facts)?
            {
                return Ok(None);
            }
            if let Some(enumeration) = schema.get("enum") {
                let mut found = false;
                for item in enumeration
                    .elements()
                    .ok_or_else(|| enumeration.error(Code::InvalidDeclaration))?
                {
                    found |= may_equal(v, &item, facts)?;
                }
                if !found {
                    return Ok(None);
                }
            }
        }
        if kind == ValueKind::Array
            && let Some(item) = schema.get("items")
            && schema.get("prefixItems").is_none()
        {
            items.push(item);
        }
    }
    Ok(Some(items))
}
fn integer(number: &str) -> bool {
    let (coefficient, exponent) = number.split_once(['e', 'E']).unwrap_or((number, "0"));
    let fraction = coefficient.split_once('.').map_or(0, |(_, f)| f.len());
    let zeros = coefficient
        .bytes()
        .rev()
        .filter(|b| *b != b'.')
        .take_while(|b| *b == b'0')
        .count();
    coefficient.bytes().all(|b| matches!(b, b'-' | b'0' | b'.'))
        || exponent.parse::<i64>().map_or_else(
            |_| !exponent.starts_with('-'),
            |e| e >= fraction as i64 - zeros as i64,
        )
}
fn may_equal(v: &Value, c: &Value, facts: &mut FactWork<'_>) -> Result<bool, Diagnostic> {
    facts.charge(v.raw().len().min(c.raw().len()) + 1, c)?;
    Ok(v.kind() == c.kind()
        && match v.kind() {
            ValueKind::String => v.as_str() == c.as_str(),
            ValueKind::Boolean => v.as_bool() == c.as_bool(),
            ValueKind::Number
                if !v.raw().contains(['.', 'e', 'E']) && !c.raw().contains(['.', 'e', 'E']) =>
            {
                v.raw().trim_start_matches('-') == "0" && c.raw().trim_start_matches('-') == "0"
                    || v.raw() == c.raw()
            }
            // Other equivalent JSON spellings cannot rule this branch out.
            _ => true,
        })
}
