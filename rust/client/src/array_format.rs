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
    let mut path = name.to_owned();
    let exploded = cfg.style == Style::Form && cfg.explode && v.kind() == ValueKind::Object;
    // Keep one mutable name along the active branch, bounded before growth.
    struct Walk<'a, F> {
        format: ArrayFormat,
        limit: usize,
        reserved: bool,
        emit: &'a mut F,
    }
    impl<F: FnMut(Event<'_>) -> Result<(), Diagnostic>> Walk<'_, F> {
        fn at(
            &mut self,
            v: &Value,
            path: &mut String,
            exploded: bool,
            depth: usize,
        ) -> Result<(), Diagnostic> {
            (self.emit)(Event::Check)?;
            if depth > 256 {
                return Err(Diagnostic::limited(
                    crate::diagnostics::LimitKind::Depth,
                    256,
                    depth,
                ));
            }
            let start = path.len();
            match v.kind() {
                ValueKind::Object => {
                    if v.members().unwrap().len() == 0 {
                        return Err(invalid(v));
                    }
                    for (key, val) in members(v) {
                        if key.contains(['[', ']']) {
                            return Err(val
                                .error(Code::UnsupportedValue)
                                .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                        }
                        let size = start.saturating_add(key.len() + 2);
                        if size > self.limit {
                            return Err(Diagnostic::limited(
                                crate::diagnostics::LimitKind::InputBytes,
                                self.limit,
                                size,
                            ));
                        }
                        if exploded {
                            path.push_str(key);
                        } else {
                            path.push('[');
                            path.push_str(key);
                            path.push(']');
                        }
                        self.at(&val, path, false, depth + 1)?;
                        path.truncate(start);
                    }
                }
                ValueKind::Array => {
                    let values = v.elements().unwrap();
                    if values.len() == 0 {
                        return Err(invalid(v));
                    }
                    if self.format == ArrayFormat::Comma {
                        (self.emit)(Event::Begin(Name::Plain(path)))?;
                        for (i, val) in values.enumerate() {
                            let b = style::bytes(&val)?;
                            if self.reserved && b.contains(&b',') {
                                return Err(val
                                    .error(Code::UnsupportedValue)
                                    .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                            }
                            if i > 0 {
                                (self.emit)(Event::Atom(Atom::Delimiter(b",")))?;
                            }
                            (self.emit)(Event::Atom(Atom::Scalar(&val)))?;
                        }
                        return (self.emit)(Event::End);
                    }
                    for (i, val) in values.enumerate() {
                        match self.format {
                            ArrayFormat::Repeat if collection(&val) => return Err(invalid(&val)),
                            ArrayFormat::Repeat => {}
                            ArrayFormat::Brackets if !collection(&val) => path.push_str("[]"),
                            _ => {
                                use std::fmt::Write;
                                write!(path, "[{i}]").unwrap();
                            }
                        }
                        self.at(&val, path, false, depth + 1)?;
                        path.truncate(start);
                    }
                }
                _ => {
                    style::bytes(v)?;
                    (self.emit)(Event::Begin(Name::Plain(path)))?;
                    (self.emit)(Event::Atom(Atom::Scalar(v)))?;
                    (self.emit)(Event::End)?;
                }
            }
            Ok(())
        }
    }
    if exploded {
        path.clear();
    }
    Walk {
        format,
        limit,
        reserved: cfg.reserved,
        emit: &mut emit,
    }
    .at(v, &mut path, exploded, 0)
}

pub(crate) fn inspect(
    graph: &crate::graph::Graph,
    roots: &crate::schema_facts::SchemaSelection,
    cfg: Config,
    per_item: bool,
    limits: &crate::Limits,
    cancel: &crate::Cancellation,
) -> Result<ArrayFormats, Diagnostic> {
    use crate::{graph::key, schema::SchemaReferenceKind, schema_facts::FactWork};
    use std::collections::HashSet;
    let mut work = FactWork::new(limits, cancel);
    let mut visited = HashSet::new();
    let mut pending: Vec<_> = roots.0.iter().map(|&n| (n, 0u8, false, false)).collect();
    let mut need = if pending.is_empty() {
        ArrayFormatNeed::Optional
    } else {
        ArrayFormatNeed::None
    };
    let mut indexed = false;
    while let Some((node, depth, item, single)) = pending.pop() {
        if !visited.insert((node, depth, item, single)) {
            continue;
        }
        let schema = graph.value(node);
        work.charge(1, &schema)?;
        graph.schemas.check(node, graph)?;
        let mut composed = false;
        if let Some(reference) = schema.get("$ref") {
            let target =
                graph.schema_target(node, key(&reference), SchemaReferenceKind::Ref, cancel)?;
            pending.push((target.target, depth, item, single));
            if !graph.schemas.scope(node).unwrap().profile.modern() {
                continue;
            }
            composed = true;
        }
        for keyword in ["allOf", "oneOf", "anyOf"] {
            if let Some(list) = schema.get(keyword) {
                let list = list
                    .elements()
                    .ok_or_else(|| list.error(Code::InvalidDeclaration))?;
                work.charge(list.len(), &schema)?;
                pending.extend(list.map(|s| (key(&s), depth, item, single)));
                composed = true;
            }
        }
        let ty = schema.get("type");
        let admits = |name| {
            ty.as_ref().is_none_or(|ty| {
                ty.as_str() == Some(name)
                    || ty
                        .elements()
                        .is_some_and(|mut a| a.any(|v| v.as_str() == Some(name)))
            })
        };
        let properties = schema.get("properties");
        let additional = schema.get("additionalProperties");
        let items = schema.get("items");
        let object =
            admits("object") && (ty.is_some() || properties.is_some() || additional.is_some());
        let array = admits("array") && (ty.is_some() || items.is_some());
        if schema.as_bool() == Some(false) {
            continue;
        }
        if !object && !array {
            if ty.is_none() && !composed {
                need = need.max(ArrayFormatNeed::Optional);
            }
            continue;
        }
        if item && (array || object) {
            indexed = true;
        }
        if single && (array || object) && (cfg.style == Style::DeepObject || cfg.explode) {
            return Ok(NONE);
        }
        let child_depth = (depth + 1).min(2);
        if object {
            if depth > 0 {
                need = ArrayFormatNeed::Required;
            }
            if let Some(props) = properties {
                let members = props
                    .members()
                    .ok_or_else(|| props.error(Code::InvalidDeclaration))?;
                work.charge(members.len(), &props)?;
                pending.extend(members.map(|(_, v)| (key(&v), child_depth, false, single)));
            } else if additional.is_none() {
                need = need.max(ArrayFormatNeed::Optional);
            }
            if let Some(v) = additional {
                pending.push((key(&v), child_depth, false, single));
            }
        }
        if array {
            if let Some(v) = items {
                if depth == 0 && per_item {
                    pending.push((key(&v), 0, false, true));
                } else {
                    if depth > 0
                        || cfg.style == Style::DeepObject
                        || cfg.explode
                            && matches!(cfg.style, Style::SpaceDelimited | Style::PipeDelimited)
                    {
                        need = ArrayFormatNeed::Required;
                    }
                    pending.push((key(&v), child_depth, true, single));
                }
            } else {
                need = need.max(if depth > 0 {
                    ArrayFormatNeed::Required
                } else {
                    ArrayFormatNeed::Optional
                });
            }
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
