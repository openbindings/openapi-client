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

/// Whether the declared shapes of a style-serialized field need a caller choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ArrayFormatNeed {
    /// The style defines all declared shapes, or no choice applies here.
    None,
    /// Member or item shapes are unspecified.
    Optional,
    /// At least one declared shape needs a choice.
    Required,
}

/// The conventions that can carry the declared shapes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArrayFormats {
    /// Whether a caller must select a convention.
    pub need: ArrayFormatNeed,
    /// Supported conventions in brackets, indices, repeat, comma order.
    pub formats: &'static [ArrayFormat],
}
const ALL: &[ArrayFormat] = &[
    ArrayFormat::Brackets,
    ArrayFormat::Indices,
    ArrayFormat::Repeat,
    ArrayFormat::Comma,
];
pub(crate) const NONE: ArrayFormats = ArrayFormats {
    need: ArrayFormatNeed::None,
    formats: &[],
};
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
pub(crate) fn members(value: &Value) -> Vec<(&str, Value)> {
    let mut entries: Vec<_> = value.members().unwrap().collect();
    entries.sort_unstable_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    entries
}

pub(crate) fn walk(
    v: &Value,
    name: &str,
    cfg: Config,
    source: &Value,
    format: Option<ArrayFormat>,
    limit: usize,
    mut emit: impl FnMut(Event<'_>) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    if matches!(cfg.style, Style::PipeDelimited | Style::SpaceDelimited) && !collection(v) {
        return Err(invalid(v));
    }
    if cfg.style == Style::DeepObject && name.contains(['[', ']']) {
        return Err(source
            .error(Code::UnsupportedParameter)
            .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
    }
    let needs = v.kind() == ValueKind::Array && cfg.style == Style::DeepObject
        || v.elements()
            .is_some_and(|mut items| items.any(|v| collection(&v)))
        || v.members()
            .is_some_and(|mut members| members.any(|(_, v)| collection(&v)))
        || matches!(cfg.style, Style::PipeDelimited | Style::SpaceDelimited) && cfg.explode;
    if !needs {
        if format.is_some() {
            return Err(source.error(Code::InvalidSelection));
        }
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
                if key.contains(['[', ']']) {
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
                let members = members(&value);
                if members.is_empty() {
                    return Err(invalid(&value));
                }
                for (key, child) in members.into_iter().rev() {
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
                        let data = style::bytes(&child)?;
                        if cfg.reserved && data.contains(&b',') {
                            return Err(child
                                .error(Code::UnsupportedValue)
                                .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                        }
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
    limits: &crate::Limits,
    cancel: &crate::Cancellation,
) -> Result<ArrayFormats, Diagnostic> {
    use crate::{
        graph::key,
        schema_facts::{FactQuery, FactValue, FactWork, SchemaSelection, SchemaType, composition},
    };
    use std::collections::{BTreeMap, HashSet};
    let mut work = FactWork::new(limits, cancel);
    let mut visited = HashSet::new();
    let mut pending = vec![(roots.0.clone(), 0u8, false, false)];
    let mut need = ArrayFormatNeed::None;
    let mut indexed = false;
    let mut impossible = false;
    while let Some((mut nodes, depth, item, single)) = pending.pop() {
        nodes.sort_unstable();
        nodes.dedup();
        if !visited.insert((nodes.clone(), depth, item, single)) {
            continue;
        }
        let Some(&first) = nodes.first() else {
            need = need.max(ArrayFormatNeed::Optional);
            continue;
        };
        let source = graph.value(first);
        composition::each(
            graph,
            &SchemaSelection(nodes),
            &mut work,
            |reading, work| {
                if reading
                    .iter()
                    .any(|&node| graph.value(node).as_bool() == Some(false))
                {
                    return Ok(());
                }
                let (types, _) =
                    composition::local(graph, reading, FactQuery::Types, work, &source)?;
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
                    need = need.max(ArrayFormatNeed::Optional);
                }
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
                        need = ArrayFormatNeed::Required;
                    }
                    if props.is_empty() && extra.is_empty() && !closed {
                        need = need.max(ArrayFormatNeed::Optional);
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
                    } else {
                        if depth > 0
                            || !items.is_empty()
                                && (cfg.style == Style::DeepObject
                                    || cfg.explode
                                        && matches!(
                                            cfg.style,
                                            Style::PipeDelimited | Style::SpaceDelimited
                                        ))
                        {
                            need = ArrayFormatNeed::Required;
                        }
                        pending.push((items, child_depth, true, single));
                    }
                }
                Ok(())
            },
        )?;
        if impossible {
            return Ok(NONE);
        }
    }
    Ok(ArrayFormats {
        need,
        formats: if need == ArrayFormatNeed::None {
            &[]
        } else if indexed {
            &ALL[..2]
        } else {
            ALL
        },
    })
}
