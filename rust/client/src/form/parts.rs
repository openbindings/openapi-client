//! Bodies and parts given as a list, and content nested in one part (OpenAPI 3.2 §4.14.5.2 and
//! §4.15.2). Each value takes the Encoding Object and the schemas at its position.
use super::*;
use crate::form_description::ItemSchemas;

const FORM: &str = "application/x-www-form-urlencoded";
const FORM_DATA: &str = "multipart/form-data";

/// A body given as an ordered list: unnamed parts, or form data whose names may repeat.
pub(crate) enum PartList<'a> {
    Parts(Vec<ReadyPart<'a>>),
    Items(Vec<ReadyField<'a>>),
}
impl PartList<'_> {
    /// Whether content of this type is such a list.
    pub(crate) fn fits(&self, essence: &str) -> bool {
        match self {
            Self::Parts(_) => essence.starts_with("multipart/") && essence != FORM_DATA,
            Self::Items(_) => essence == FORM_DATA,
        }
    }
    /// Reapply use admission, as [`admit_ready`] does for named fields.
    pub(crate) fn admit(&self, limits: &Limits, cancel: &Cancellation) -> Result<(), Diagnostic> {
        match self {
            Self::Items(fields) => admit_ready(fields, limits, cancel),
            Self::Parts(parts) => {
                let mut budget = Admission::default();
                for (index, part) in parts.iter().enumerate() {
                    (budget.part(part, false, limits, cancel)).map_err(|e| at(e, index))?;
                }
                Ok(())
            }
        }
    }
}

fn at(error: Diagnostic, index: usize) -> Diagnostic {
    if error.context().is_some() {
        error
    } else {
        error.contextual(DiagnosticContext::Part { index })
    }
}

impl<'a> Part<'a> {
    /// Admit one part of a body's list and take ownership of what it borrows. The visitor
    /// accounts each value before anything is copied.
    pub(crate) fn admit(
        self,
        index: usize,
        budget: &mut Admission,
        limits: &Limits,
        cancel: &Cancellation,
        visit: &mut dyn FnMut(&Value),
    ) -> Result<ReadyPart<'static>, Diagnostic> {
        budget
            .part(&self.ready, self.duplicate, limits, cancel)
            .map_err(|e| at(e, index))?;
        self.ready.values(cancel, visit)?;
        self.ready.into_owned(cancel)
    }
}

/// Encode a list as a body of the selected media type.
pub(crate) fn encode_list(
    list: &PartList<'_>,
    media: &MediaDeclaration,
    selected: &str,
    edition: Edition,
    work: &mut Work<'_>,
) -> Result<(Arc<[u8]>, String), Diagnostic> {
    let source = &media.authored;
    let parsed = crate::prepare::parse_media(selected, false)?;
    // Earlier editions describe no multipart content by position.
    if edition != Edition::OpenApi32 || !list.fits(&parsed.essence) {
        return Err(structure(source));
    }
    if parsed.parameter("boundary").is_some() {
        return Err(located(
            source,
            Code::InvalidSelection,
            FormReason::FramingConflict,
        ));
    }
    let roots = crate::form_description::root_selection(media);
    let positions = Positions::new(
        [
            &media.encoding,
            &media.prefix_encoding,
            &media.item_encoding,
        ],
        crate::form_description::form_items(work.graph, &roots, &mut work.facts, source, edition)?,
        media.item_schema.as_ref().map(|schema| &schema.value),
        source,
        false,
    )?;
    let mut out = Vec::new();
    match list {
        PartList::Parts(parts) => {
            for (index, part) in parts.iter().enumerate() {
                positions
                    .unnamed(index, part, &mut out, work)
                    .map_err(|e| at(e, index))?;
            }
        }
        PartList::Items(fields) => {
            for (index, field) in fields.iter().enumerate() {
                positions
                    .named(
                        index,
                        &field.name,
                        &field.content,
                        field.format,
                        &mut out,
                        work,
                    )
                    .map_err(|e| field_context(e, index, &field.name, None))?;
            }
        }
    }
    finish(out, selected, true, work)
}

