//! Caller choices for query and form values outside OpenAPI's style tables.
use crate::{
    Diagnostic,
    diagnostics::{Code, DiagnosticReason},
    exact::{Value, ValueKind},
    style::{self, Atom, Config, Event, Name, Style},
};

/// Array naming conventions accepted by query parameters and styled form fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrayFormat {
    /// Append empty brackets for scalar items and indices for nested items.
    Brackets,
    /// Append a zero-based index to every item.
    Indices,
    /// Repeat the unmodified name for scalar items.
    Repeat,
    /// Join scalar items in one pair separated by commas.
    Comma,
}

/// The conventions that can carry the declared shapes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArrayFormats {
    /// Whether a declared shape needs a caller choice. Otherwise only a value whose
    /// shape the declaration leaves open can need one.
    pub required: bool,
    /// At least one resolved root declares a collection.
    pub collection: bool,
    /// At least one root explicitly admits a scalar type.
    pub scalar: bool,
    /// A styled array item cannot produce exactly one pair with the field name.
    pub item_unrepresentable: bool,
    config: Config,
    /// Supported conventions in brackets, indices, repeat, comma order. Empty when the
    /// style defines every declared shape or no choice applies.
    pub formats: &'static [ArrayFormat],
}
impl ArrayFormats {
    /// Visit the logical pairs of a sample value with the inspected style.
    /// Names and values are emitted before percent encoding.
    pub fn visit_pairs(
        &self,
        name: &str,
        value: &Value,
        format: ArrayFormat,
        limit: usize,
        mut visit: impl FnMut(PairEvent<'_>) -> Result<(), Diagnostic>,
    ) -> Result<(), Diagnostic> {
        if !self.formats.contains(&format) {
            return Err(invalid(value));
        }
        visit_pairs(
            value,
            name,
            self.config,
            value,
            Some(format),
            limit,
            &mut visit,
        )
    }
}

/// A logical name/value pair, before a query or form applies transport encoding.
pub enum PairEvent<'a> {
    /// Start a pair, optionally with a bracketed member name.
    Start(&'a str, Option<&'a str>),
    /// A value or member name. Member names are always percent encoded in queries.
    Text(&'a str, bool),
    /// A style delimiter separating two values.
    Delimiter(&'a str),
    /// Complete the pair.
    End,
}

/// Serialize a named Encoding Object's style branch using the form request writer.
pub fn visit_form_pairs(
    name: &str,
    value: &Value,
    encoding: &Value,
    multipart: bool,
    format: Option<ArrayFormat>,
    limit: usize,
    mut visit: impl FnMut(PairEvent<'_>) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    let cfg = crate::form::style(
        Some(encoding),
        crate::inspect::Edition::OpenApi31,
        multipart,
    )?
    .ok_or_else(|| encoding.error(Code::InvalidDeclaration))?;
    if format.is_none()
        && needs_format(value, cfg)
        && let Err(error) = style::walk(value, name, cfg, encoding, &mut |_| Ok(()))
        && matches!(
            error.reason(),
            Some(DiagnosticReason::AmbiguousStyleDelimiter)
        )
    {
        return Err(error);
    }
    visit_pairs(value, name, cfg, encoding, format, limit, &mut visit)
}

fn visit_pairs(
    value: &Value,
    name: &str,
    cfg: Config,
    source: &Value,
    format: Option<ArrayFormat>,
    limit: usize,
    visit: &mut dyn FnMut(PairEvent<'_>) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    walk(
        value,
        name,
        cfg,
        source,
        format,
        limit,
        &mut |event| match event {
            Event::Atom(Atom::Scalar(v))
                if cfg.reserved
                    && !cfg.explode
                    && cfg.style == Style::Form
                    && collection(value)
                    && style::bytes(v)?.contains(&b',') =>
            {
                Err(v
                    .error(Code::UnsupportedValue)
                    .reasoned(DiagnosticReason::AmbiguousStyleDelimiter))
            }
            Event::Check => Ok(()),
            Event::Begin(Name::Plain(name)) => visit(PairEvent::Start(name, None)),
            Event::Begin(Name::Deep(name, key)) => visit(PairEvent::Start(name, Some(key))),
            Event::Atom(Atom::Scalar(v)) => {
                visit(PairEvent::Text(v.as_str().unwrap_or_else(|| v.raw()), true))
            }
            Event::Atom(Atom::Json(v)) => visit(PairEvent::Text(v.raw(), true)),
            Event::Atom(Atom::Key(k)) => visit(PairEvent::Text(k, false)),
            Event::Atom(Atom::Separator(s) | Atom::Delimiter(s)) => visit(PairEvent::Delimiter(
                std::str::from_utf8(s).expect("ASCII style delimiter"),
            )),
            Event::End => visit(PairEvent::End),
        },
    )
}
const ALL: &[ArrayFormat] = &[
    ArrayFormat::Brackets,
    ArrayFormat::Indices,
    ArrayFormat::Repeat,
    ArrayFormat::Comma,
];
pub(crate) const NONE: ArrayFormats = ArrayFormats {
    collection: false,
    scalar: false,
    item_unrepresentable: false,
    config: Config {
        style: Style::Form,
        explode: true,
        reserved: false,
        multipart: false,
        only_objects: false,
    },
    required: false,
    formats: &[],
};
/// An inspection hint. An unreadable declaration leaves the choice open, so the defect
/// stays with its own field and preparation reports it when that field is used.
pub(crate) fn hint(result: Result<ArrayFormats, Diagnostic>) -> Result<ArrayFormats, Diagnostic> {
    match result {
        Err(error) if error.code() != Code::Cancelled => Ok(ArrayFormats {
            required: false,
            formats: ALL,
            ..NONE
        }),
        other => other,
    }
}
fn collection(v: &Value) -> bool {
    matches!(v.kind(), ValueKind::Object | ValueKind::Array)
}
fn missing(name: &str, v: &Value) -> Diagnostic {
    v.error(Code::UnsupportedValue)
        .reasoned(DiagnosticReason::ArrayFormatRequired {
            field: name.to_owned(),
        })
}
fn invalid(v: &Value) -> Diagnostic {
    v.error(Code::UnsupportedValue)
        .reasoned(DiagnosticReason::UnsupportedStyleValue)
}
/// An array's items without its nulls, which expansion leaves out.
pub(crate) fn items(value: &Value) -> impl Iterator<Item = Value> {
    let items = value.elements().unwrap();
    items.filter(|v| v.kind() != ValueKind::Null)
}
/// An object's members in name order, without its nulls unless the style writes them.
pub(crate) fn members(value: &Value, nulls: bool) -> Vec<(&str, Value)> {
    let mut entries: Vec<_> = value.members().unwrap().collect();
    entries.retain(|(_, v)| nulls || v.kind() != ValueKind::Null);
    entries.sort_unstable_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    entries
}

pub(crate) fn keeps_nulls(cfg: Config) -> bool {
    cfg.style == Style::DeepObject
        || matches!(cfg.style, Style::PipeDelimited | Style::SpaceDelimited) && cfg.explode
}

pub(crate) fn undefined(value: &Value, cfg: Config) -> bool {
    let omitted = |child: &Value| !keeps_nulls(cfg) && child.kind() == ValueKind::Null;
    match value.kind() {
        ValueKind::Null => true,
        ValueKind::Array => value
            .elements()
            .is_some_and(|mut items| items.all(|v| omitted(&v))),
        ValueKind::Object => value
            .members()
            .is_some_and(|mut members| members.all(|(_, v)| omitted(&v))),
        _ => false,
    }
}

pub(crate) fn needs_format(v: &Value, cfg: Config) -> bool {
    v.kind() == ValueKind::Array && cfg.style == Style::DeepObject
        || v.elements()
            .is_some_and(|mut items| items.any(|v| collection(&v)))
        || v.members()
            .is_some_and(|mut members| members.any(|(_, v)| collection(&v)))
        || matches!(cfg.style, Style::PipeDelimited | Style::SpaceDelimited) && cfg.explode
}
pub(crate) fn walk(
    v: &Value,
    name: &str,
    cfg: Config,
    source: &Value,
    format: Option<ArrayFormat>,
    limit: usize,
    emit: &mut style::Emit<'_>,
) -> Result<(), Diagnostic> {
    if undefined(v, cfg) {
        return Ok(());
    }
    if matches!(cfg.style, Style::PipeDelimited | Style::SpaceDelimited) && !collection(v)
        || cfg.only_objects && v.kind() != ValueKind::Object
    {
        return Err(invalid(v));
    }
    if cfg.style == Style::DeepObject && name.contains(['[', ']']) {
        return Err(source
            .error(Code::UnsupportedParameter)
            .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
    }
    if !needs_format(v, cfg) {
        return style::walk(v, name, cfg, source, emit);
    }
    let format = format.ok_or_else(|| {
        let nested = v
            .members()
            .and_then(|mut m| m.find(|(_, child)| collection(child)).map(|(_, v)| v));
        missing(name, nested.as_ref().unwrap_or(v))
    })?;
    // A frame holds its parent name length. Reuse one name buffer throughout the
    // walk, including for inputs deeper than the machine stack.
    enum Step {
        Visit(Value),
        Member(usize, std::sync::Arc<str>, Value, bool),
        Item(usize, usize, Value),
    }
    let exploded = cfg.style == Style::Form && cfg.explode && v.kind() == ValueKind::Object;
    let mut path = if exploded {
        String::new()
    } else {
        name.to_owned()
    };
    let mut pending = vec![Step::Visit(v.clone())];
    while let Some(step) = pending.pop() {
        emit(Event::Check)?;
        let root = matches!(&step, Step::Visit(_));
        let value = match step {
            Step::Visit(value) => value,
            Step::Member(parent, key, value, root) => {
                if !root && key.contains(['[', ']']) {
                    return Err(value
                        .error(Code::UnsupportedValue)
                        .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                }
                let length =
                    parent
                        .saturating_add(key.len())
                        .saturating_add(if root { 0 } else { 2 });
                if length > limit {
                    return Err(Diagnostic::limited(
                        crate::diagnostics::LimitKind::InputBytes,
                        limit,
                        length,
                    ));
                }
                path.truncate(parent);
                if root {
                    path.push_str(&key);
                } else {
                    path.push('[');
                    path.push_str(&key);
                    path.push(']');
                }
                value
            }
            Step::Item(parent, index, value) => {
                path.truncate(parent);
                match format {
                    ArrayFormat::Repeat if collection(&value) => return Err(invalid(&value)),
                    ArrayFormat::Repeat => (),
                    ArrayFormat::Brackets if !collection(&value) => path.push_str("[]"),
                    _ => {
                        use std::fmt::Write;
                        write!(path, "[{index}]").unwrap();
                    }
                }
                if path.len() > limit {
                    return Err(Diagnostic::limited(
                        crate::diagnostics::LimitKind::InputBytes,
                        limit,
                        path.len(),
                    ));
                }
                value
            }
        };
        match value.kind() {
            ValueKind::Object => {
                let members = members(&value, true);
                if members.is_empty() {
                    return Err(invalid(&value));
                }
                for (key, child) in members.into_iter().rev() {
                    if exploded && root && child.kind() == ValueKind::Null {
                        continue;
                    }
                    pending.push(Step::Member(
                        path.len(),
                        value.member_name_owner(key).unwrap(),
                        child,
                        exploded && root,
                    ));
                }
            }
            ValueKind::Array => {
                let len = value.elements().unwrap().len();
                if len == 0 {
                    return Err(invalid(&value));
                }
                if format == ArrayFormat::Comma {
                    emit(Event::Begin(Name::Plain(&path)))?;
                    for (i, child) in value.elements().unwrap().enumerate() {
                        if cfg.multipart && style::bytes(&child)?.contains(&b',') {
                            return Err(child
                                .error(Code::UnsupportedValue)
                                .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                        }
                        style::bytes(&child)?;
                        if i != 0 {
                            emit(Event::Atom(Atom::Delimiter(b",")))?;
                        }
                        emit(Event::Atom(Atom::Scalar(&child)))?;
                    }
                    emit(Event::End)?;
                } else {
                    for index in (0..len).rev() {
                        pending.push(Step::Item(path.len(), index, value.at(index).unwrap()));
                    }
                }
            }
            _ => {
                style::bytes(&value)?;
                emit(Event::Begin(Name::Plain(&path)))?;
                emit(Event::Atom(Atom::Scalar(&value)))?;
                emit(Event::End)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn inspect(
    graph: &crate::graph::Graph,
    roots: &crate::schema_facts::SchemaSelection,
    cfg: Config,
    per_item: bool,
    work: &mut crate::schema_facts::FactWork<'_>,
) -> Result<ArrayFormats, Diagnostic> {
    use crate::{
        graph::key,
        schema_facts::{FactQuery, FactValue, SchemaSelection, SchemaType, composition},
    };
    use std::collections::{BTreeMap, HashSet};
    let mut visited = HashSet::new();
    let mut pending = vec![(roots.0.clone(), 0u8, false, false)];
    let mut open = false;
    let mut required = false;
    let mut indexed = false;
    let mut impossible = false;
    let mut collection = false;
    let mut scalar = false;
    while let Some((mut nodes, depth, item, single)) = pending.pop() {
        nodes.sort_unstable();
        nodes.dedup();
        if !visited.insert((nodes.clone(), depth, item, single)) {
            continue;
        }
        let Some(&first) = nodes.first() else {
            open = true;
            continue;
        };
        let source = graph.value(first);
        let reading = composition::each(graph, &SchemaSelection(nodes), work, |reading, work| {
            if reading
                .iter()
                .any(|&node| graph.value(node).as_bool() == Some(false))
            {
                return Ok(());
            }
            let (types, _) = composition::local(graph, reading, FactQuery::Types, work, &source)?;
            let accepts = |ty| matches!(&types,Some(FactValue::Types(ts)) if ts.contains(&ty));
            let mut props = BTreeMap::<String, Vec<_>>::new();
            let mut extra = Vec::new();
            let mut items = Vec::new();
            let mut closed = false;
            let mut declares_object = false;
            for &node in reading {
                let schema = graph.value(node);
                if let Some(v) = schema.get("properties") {
                    declares_object = true;
                    for (name, child) in v
                        .members()
                        .ok_or_else(|| v.error(Code::InvalidDeclaration))?
                    {
                        work.charge(name.len() + 1, &v)?;
                        props.entry(name.to_owned()).or_default().push(key(&child));
                    }
                }
                if let Some(v) = schema.get("additionalProperties") {
                    declares_object = true;
                    if v.as_bool() == Some(false) {
                        closed = true;
                    } else {
                        extra.push(key(&v));
                    }
                }
                if let Some(v) = schema.get("items") {
                    items.push(key(&v));
                }
            }
            let object = accepts(SchemaType::Object) || types.is_none() && declares_object;
            let array = accepts(SchemaType::Array) || types.is_none() && !items.is_empty();
            if types.is_none() && !object && !array {
                open = true;
            }
            scalar |= depth == 0
                && [
                    SchemaType::Number,
                    SchemaType::Integer,
                    SchemaType::Boolean,
                    SchemaType::String,
                ]
                .into_iter()
                .any(accepts);
            collection |= depth == 0 && (array || object);
            if item && (array || object) {
                indexed = true;
            }
            if single && (array || object) && (cfg.style == Style::DeepObject || cfg.explode) {
                impossible = true;
                return Ok(());
            }
            let child_depth = (depth + 1).min(2);
            if object {
                if depth > 0 {
                    required = true;
                }
                if props.is_empty() && extra.is_empty() && !closed {
                    open = true;
                }
                pending.extend(
                    props
                        .into_values()
                        .map(|children| (children, child_depth, false, single)),
                );
                if !extra.is_empty() {
                    pending.push((extra, child_depth, false, single));
                }
            }
            if array {
                if depth == 0 && per_item {
                    pending.push((items, 0, false, true));
                } else if depth > 0 || !cfg.only_objects {
                    if depth > 0
                        || !items.is_empty()
                            && (cfg.style == Style::DeepObject
                                || cfg.explode
                                    && matches!(
                                        cfg.style,
                                        Style::PipeDelimited | Style::SpaceDelimited
                                    ))
                    {
                        required = true;
                    }
                    pending.push((items, child_depth, true, single));
                }
            }
            Ok(())
        });
        match reading {
            Err(error)
                if matches!(
                    error.code(),
                    Code::InvalidDeclaration
                        | Code::UnsupportedSchema
                        | Code::WrongReferenceKind
                        | Code::ResourceUnavailable
                ) =>
            {
                open = true;
            }
            other => other?,
        }
        if impossible {
            return Ok(ArrayFormats {
                item_unrepresentable: true,
                collection,
                scalar,
                config: cfg,
                ..NONE
            });
        }
    }
    Ok(ArrayFormats {
        collection,
        scalar,
        item_unrepresentable: false,
        config: cfg,
        required,
        formats: if !required && !open {
            &[]
        } else if indexed {
            &ALL[..2]
        } else {
            ALL
        },
    })
}