fn structure(source: &Value) -> Diagnostic {
    located(
        source,
        Code::UnsupportedMedia,
        FormReason::StructuredMultipart,
    )
}
fn shape(source: &Value) -> Diagnostic {
    located(source, Code::UnsupportedValue, FormReason::ValueShape)
}
/// Encoding declarations of the kind OpenAPI gives them.
fn typed(value: &Option<Value>, kind: ValueKind) -> Result<(), Diagnostic> {
    match value {
        Some(value) if value.kind() != kind => Err(value.error(Code::InvalidDeclaration)),
        _ => Ok(()),
    }
}
/// `encoding` describes names and the other two positions, so they exclude each other.
fn check_declarations(
    [encoding, prefix, rest]: [&Option<Value>; 3],
    source: &Value,
) -> Result<(), Diagnostic> {
    typed(encoding, ValueKind::Object)?;
    typed(prefix, ValueKind::Array)?;
    typed(rest, ValueKind::Object)?;
    if encoding.is_some() && (prefix.is_some() || rest.is_some()) {
        return Err(located(
            source,
            Code::InvalidDeclaration,
            FormReason::ConflictingEncodings,
        ));
    }
    Ok(())
}

/// What describes the values of one list by position.
struct Positions<'s> {
    prefix: Option<Value>,
    rest: Option<Value>,
    schemas: ItemSchemas,
    /// A schema of every item, beside those of its position.
    every: Option<&'s Value>,
    source: &'s Value,
    nested: bool,
}
impl<'s> Positions<'s> {
    fn new(
        declared: [&Option<Value>; 3],
        schemas: ItemSchemas,
        every: Option<&'s Value>,
        source: &'s Value,
        nested: bool,
    ) -> Result<Self, Diagnostic> {
        check_declarations(declared, source)?;
        let [_, prefix, rest] = declared;
        Ok(Self {
            prefix: prefix.clone(),
            rest: rest.clone(),
            schemas,
            every,
            source,
            nested,
        })
    }
    fn at(&self, index: usize) -> Result<(Option<Value>, SchemaSelection), Diagnostic> {
        let entry = self
            .prefix
            .as_ref()
            .and_then(|entries| entries.at(index))
            .or_else(|| self.rest.clone());
        typed(&entry, ValueKind::Object)?;
        let mut schemas = self.schemas.at(index);
        schemas.0.extend(self.every.map(crate::graph::key));
        Ok((entry, schemas))
    }
    fn unnamed<'a>(
        &self,
        index: usize,
        part: &ReadyPart<'a>,
        out: &mut Vec<Emission<'a>>,
        work: &mut Work<'_>,
    ) -> Result<(), Diagnostic> {
        work.visit()?;
        let (entry, selection) = self.at(index)?;
        let source = entry.as_ref().unwrap_or(self.source);
        // RFC 7578 gives form data its file names. An unnamed part has none.
        if part.filename.is_some() {
            return Err(shape(source));
        }
        composition::types_in_common(work.graph, &selection, &mut work.facts, source)?;
        let transfer = transfer_header(entry.as_ref(), true, work)?;
        // `style`, `explode` and `allowReserved` say nothing of an unnamed part (§4.15.1.2).
        let rules = Rules {
            transfer: transfer.as_ref(),
            format: None,
            schema: None,
            selection: Some(&selection),
            styled: None,
            encoding: entry.as_ref(),
            source,
            edition: Edition::OpenApi32,
            multipart: true,
            unnamed: true,
            whole: true,
            nested: self.nested,
        };
        let headers = declared_headers(part, entry.as_ref(), work)?;
        plan_one("", part, &part.payload, rules, out, work)?;
        let emission = out.last_mut().expect("a whole value is one part");
        emission.unnamed = true;
        emission.headers = headers;
        Ok(())
    }
    /// One part of form data given as a list.
    fn named<'a>(
        &self,
        index: usize,
        name: &str,
        content: &ReadyValue<'a>,
        format: Option<crate::ArrayFormat>,
        out: &mut Vec<Emission<'a>>,
        work: &mut Work<'_>,
    ) -> Result<(), Diagnostic> {
        let (entry, roots) = self.at(index)?;
        let source = entry.as_ref().unwrap_or(self.source);
        refuse_headers(content, source)?;
        let ReadyValue::One(part) = content else {
            return Err(shape(source));
        };
        let named = Named {
            roots: &roots,
            source: self.source,
            multipart: true,
            nested: self.nested,
        };
        let first = out.len();
        named.plan(name, entry.as_ref(), format, work, |rules, work| {
            if let (Some(_), Payload::Value(value)) = (rules.styled, &part.payload)
                && value.kind() == ValueKind::Array
            {
                // One joined text cannot carry the coding that each of its items has.
                let roots = rules.selection.expect("OpenAPI 3.2 selects schemas");
                let (graph, facts) = (work.graph, &mut work.facts);
                let items =
                    crate::form_description::selected_items(graph, roots, facts, source, true)?;
                if (crate::form_description::effective_coding(graph, &items, facts, source, true)?
                    .0)
                    .is_some()
                {
                    return Err(shape(source));
                }
            }
            let rules = Rules {
                whole: true,
                ..rules
            };
            plan_one(name, part, &part.payload, rules, out, work)
        })?;
        // A style may write no pair, several, or one under another name.
        if out.len() != first + 1 || out[first].name != name {
            return Err(located(
                source,
                Code::UnsupportedValue,
                FormReason::ItemPair,
            ));
        }
        Ok(())
    }
}

/// What describes named fields of one form.
struct Named<'s> {
    roots: &'s SchemaSelection,
    source: &'s Value,
    multipart: bool,
    nested: bool,
}
impl Named<'_> {
    fn plan(
        &self,
        name: &str,
        entry: Option<&Value>,
        format: Option<crate::ArrayFormat>,
        work: &mut Work<'_>,
        write: impl FnOnce(Rules<'_>, &mut Work<'_>) -> Result<(), Diagnostic>,
    ) -> Result<(), Diagnostic> {
        work.visit()?;
        let edition = Edition::OpenApi32;
        let source = entry.unwrap_or(self.source);
        let styled = style(entry, edition, self.multipart)?;
        let selection = composition::property(
            work.graph,
            self.roots,
            name,
            &mut work.facts,
            self.source,
            composition::Writing {
                styled: styled.is_some(),
                encoding: entry,
            },
            None,
        )?;
        match (format, styled) {
            (Some(_), Some(config)) => check_format(&selection, config, edition, source, work)?,
            (Some(_), None) => return Err(source.error(Code::InvalidSelection)),
            (None, _) => {}
        }
        let transfer = transfer_header(entry, self.multipart, work)?;
        let rules = Rules {
            transfer: transfer.as_ref(),
            format,
            schema: None,
            selection: Some(&selection),
            styled,
            encoding: entry,
            source,
            edition,
            multipart: self.multipart,
            unnamed: false,
            whole: false,
            nested: self.nested,
        };
        write(rules, work)
    }
}

/// The content of a part or field that is itself a form or multipart, or `None` where its
/// media type is neither. It is written as a body of that type is, with the declarations of
/// its own Encoding Object and the schemas of its value.
pub(super) fn nested<'a>(
    payload: &Payload<'a>,
    media: &crate::media::MediaType,
    rules: Rules<'_>,
    work: &mut Work<'_>,
) -> Result<Option<Piece<'a>>, Diagnostic> {
    let source = rules.source;
    let form = media.essence == FORM;
    if !form && !media.essence.starts_with("multipart/") {
        return Ok(None);
    }
    let declared =
        ["encoding", "prefixEncoding", "itemEncoding"].map(|key| rules.encoding?.get(key));
    let finished = match payload {
        Payload::Bytes(_) => true,
        Payload::Value(value) => value.kind() != ValueKind::Object,
        _ => false,
    };
    // Bytes, and a string in Base64, can be a finished form that nothing describes.
    if form && finished && declared[0].is_none() {
        return Ok(None);
    }
    // A form field has no place to name a boundary, and one level of nesting is supported.
    let boundary = media.parameter("boundary").is_some();
    if rules.nested || !form && (!rules.multipart || boundary) {
        return Err(structure(source));
    }
    let declarations = declared.each_ref();
    check_declarations(declarations, source)?;
    let roots = rules.selection.expect("OpenAPI 3.2 selects schemas");
    let mut out = Vec::new();
    let named = Named {
        roots,
        source,
        multipart: !form,
        nested: true,
    };
    let mut field = |name: &str, content: &ReadyValue<'a>, format, work: &mut Work<'_>| {
        let entry = declared[0].as_ref().and_then(|e| e.get(name));
        named.plan(name, entry.as_ref(), format, work, |rules, work| {
            plan_content(name, content, rules, &mut out, work).map_err(|(error, _)| error)
        })
    };
    let items = |work: &mut Work<'_>| -> Result<_, Diagnostic> {
        let schemas = rules.items(work)?.expect("OpenAPI 3.2 selects schemas");
        Positions::new(declarations, schemas, None, source, true)
    };
    let form_data = media.essence == FORM_DATA;
    match payload {
        Payload::Fields(fields) if form || form_data => {
            for f in fields {
                field(&f.name, &f.content, f.format, work)?;
            }
        }
        Payload::Value(value) if (form || form_data) && value.kind() == ValueKind::Object => {
            for (name, value) in value.members().expect("an object") {
                work.visit()?;
                // A null gives a form nothing, in either branch.
                if value.kind() != ValueKind::Null {
                    let content = ReadyValue::One(implicit_part(value));
                    field(name, &content, None, work)?;
                }
            }
        }
        Payload::Items(fields) if form_data => {
            let positions = items(work)?;
            for (index, f) in fields.iter().enumerate() {
                positions.named(index, &f.name, &f.content, f.format, &mut out, work)?;
            }
        }
        Payload::Value(value) if form_data && value.kind() == ValueKind::Array => {
            let positions = items(work)?;
            for (index, item) in value.elements().expect("an array").enumerate() {
                let mut members = item.members().ok_or_else(|| shape(source))?;
                let (Some((name, value)), None) = (members.next(), members.next()) else {
                    return Err(shape(source));
                };
                let content = ReadyValue::One(implicit_part(value));
                positions.named(index, name, &content, None, &mut out, work)?;
            }
        }
        Payload::Parts(parts) if !form && !form_data => {
            let positions = items(work)?;
            for (index, part) in parts.iter().enumerate() {
                positions.unnamed(index, part, &mut out, work)?;
            }
        }
        Payload::Value(value) if !form && !form_data && value.kind() == ValueKind::Array => {
            let positions = items(work)?;
            for (index, item) in value.elements().expect("an array").enumerate() {
                positions.unnamed(index, &implicit_part(item), &mut out, work)?;
            }
        }
        Payload::Bytes(_) if !form => return Err(structure(source)),
        _ => return Err(shape(source)),
    }
    if form {
        return Ok(Some(Piece::Form(out)));
    }
    // RFC 2046 §5.1.1 requires a part at this level too.
    if out.is_empty() {
        return Err(located(
            source,
            Code::UnsupportedValue,
            FormReason::EmptyMultipart,
        ));
    }
    let boundary = select_boundary(&out, true, work)?;
    Ok(Some(Piece::Multipart {
        parts: out,
        boundary,
    }))
}

/// The declared headers of an unnamed part that have a value, in the caller's order.
fn declared_headers(
    part: &ReadyPart<'_>,
    entry: Option<&Value>,
    work: &mut Work<'_>,
) -> Result<Vec<(String, String)>, Diagnostic> {
    let headers = entry.and_then(|e| e.get("headers"));
    typed(&headers, ValueKind::Object)?;
    let declared: Vec<_> = headers.iter().flat_map(Value::members).flatten().collect();
    // The part's representation settles these two.
    let settled = |name: &str| {
        ["content-type", "content-transfer-encoding"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
    };
    let mut lines = Vec::new();
    let mut written = std::collections::BTreeSet::new();
    for (given, value) in &part.headers {
        if settled(given) {
            return Err(refusal(Code::InvalidSelection, FormReason::FramingConflict));
        }
        let mut found = None;
        for (index, (name, header)) in declared.iter().enumerate() {
            work.visit()?;
            if name.eq_ignore_ascii_case(given) && found.replace((index, name, header)).is_some() {
                // Two declarations of one header: neither says which applies.
                return Err(header.error(Code::InvalidDeclaration));
            }
        }
        let Some((index, name, header)) = found else {
            return Err(refusal(
                Code::InvalidSelection,
                FormReason::UndeclaredHeader,
            ));
        };
        if !written.insert(index) {
            return Err(refusal(
                Code::InvalidSelection,
                FormReason::DuplicateMetadata,
            ));
        }
        if name.is_empty() || !name.bytes().all(crate::prepare::token) {
            return Err(header.error(Code::InvalidDeclaration));
        }
        let line =
            crate::prepare::part_header(work.graph, name, header, value, work.limits, work.cancel)?;
        match line {
            Some(text) => {
                work.metadata(text.len())?;
                lines.push((work.text(name)?, text));
            }
            // An undefined value is none.
            None => _ = written.remove(&index),
        }
    }
    for (index, (name, header)) in declared.iter().enumerate() {
        work.visit()?;
        if !settled(name) && !written.contains(&index) {
            let header = work
                .declarations
                .resolve(work.graph, header, crate::graph::ReferenceKind::Header)?
                .target;
            if bool_field(&header, "required", false)? {
                return Err(header.error(Code::MissingInput));
            }
        }
    }
    Ok(lines)
}
