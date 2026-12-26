//! Finite logical named forms. Encoding is internal to shared request preparation.
pub(crate) mod composition;
mod parts;
use crate::diagnostics::{Code, DiagnosticContext, DiagnosticReason, LimitKind};
use crate::exact::{Value, ValueKind};
use crate::inspect::{Edition, FieldRequirement};
use crate::prepare::{FieldDeclarations, MediaDeclaration};
use crate::schema_facts::{FactWork, SchemaSelection};
use crate::{Cancellation, Diagnostic, Limits};
pub(crate) use parts::{PartList, encode_list};
use std::{borrow::Cow, fmt, sync::Arc};

/// How a name or value is percent-encoded in a URL-encoded request body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlEncoding {
    /// Form content encoding, with a space written as `+`.
    Form,
    /// Query parameter encoding used by the Encoding Object's style branch.
    Query {
        /// Whether reserved value characters and existing percent triples may pass through.
        allow_reserved: bool,
    },
}

impl UrlEncoding {
    /// Write ASCII chunks using the request writer's escaping rules. A sink error stops encoding.
    pub fn write<E>(
        self,
        bytes: &[u8],
        mut put: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<(), E> {
        use crate::style::{self, Escape, Protection};
        let mode = match self {
            Self::Form => Escape::FormContent,
            Self::Query { allow_reserved } => Escape::Style {
                reserved: allow_reserved,
                path: false,
                cookie: false,
                protected: Protection::None,
            },
        };
        style::encode_to(bytes, mode, &mut |chunk| {
            put(std::str::from_utf8(chunk).expect("percent encoding is ASCII"))
        })
    }
}

/// One possible representation in a form branch conflict.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FormBranch {
    /// The original schema branches contributing this representation.
    pub sources: Vec<crate::source::SourcePosition>,
    /// The media types and any content encoding these declarations would use.
    pub representation: String,
}
impl fmt::Debug for FormBranch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormBranch")
            .field("sources", &self.sources)
            .finish_non_exhaustive()
    }
}
/// Corrective reason for a named-form refusal. It contains no supplied values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FormReason {
    /// Two logical fields have the same name; use an array for repetition.
    DuplicateField,
    /// No declared form field matches a Swagger input.
    UnknownField,
    /// The representation needs unresolved schema facts.
    UnresolvedShape,
    /// The selected encoding style is outside this finite profile.
    UnsupportedStyle,
    /// The representation requires an unsupported content coding.
    UnsupportedCoding,
    /// Named and positional Encoding Objects appear on the same representation.
    ConflictingEncodings,
    /// The value and the selected media type do not make one supported structure: a form, a
    /// list of parts, or one level of content nested in a part.
    StructuredMultipart,
    /// The supplied multipart form yields no parts.
    EmptyMultipart,
    /// A concrete part media type must be elected.
    PartMediaRequired,
    /// A supplied part media type does not match its declaration.
    PartMediaMismatch,
    /// The library owns Content-Type, Content-Transfer-Encoding, the Content-Disposition of
    /// form data and boundary framing.
    FramingConflict,
    /// The Encoding Object of an unnamed part does not declare a supplied header.
    UndeclaredHeader,
    /// A part's metadata was assigned more than once.
    DuplicateMetadata,
    /// A name or filename holds a control character, or a filename holds a `"` or `\` that
    /// is not escaped as `\"` or `\\`.
    InvalidMetadata,
    /// Bytes or the supplied value shape cannot use this representation.
    ValueShape,
    /// A styled array item does not produce one pair under the field name.
    ItemPair,
    /// A form property pattern is invalid, or is one that does not match in linear time.
    PropertyPattern,
    /// The applicable schema type constraints have no intersection.
    TypeIntersection,
}
/// Borrowed finite bytes or an existing immutable shared owner. No I/O is performed.
#[derive(Clone)]
pub enum FiniteBytes<'a> {
    /// Borrow bytes until the form_fields setter admits and copies them.
    Borrowed(&'a [u8]),
    /// Share an already allocated immutable owner.
    Shared(Arc<[u8]>),
}
impl<'a> From<&'a [u8]> for FiniteBytes<'a> {
    fn from(v: &'a [u8]) -> Self {
        Self::Borrowed(v)
    }
}
impl<'a, const N: usize> From<&'a [u8; N]> for FiniteBytes<'a> {
    fn from(v: &'a [u8; N]) -> Self {
        Self::Borrowed(v)
    }
}
impl From<Arc<[u8]>> for FiniteBytes<'_> {
    fn from(v: Arc<[u8]>) -> Self {
        Self::Shared(v)
    }
}
impl fmt::Debug for FiniteBytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FiniteBytes([redacted])")
    }
}
/// Name-free finite content with optional representation metadata.
/// Metadata may borrow caller storage; this object grows no hidden collections.
/// Only an unnamed part takes a header, as the value of one that its Encoding Object
/// declares ([`header`](Self::header)). Free header fields are not an input route.
///
/// ```compile_fail,E0599
/// use dynamic_openapi_client::{form::Part, Header};
/// let headers = [Header::new("X-Optional", "secret")];
/// let part = Part::bytes(b"ok").headers(&headers);
/// ```
/// ```compile_fail,E0599
/// use dynamic_openapi_client::{exact::Value, form::Part, Header, Limits};
/// let headers = [Header::new("X-Optional", "secret")];
/// let array = Value::parse(br#"["a","b"]"#, Limits::default()).unwrap();
/// let part = Part::value(array).headers(&headers);
/// ```
#[derive(Clone)]
pub struct Part<'a> {
    ready: ReadyPart<'a>,
    duplicate: bool,
}
impl<'a> Part<'a> {
    /// Supply an exact logical value with part metadata.
    pub fn value(v: Value) -> Self {
        Self::new(Payload::Value(v))
    }
    /// Supply finite resource bytes; filenames do not cause filesystem access.
    pub fn bytes(v: impl Into<FiniteBytes<'a>>) -> Self {
        Self::new(Payload::Bytes(AdmittedBytes::from(v.into())))
    }
    /// Supply the unnamed parts of a part that is itself `multipart/*` other than
    /// `multipart/form-data`, in order (OpenAPI 3.2 §4.15.2). An exact array does the same
    /// where no inner part needs metadata of its own.
    pub fn multipart(parts: Vec<Part<'a>>) -> Self {
        let duplicate = parts.iter().any(|part| part.duplicate);
        Self {
            duplicate,
            ..Self::new(Payload::Parts(
                parts.into_iter().map(|part| part.ready).collect(),
            ))
        }
    }
    /// Supply the named fields of a part or field that is itself a form, URL-encoded or form
    /// data (OpenAPI 3.2 §4.15.2). An exact object does the same where no inner field needs
    /// metadata of its own.
    pub fn form_fields(fields: Vec<FormField<'a>>) -> Self {
        Self::fields(fields, Payload::Fields)
    }
    /// Supply a part that is itself form data given as a list, one part per field, whose names
    /// may repeat.
    pub fn form_items(fields: Vec<FormField<'a>>) -> Self {
        Self::fields(fields, Payload::Items)
    }
    fn fields(fields: Vec<FormField<'a>>, payload: fn(Vec<ReadyField<'a>>) -> Payload<'a>) -> Self {
        let mut duplicate = false;
        let fields = fields.into_iter().map(|field| {
            let (field, repeated) = field.ready();
            duplicate |= repeated;
            field
        });
        let part = Self::new(payload(fields.collect()));
        Self { duplicate, ..part }
    }
    fn new(payload: Payload<'a>) -> Self {
        Self {
            ready: ReadyPart {
                explicit: true,
                payload,
                filename: None,
                media: None,
                headers: Vec::new(),
            },
            duplicate: false,
        }
    }
    /// Elect a filename, sent between quotation marks as given. OpenAPI expects its escaping
    /// to be applied already, so write a `"` as `\"` and a `\` as `\\`; one that is not
    /// escaped refuses. Duplicate assignments refuse during admission.
    pub fn filename(mut self, v: impl Into<Cow<'a, str>>) -> Self {
        self.duplicate |= self.ready.filename.is_some();
        self.ready.filename = Some(v.into());
        self
    }
    /// Elect one concrete declared part representation; no sniffing occurs.
    pub fn media_type(mut self, v: impl Into<Cow<'a, str>>) -> Self {
        self.duplicate |= self.ready.media.is_some();
        self.ready.media = Some(v.into());
        self
    }
    /// Give a header that the Encoding Object of this unnamed part declares its value, written
    /// as a header parameter with the same `schema` or `content` is (OpenAPI 3.2 §4.15.1.1).
    /// Names compare without case, and the part carries the declared spelling. Form data takes
    /// no other headers (RFC 7578 §4.8), and `Content-Type` and `Content-Transfer-Encoding`
    /// follow from the part's representation, so those refuse.
    pub fn header(mut self, name: impl Into<Cow<'a, str>>, value: Value) -> Self {
        self.ready.headers.push((name.into(), value));
        self
    }
}
impl fmt::Debug for Part<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Part([redacted])")
    }
}
/// A logical field value. Arrays express repetition rather than repeated field assignments.
#[derive(Clone)]
enum FormValue<'a> {
    /// Ordinary or already admitted exact data, including scalar arrays.
    Value(Value),
    /// One resource/value carrying part metadata.
    Part(Part<'a>),
    /// One logical array whose items carry individual metadata or binary data.
    Parts(PartArray<'a>),
}
/// The items of a logical array, borrowed until admission or owned by the field.
#[derive(Clone)]
enum PartArray<'a> {
    Borrowed(&'a [Part<'a>]),
    Owned(Vec<Part<'a>>),
}
impl<'a> std::ops::Deref for PartArray<'a> {
    type Target = [Part<'a>];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(parts) => parts,
            Self::Owned(parts) => parts,
        }
    }
}
impl fmt::Debug for FormValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FormValue([redacted])")
    }
}
/// One unique logical field in a form, preserving caller order.
#[derive(Clone)]
pub struct FormField<'a> {
    named_properties: bool,
    duplicate_format: bool,
    format: Option<crate::ArrayFormat>,
    pub(crate) name: Cow<'a, str>,
    value: FormValue<'a>,
}
impl<'a> FormField<'a> {
    /// In OpenAPI 3.2, use the form schema and the schemas reached through references
    /// and allOf when selecting the declarations of a named field.
    pub fn named_properties(mut self) -> Self {
        self.named_properties = true;
        self
    }

    /// Choose a convention for a value outside the declared style's table.
    pub fn array_format(mut self, format: crate::ArrayFormat) -> Self {
        self.duplicate_format |= self.format.is_some();
        self.format = Some(format);
        self
    }
    /// Construct a reusable checked logical value. Builder aggregate limits still apply.
    pub fn value<T: serde::Serialize + ?Sized>(
        name: impl Into<Cow<'a, str>>,
        value: &T,
        limits: Limits,
    ) -> Result<Self, Diagnostic> {
        Ok(Self::exact(name, Value::from_serializable(value, limits)?))
    }
    /// Retain an exact logical value without changing numeric spelling.
    pub fn exact(name: impl Into<Cow<'a, str>>, value: Value) -> Self {
        Self::new(name, FormValue::Value(value))
    }
    /// Supply one finite part with optional metadata.
    pub fn part(name: impl Into<Cow<'a, str>>, part: Part<'a>) -> Self {
        Self::new(name, FormValue::Part(part))
    }
    /// Supply an explicit array of finite parts.
    pub fn parts(name: impl Into<Cow<'a, str>>, parts: &'a [Part<'a>]) -> Self {
        Self::new(name, FormValue::Parts(PartArray::Borrowed(parts)))
    }
    /// Supply an explicit array of finite parts that the field owns, as nested content does.
    pub fn owned_parts(name: impl Into<Cow<'a, str>>, parts: Vec<Part<'a>>) -> Self {
        Self::new(name, FormValue::Parts(PartArray::Owned(parts)))
    }
    fn new(name: impl Into<Cow<'a, str>>, value: FormValue<'a>) -> Self {
        Self {
            name: name.into(),
            value,
            named_properties: false,
            format: None,
            duplicate_format: false,
        }
    }
    /// The field as nested content holds it, and whether metadata was assigned twice.
    fn ready(self) -> (ReadyField<'a>, bool) {
        let mut duplicate = self.duplicate_format;
        let content = match self.value {
            FormValue::Value(value) => ReadyValue::One(implicit_part(value)),
            FormValue::Part(part) => {
                duplicate |= part.duplicate;
                ReadyValue::One(part.ready)
            }
            FormValue::Parts(parts) => {
                duplicate |= parts.iter().any(|part| part.duplicate);
                ReadyValue::Many(parts.iter().map(|part| part.ready.clone()).collect())
            }
        };
        let field = ReadyField {
            named_properties: self.named_properties,
            format: self.format,
            name: self.name,
            content,
        };
        (field, duplicate)
    }
}
impl fmt::Debug for FormField<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FormField([redacted])")
    }
}
fn refusal(code: Code, reason: FormReason) -> Diagnostic {
    Diagnostic::new(code).reasoned(DiagnosticReason::Form(reason))
}
fn located(source: &Value, code: Code, reason: FormReason) -> Diagnostic {
    source.locate(refusal(code, reason))
}
fn add(total: &mut usize, n: usize, max: usize, kind: LimitKind) -> Result<(), Diagnostic> {
    *total = total
        .checked_add(n)
        .ok_or_else(|| Diagnostic::limited(kind, max, usize::MAX))?;
    if *total > max {
        return Err(Diagnostic::limited(kind, max, *total));
    }
    Ok(())
}
/// Incremental admission before request-owned collection growth.
#[derive(Default)]
pub(crate) struct Admission {
    metadata: usize,
    parts: usize,
    work: usize,
    bytes: usize,
    nested: bool,
}
impl Admission {
    pub(crate) fn field_name(&mut self, name: &str, limits: &Limits) -> Result<(), Diagnostic> {
        add(&mut self.work, 1, limits.form_work, LimitKind::FormWork)?;
        add(
            &mut self.metadata,
            name.len(),
            limits.form_metadata_bytes,
            LimitKind::FormMetadataBytes,
        )
    }
    pub(crate) fn field(
        &mut self,
        f: &FormField<'_>,
        limits: &Limits,
        cancel: &Cancellation,
    ) -> Result<(), Diagnostic> {
        cancel.check()?;
        if f.duplicate_format {
            return Err(refusal(
                Code::InvalidSelection,
                FormReason::DuplicateMetadata,
            ));
        }
        match &f.value {
            FormValue::Value(v) => self.arg(v, limits),
            FormValue::Part(p) => self.part(&p.ready, p.duplicate, limits, cancel),
            FormValue::Parts(parts) => {
                if parts.len() > limits.form_parts {
                    return Err(Diagnostic::limited(
                        LimitKind::FormParts,
                        limits.form_parts,
                        parts.len(),
                    ));
                }
                for p in parts.iter() {
                    self.part(&p.ready, p.duplicate, limits, cancel)?;
                }
                Ok(())
            }
        }
    }
    fn arg(&mut self, a: &Value, l: &Limits) -> Result<(), Diagnostic> {
        let minimum = match a.kind() {
            ValueKind::String => a.as_str().unwrap().len(),
            ValueKind::Number | ValueKind::Boolean => a.raw().len(),
            _ => 0,
        };
        add(&mut self.bytes, minimum, l.body_bytes, LimitKind::BodyBytes)
    }
}
impl<'a> FormField<'a> {
    pub(crate) fn arguments(
        &self,
        cancel: &Cancellation,
        visit: &mut impl FnMut(&Value),
    ) -> Result<(), Diagnostic> {
        let mut part = |p: &Part<'a>| -> Result<(), Diagnostic> { p.ready.values(cancel, visit) };
        match &self.value {
            FormValue::Value(v) => {
                cancel.check()?;
                visit(v);
            }
            FormValue::Part(p) => part(p)?,
            FormValue::Parts(ps) => {
                for p in ps.iter() {
                    part(p)?;
                }
            }
        }
        Ok(())
    }
    pub(crate) fn lower(
        self,
        exact: &mut impl FnMut(Value) -> Value,
        cancel: &Cancellation,
    ) -> Result<ReadyField<'a>, Diagnostic> {
        cancel.check()?;
        let content = match self.value {
            FormValue::Value(v) => ReadyValue::One(implicit_part(exact(v))),
            FormValue::Part(p) => ReadyValue::One(p.lower(exact, cancel)?),
            FormValue::Parts(ps) => {
                let mut parts = Vec::with_capacity(ps.len());
                for part in ps.iter() {
                    cancel.check()?;
                    parts.push(part.clone().lower(exact, cancel)?);
                }
                ReadyValue::Many(parts)
            }
        };
        cancel.check()?;
        Ok(ReadyField {
            format: self.format,
            named_properties: self.named_properties,
            name: self.name,
            content,
        })
    }
}
impl<'a> Part<'a> {
    fn lower(
        self,
        exact: &mut impl FnMut(Value) -> Value,
        cancel: &Cancellation,
    ) -> Result<ReadyPart<'a>, Diagnostic> {
        cancel.check()?;
        let mut ready = self.ready;
        // Nested content already holds exact values.
        if let Payload::Value(value) = ready.payload {
            ready.payload = Payload::Value(exact(value));
        }
        cancel.check()?;
        Ok(ready)
    }
}
#[derive(Clone)]
enum AdmittedBytes<'a> {
    Borrowed(&'a [u8]),
    Shared(Arc<[u8]>),
    Owned(Arc<Vec<u8>>),
}
impl<'a> From<FiniteBytes<'a>> for AdmittedBytes<'a> {
    fn from(bytes: FiniteBytes<'a>) -> Self {
        match bytes {
            FiniteBytes::Borrowed(v) => Self::Borrowed(v),
            FiniteBytes::Shared(v) => Self::Shared(v),
        }
    }
}
impl AdmittedBytes<'_> {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Borrowed(v) => v,
            Self::Shared(v) => v,
            Self::Owned(v) => v,
        }
    }
}
#[derive(Clone)]
enum Payload<'a> {
    Value(Value),
    Bytes(AdmittedBytes<'a>),
    /// Unnamed parts of nested content.
    Parts(Vec<ReadyPart<'a>>),
    /// Named fields of a nested form.
    Fields(Vec<ReadyField<'a>>),
    /// Nested form data given as a list.
    Items(Vec<ReadyField<'a>>),
}
fn value_media(kind: ValueKind) -> Option<&'static str> {
    match kind {
        ValueKind::Null => None,
        ValueKind::Object | ValueKind::Array => Some("application/json"),
        _ => Some("text/plain"),
    }
}
impl Payload<'_> {
    fn default_media(&self) -> Option<&'static str> {
        match self {
            Self::Value(v) => value_media(v.kind()),
            Self::Bytes(_) => Some("application/octet-stream"),
            // The structure stands for an array or an object.
            Self::Parts(_) | Self::Fields(_) | Self::Items(_) => Some("application/json"),
        }
    }
}
#[derive(Clone)]
pub(crate) struct ReadyField<'a> {
    named_properties: bool,
    format: Option<crate::ArrayFormat>,
    pub(crate) name: Cow<'a, str>,
    content: ReadyValue<'a>,
}
#[derive(Clone)]
enum ReadyValue<'a> {
    One(ReadyPart<'a>),
    Many(Vec<ReadyPart<'a>>),
}
impl<'a> ReadyValue<'a> {
    fn parts(&self) -> &[ReadyPart<'a>] {
        match self {
            Self::One(part) => std::slice::from_ref(part),
            Self::Many(parts) => parts,
        }
    }
}
#[derive(Clone)]
pub(crate) struct ReadyPart<'a> {
    explicit: bool,
    payload: Payload<'a>,
    filename: Option<Cow<'a, str>>,
    media: Option<Cow<'a, str>>,
    headers: Vec<(Cow<'a, str>, Value)>,
}
fn implicit_part(v: Value) -> ReadyPart<'static> {
    ReadyPart {
        explicit: false,
        payload: Payload::Value(v),
        filename: None,
        media: None,
        headers: Vec::new(),
    }
}
// Convert only at the explicitly elected ownership boundary. Fluent lowering
// never calls these helpers. Metadata has already been admitted before copying.
fn owned_text(text: Cow<'_, str>, cancel: &Cancellation) -> Result<Cow<'static, str>, Diagnostic> {
    cancel.check()?;
    match text {
        Cow::Owned(text) => Ok(Cow::Owned(text)),
        Cow::Borrowed(text) => {
            let mut bytes = Vec::with_capacity(text.len());
            for chunk in text.as_bytes().chunks(8192) {
                crate::schema::checkpoint(cancel)?;
                bytes.extend_from_slice(chunk);
            }
            Ok(Cow::Owned(
                String::from_utf8(bytes).expect("original UTF-8"),
            ))
        }
    }
}
fn owned_fields(
    fields: Vec<ReadyField<'_>>,
    cancel: &Cancellation,
) -> Result<Vec<ReadyField<'static>>, Diagnostic> {
    fields.into_iter().map(|f| f.into_owned(cancel)).collect()
}
fn owned_parts(
    parts: Vec<ReadyPart<'_>>,
    cancel: &Cancellation,
) -> Result<Vec<ReadyPart<'static>>, Diagnostic> {
    parts.into_iter().map(|p| p.into_owned(cancel)).collect()
}
impl ReadyField<'_> {
    pub(crate) fn into_owned(
        self,
        cancel: &Cancellation,
    ) -> Result<ReadyField<'static>, Diagnostic> {
        Ok(ReadyField {
            format: self.format,
            named_properties: self.named_properties,
            name: owned_text(self.name, cancel)?,
            content: match self.content {
                ReadyValue::One(p) => ReadyValue::One(p.into_owned(cancel)?),
                ReadyValue::Many(parts) => ReadyValue::Many(owned_parts(parts, cancel)?),
            },
        })
    }
}
impl ReadyPart<'_> {
    /// Visit every exact value of an admitted part, its headers' and nested ones included.
    fn values(
        &self,
        cancel: &Cancellation,
        visit: &mut dyn FnMut(&Value),
    ) -> Result<(), Diagnostic> {
        cancel.check()?;
        for (_, value) in &self.headers {
            visit(value);
        }
        match &self.payload {
            Payload::Value(value) => visit(value),
            Payload::Bytes(_) => {}
            Payload::Parts(parts) => {
                for part in parts {
                    part.values(cancel, visit)?;
                }
            }
            Payload::Fields(fields) | Payload::Items(fields) => {
                for field in fields {
                    for part in field.content.parts() {
                        part.values(cancel, visit)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn into_owned(self, cancel: &Cancellation) -> Result<ReadyPart<'static>, Diagnostic> {
        cancel.check()?;
        let payload = match self.payload {
            Payload::Value(v) => Payload::Value(v),
            Payload::Bytes(AdmittedBytes::Shared(v)) => Payload::Bytes(AdmittedBytes::Shared(v)),
            Payload::Bytes(AdmittedBytes::Owned(v)) => Payload::Bytes(AdmittedBytes::Owned(v)),
            Payload::Bytes(AdmittedBytes::Borrowed(v)) => {
                let mut bytes = Vec::with_capacity(v.len());
                for chunk in v.chunks(8192) {
                    crate::schema::checkpoint(cancel)?;
                    bytes.extend_from_slice(chunk);
                }
                // Arc<Vec> shares the completed allocation without a second
                // data-sized Vec-to-Arc-slice relocation or unsafe initialization.
                Payload::Bytes(AdmittedBytes::Owned(Arc::new(bytes)))
            }
            Payload::Parts(parts) => Payload::Parts(owned_parts(parts, cancel)?),
            Payload::Fields(fields) => Payload::Fields(owned_fields(fields, cancel)?),
            Payload::Items(fields) => Payload::Items(owned_fields(fields, cancel)?),
        };
        let mut headers = Vec::with_capacity(self.headers.len());
        for (name, value) in self.headers {
            headers.push((owned_text(name, cancel)?, value));
        }
        Ok(ReadyPart {
            headers,
            explicit: self.explicit,
            payload,
            filename: self.filename.map(|v| owned_text(v, cancel)).transpose()?,
            media: self.media.map(|v| owned_text(v, cancel)).transpose()?,
        })
    }
}
/// Reapply ordered logical use admission without copying payloads or reparsing exact values.
pub(crate) fn admit_ready(
    fields: &[ReadyField<'_>],
    limits: &Limits,
    cancel: &Cancellation,
) -> Result<(), Diagnostic> {
    let mut budget = Admission::default();
    for (index, field) in fields.iter().enumerate() {
        cancel.check()?;
        budget
            .ready_field(field, limits, cancel)
            .map_err(|e| field_context(e, index, &field.name, None))?;
    }
    Ok(())
}
impl Admission {
    fn ready_field(
        &mut self,
        field: &ReadyField<'_>,
        limits: &Limits,
        cancel: &Cancellation,
    ) -> Result<(), Diagnostic> {
        self.field_name(&field.name, limits)?;
        match &field.content {
            ReadyValue::One(part) => self.part(part, false, limits, cancel),
            ReadyValue::Many(parts) => self.parts(parts, limits, cancel),
        }
    }
    /// A list's length is refused before any of its parts is read.
    fn parts(
        &mut self,
        parts: &[ReadyPart<'_>],
        limits: &Limits,
        cancel: &Cancellation,
    ) -> Result<(), Diagnostic> {
        if parts.len() > limits.form_parts {
            return Err(Diagnostic::limited(
                LimitKind::FormParts,
                limits.form_parts,
                parts.len(),
            ));
        }
        for part in parts {
            self.part(part, false, limits, cancel)?;
        }
        Ok(())
    }
    /// Content nested in one part. A second level refuses here, so that every later walk over
    /// admitted input has a fixed depth.
    fn nested(
        &mut self,
        payload: &Payload<'_>,
        limits: &Limits,
        cancel: &Cancellation,
    ) -> Result<(), Diagnostic> {
        if std::mem::replace(&mut self.nested, true) {
            return Err(refusal(
                Code::UnsupportedMedia,
                FormReason::StructuredMultipart,
            ));
        }
        match payload {
            Payload::Value(_) | Payload::Bytes(_) => {}
            Payload::Parts(parts) => self.parts(parts, limits, cancel)?,
            Payload::Fields(fields) | Payload::Items(fields) => {
                let mut names = std::collections::BTreeSet::new();
                for field in fields {
                    cancel.check()?;
                    self.ready_field(field, limits, cancel)?;
                    if matches!(payload, Payload::Fields(_)) && !names.insert(&*field.name) {
                        return Err(refusal(Code::InvalidSelection, FormReason::DuplicateField));
                    }
                }
            }
        }
        self.nested = false;
        Ok(())
    }
    fn part(
        &mut self,
        part: &ReadyPart<'_>,
        duplicate: bool,
        limits: &Limits,
        cancel: &Cancellation,
    ) -> Result<(), Diagnostic> {
        cancel.check()?;
        // Plain values don't charge Part metadata/count, matching initial admission.
        if part.explicit {
            add(&mut self.work, 1, limits.form_work, LimitKind::FormWork)?;
            if duplicate {
                return Err(refusal(
                    Code::InvalidSelection,
                    FormReason::DuplicateMetadata,
                ));
            }
            add(&mut self.parts, 1, limits.form_parts, LimitKind::FormParts)?;
        }
        for text in [&part.filename, &part.media].into_iter().flatten() {
            add(
                &mut self.metadata,
                text.len(),
                limits.form_metadata_bytes,
                LimitKind::FormMetadataBytes,
            )?;
        }
        for (name, value) in &part.headers {
            self.field_name(name, limits)?;
            self.arg(value, limits)?;
        }
        match &part.payload {
            Payload::Parts(_) | Payload::Fields(_) | Payload::Items(_) => {
                self.nested(&part.payload, limits, cancel)
            }
            Payload::Value(v) => self.arg(v, limits),
            Payload::Bytes(b) => add(
                &mut self.bytes,
                b.bytes().len(),
                limits.body_bytes,
                LimitKind::BodyBytes,
            ),
        }
    }
}
enum Piece<'a> {
    /// A nested URL-encoded form, streamed by the outer writer.
    Form(Vec<Emission<'a>>),
    /// Nested multipart content, streamed by the outer writer.
    Multipart {
        parts: Vec<Emission<'a>>,
        boundary: String,
    },
    Scalar(Value),
    Json(Value),
    Bytes(AdmittedBytes<'a>),
    Separator(&'static [u8]),
    Delimiter(&'static [u8]),
    Key(Arc<str>),
}
fn scalar_piece(value: &Value, limit: usize) -> Result<Piece<'static>, Diagnostic> {
    Ok(match crate::style::decimal(value, limit)? {
        Some(text) => Piece::Key(text.into()),
        None => Piece::Scalar(value.clone()),
    })
}
impl Piece<'_> {
    fn bytes(&self) -> Result<&[u8], Diagnostic> {
        Ok(match self {
            Self::Scalar(v) => match v.kind() {
                ValueKind::String => v.as_str().unwrap().as_bytes(),
                ValueKind::Number | ValueKind::Boolean => v.raw().as_bytes(),
                _ => return Err(located(v, Code::UnsupportedValue, FormReason::ValueShape)),
            },
            Self::Form(_) | Self::Multipart { .. } => {
                return Err(refusal(
                    Code::UnsupportedMedia,
                    FormReason::StructuredMultipart,
                ));
            }
            Self::Json(v) => v.raw().as_bytes(),
            Self::Bytes(b) => b.bytes(),
            Self::Key(name) => name.as_bytes(),
            Self::Separator(v) | Self::Delimiter(v) => v,
        })
    }
}
struct Emission<'a> {
    // An unnamed part carries no Content-Disposition of the library's own.
    unnamed: bool,
    name: String,
    filename: Option<String>,
    // None for a part serialized by style: OAS ignores `contentType` there, and
    // RFC 7578 §4.4 reads a part without a Content-Type as text/plain.
    media: Option<String>,
    pieces: Vec<Piece<'a>>,
    transfer: Option<String>,
    // Declared headers of an unnamed part, ready to write.
    headers: Vec<(String, String)>,
    style: Option<crate::style::Escape>,
}
pub(crate) struct Work<'a> {
    graph: &'a crate::graph::Graph,
    declarations: crate::prepare::DescriptorWork<'a>,
    limits: &'a Limits,
    cancel: &'a Cancellation,
    visits: usize,
    emitted: usize,
    metadata: usize,
    key_data: usize,
    facts: FactWork<'a>,
}
impl<'a> Work<'a> {
    pub(crate) fn new(
        graph: &'a crate::graph::Graph,
        limits: &'a Limits,
        cancel: &'a Cancellation,
    ) -> Self {
        Self {
            graph,
            limits,
            cancel,
            declarations: crate::prepare::DescriptorWork::new(limits),
            visits: 0,
            emitted: 0,
            metadata: 0,
            key_data: 0,
            facts: FactWork::new(limits, cancel),
        }
    }
    fn writer<'s>(&mut self, sink: Sink<'s>) -> Writer<'s, '_> {
        Writer {
            sink,
            count: 0,
            maximum: self.limits.body_bytes,
            cancel: self.cancel,
            work: &mut self.visits,
            maximum_work: self.limits.form_work,
            inside_form: false,
        }
    }
    fn visit(&mut self) -> Result<(), Diagnostic> {
        self.cancel.check()?;
        add(
            &mut self.visits,
            1,
            self.limits.form_work,
            LimitKind::FormWork,
        )
    }
    fn metadata(&mut self, bytes: usize) -> Result<(), Diagnostic> {
        add(
            &mut self.metadata,
            bytes,
            self.limits.form_metadata_bytes,
            LimitKind::FormMetadataBytes,
        )
    }
    fn text(&mut self, s: &str) -> Result<String, Diagnostic> {
        self.metadata(s.len())?;
        Ok(s.into())
    }
}
fn bool_field(node: &Value, key: &str, default: bool) -> Result<bool, Diagnostic> {
    node.get(key)
        .map(|v| v.as_bool().ok_or_else(|| v.error(Code::InvalidDeclaration)))
        .unwrap_or(Ok(default))
}
// Retain the source handle rather than copying untrusted declaration strings.
fn str_field(node: &Value, key: &str) -> Result<Option<Value>, Diagnostic> {
    node.get(key)
        .map(|v| {
            if v.as_str().is_some() {
                Ok(v)
            } else {
                Err(v.error(Code::InvalidDeclaration))
            }
        })
        .transpose()
}
fn field_context(error: Diagnostic, index: usize, name: &str, item: Option<usize>) -> Diagnostic {
    if error.context().is_some() {
        error
    } else if name.len() <= 4096 {
        error.contextual(DiagnosticContext::FormField {
            index,
            name: name.into(),
            item,
        })
    } else {
        error.omit_context()
    }
}

pub(crate) fn encode<'a>(
    fields: &[ReadyField<'a>],
    media: &MediaDeclaration,
    selected: &str,
    edition: Edition,
    work: &mut Work<'_>,
) -> Result<(Arc<[u8]>, String), Diagnostic> {
    let graph = work.graph;
    let parsed = crate::prepare::parse_media(selected, false)?;
    let multipart = parsed.essence == "multipart/form-data";
    if !multipart && parsed.essence != "application/x-www-form-urlencoded" {
        return Err(located(
            &media.authored,
            Code::UnsupportedMedia,
            FormReason::StructuredMultipart,
        ));
    }
    if parsed.parameter("boundary").is_some() {
        return Err(located(
            &media.authored,
            Code::InvalidSelection,
            FormReason::FramingConflict,
        ));
    }
    if parsed.parameter("charset").is_some_and(|v| v != "utf-8") {
        return Err(media.authored.error(Code::UnsupportedMedia));
    }
    let positional = media.prefix_encoding.is_some() || media.item_encoding.is_some();
    if positional && media.encoding.is_some() {
        return Err(located(
            &media.authored,
            Code::InvalidDeclaration,
            FormReason::ConflictingEncodings,
        ));
    }
    // Named fields are an object's members, which has no items for positions to describe.
    // Form data given as a list takes `encode_list`.
    let known = match &media.fields {
        FieldDeclarations::Declared(fs) => fs.as_slice(),
        _ => &[],
    };
    let mut out = Vec::new();
    for declared in known {
        work.visit()?;
        if declared.requirement == FieldRequirement::ProtocolRequired {
            let mut present = false;
            for field in fields {
                work.visit()?;
                present |= field.name == declared.name;
            }
            if present {
                continue;
            }
            return Err(declared.authored.error(Code::MissingInput));
        }
    }
    for (index, field) in fields.iter().enumerate() {
        work.visit()?;
        let result = (|| {
            let mut desc = None;
            for declared in known {
                work.visit()?;
                if declared.name == field.name {
                    desc = Some(declared);
                    break;
                }
            }
            if edition == Edition::Swagger20 && desc.is_none() {
                return Err(refusal(Code::InvalidSelection, FormReason::UnknownField));
            }
            let schema = desc.map(|d| d.schema.value.clone());
            let encoding = desc
                .and_then(|d| d.encoding.clone())
                .or_else(|| media.encoding.as_ref().and_then(|e| e.get(&field.name)));
            let styled = style(encoding.as_ref(), edition, multipart)?;
            if field.format.is_some() && styled.is_none() {
                return Err(media.authored.error(Code::InvalidSelection));
            }
            let selection = if edition != Edition::Swagger20
                && (styled.is_none()
                    || multipart
                    || field.format.is_some()
                    || edition == Edition::OpenApi32)
            {
                Some(composition::property(
                    graph,
                    &crate::form_description::root_selection(media),
                    &field.name,
                    &mut work.facts,
                    &media.authored,
                    composition::Writing {
                        styled: styled.is_some(),
                        encoding: encoding.as_ref(),
                    },
                    Some((field, fields)),
                )?)
            } else {
                None
            };
            if field.format.is_some()
                && let Some(config) = styled
            {
                let selection = selection.as_ref().expect("styled selection");
                check_format(selection, config, edition, &media.authored, work)?;
            }
            let source = encoding
                .as_ref()
                .or(schema.as_ref())
                .unwrap_or(&media.authored);
            let transfer = transfer_header(encoding.as_ref(), multipart, work)?;
            let rules = Rules {
                transfer: transfer.as_ref(),
                styled,
                format: field.format,
                schema: schema.as_ref(),
                selection: selection.as_ref(),
                encoding: encoding.as_ref(),
                source,
                edition,
                multipart,
                unnamed: false,
                whole: false,
                nested: false,
            };
            plan_content(&field.name, &field.content, rules, &mut out, work)
                .map_err(|(e, item)| field_context(e, index, &field.name, item))
        })();
        result.map_err(|e| field_context(e, index, &field.name, None))?;
    }
    finish(out, selected, multipart, work)
}
/// Refuse an array format that the declared style and schemas do not offer.
fn check_format(
    selection: &SchemaSelection,
    config: crate::style::Config,
    edition: Edition,
    source: &Value,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    let edition32 = edition == Edition::OpenApi32;
    let offered =
        crate::array_format::inspect(work.graph, selection, config, edition32, &mut work.facts)?;
    if offered.formats.is_empty() {
        return Err(source.error(Code::InvalidSelection));
    }
    Ok(())
}
/// Form data gives a part no header of its own (RFC 7578 §4.8), and a URL-encoded field has no
/// place for one. Checked before a value that gives no part is left out.
fn refuse_headers(content: &ReadyValue<'_>, source: &Value) -> Result<(), Diagnostic> {
    if content.parts().iter().any(|part| !part.headers.is_empty()) {
        return Err(located(
            source,
            Code::InvalidSelection,
            FormReason::FramingConflict,
        ));
    }
    Ok(())
}
/// Plan a field's value or its explicit parts, with the item at which a part refuses.
fn plan_content<'a>(
    name: &str,
    content: &ReadyValue<'a>,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), (Diagnostic, Option<usize>)> {
    refuse_headers(content, rules.source).map_err(|e| (e, None))?;
    let parts = match content {
        ReadyValue::One(part) => return plan(name, part, rules, out, work).map_err(|e| (e, None)),
        ReadyValue::Many(parts) => parts,
    };
    let edition = rules.edition;
    if edition == Edition::Swagger20
        || edition != Edition::OpenApi32 && rules.styled.is_some_and(|s| !s.explode)
    {
        let error = located(rules.source, Code::UnsupportedValue, FormReason::ValueShape);
        return Err((error, None));
    }
    let item = rules.schema.and_then(|s| s.get("items"));
    let item_schemas = rules.items(work).map_err(|e| (e, None))?;
    for (i, part) in parts.iter().enumerate() {
        let selection = item_schemas.as_ref().map(|s| s.at(i));
        let rules = Rules {
            schema: item.as_ref(),
            selection: selection.as_ref(),
            ..rules
        };
        plan_item(name, part, &part.payload, rules, out, work).map_err(|e| (e, Some(i)))?;
    }
    Ok(())
}
/// Check the style, explode and allowReserved fields of a named Encoding Object.
pub fn check_encoding_style(
    encoding: &Value,
    edition: Edition,
    multipart: bool,
) -> Result<(), Diagnostic> {
    style(Some(encoding), edition, multipart).map(|_| ())
}

pub(crate) fn style(
    encoding: Option<&Value>,
    edition: Edition,
    multipart: bool,
) -> Result<Option<crate::style::Config>, Diagnostic> {
    let Some(e) = encoding else { return Ok(None) };
    if e.kind() != ValueKind::Object {
        return Err(e.error(Code::InvalidDeclaration));
    }
    if multipart && edition == Edition::OpenApi30 {
        return Ok(None);
    }
    if !["style", "explode", "allowReserved"]
        .iter()
        .any(|k| e.get(k).is_some())
    {
        return Ok(None);
    }
    // Without a style the value's media type decides whether these describe nested content.
    if edition == Edition::OpenApi32
        && ["encoding", "prefixEncoding", "itemEncoding"]
            .iter()
            .any(|k| e.get(k).is_some())
    {
        return Err(located(
            e,
            Code::UnsupportedMedia,
            FormReason::StructuredMultipart,
        ));
    }
    let declared = str_field(e, "style")?;
    let kind = match declared.as_ref().and_then(Value::as_str).unwrap_or("form") {
        "form" => crate::style::Style::Form,
        "deepObject" => crate::style::Style::DeepObject,
        "spaceDelimited" => crate::style::Style::SpaceDelimited,
        "pipeDelimited" => crate::style::Style::PipeDelimited,
        _ => {
            return Err(located(
                e,
                Code::UnsupportedMedia,
                FormReason::UnsupportedStyle,
            ));
        }
    };
    let explode = bool_field(e, "explode", kind == crate::style::Style::Form)?;
    Ok(Some(crate::style::Config {
        multipart,
        style: kind,
        explode: explode || kind == crate::style::Style::DeepObject,
        reserved: bool_field(e, "allowReserved", false)? && !multipart,
        only_objects: edition == Edition::OpenApi32 && kind == crate::style::Style::DeepObject,
    }))
}
#[derive(Clone, Copy)]
struct Rules<'s> {
    transfer: Option<&'s Vec<String>>,
    format: Option<crate::ArrayFormat>,
    schema: Option<&'s Value>,
    selection: Option<&'s SchemaSelection>,
    styled: Option<crate::style::Config>,
    encoding: Option<&'s Value>,
    source: &'s Value,
    edition: Edition,
    multipart: bool,
    /// The part has no name, so RFC 2046 and not RFC 7578 governs it.
    unnamed: bool,
    /// The value is exactly one part or field: neither split nor left out.
    whole: bool,
    /// This is already content nested in a part.
    nested: bool,
}
impl Rules<'_> {
    fn items(
        self,
        work: &mut Work<'_>,
    ) -> Result<Option<crate::form_description::ItemSchemas>, Diagnostic> {
        self.selection
            .map(|s| {
                crate::form_description::form_items(
                    work.graph,
                    s,
                    &mut work.facts,
                    self.source,
                    self.edition,
                )
            })
            .transpose()
    }
}
fn plan<'a>(
    name: &str,
    part: &ReadyPart<'a>,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    let Rules {
        schema,
        selection,
        styled,
        source,
        edition,
        multipart,
        ..
    } = rules;
    work.visit()?;
    validate_part(part, schema, edition)?;
    if styled.is_some() && part.media.is_some() {
        return Err(located(
            source,
            Code::InvalidSelection,
            FormReason::PartMediaMismatch,
        ));
    }
    if let Payload::Value(value) = &part.payload {
        if let Some(config) = styled
            && !(multipart && value.kind() == ValueKind::String)
            && !(edition == Edition::OpenApi32 && value.kind() == ValueKind::Array)
        {
            let coded = if multipart && let Some(roots) = selection {
                let items = if value.kind() == ValueKind::Array {
                    crate::form_description::selected_items(
                        work.graph,
                        roots,
                        &mut work.facts,
                        source,
                        edition == Edition::OpenApi32,
                    )?
                } else {
                    roots.clone()
                };
                crate::form_description::effective_coding(
                    work.graph,
                    &items,
                    &mut work.facts,
                    source,
                    edition == Edition::OpenApi32,
                )?
                .0
                .is_some()
                    || rules.transfer.is_some()
            } else {
                false
            };
            if !coded {
                return plan_style(name, part, value, config, rules, out, work);
            }
            if value.kind() != ValueKind::Array
                || !config.explode
                || crate::array_format::needs_format(value, config)
            {
                return Err(located(
                    source,
                    Code::UnsupportedValue,
                    FormReason::ValueShape,
                ));
            }
        }
        if value.kind() == ValueKind::Array {
            let item = schema.and_then(|s| s.get("items"));
            let item_schemas = if styled.is_none() || multipart {
                rules.items(work)?
            } else {
                None
            };
            let separator = if edition == Edition::Swagger20 {
                let schema = schema.expect("declared Swagger form field");
                let Some(item) = item.as_ref().filter(|_| {
                    schema
                        .get("type")
                        .is_some_and(|v| v.as_str() == Some("array"))
                }) else {
                    return Err(schema.error(Code::InvalidDeclaration));
                };
                if item.get("type").is_some_and(|v| v.as_str() == Some("file")) {
                    return Err(item.error(Code::InvalidDeclaration));
                }
                let format = str_field(schema, "collectionFormat")?;
                match format.as_ref().and_then(Value::as_str).unwrap_or("csv") {
                    "multi" => None,
                    name => Some(
                        crate::prepare::collection_delimiter(name)
                            .ok_or_else(|| schema.error(Code::InvalidDeclaration))?,
                    ),
                }
            } else {
                None
            };
            if let Some(separator) = separator {
                plan_joined(name, part, value, Some(separator), rules, out, work)?;
            } else {
                for (index, value) in value.elements().unwrap().enumerate() {
                    work.visit()?;
                    // Each multi item is its own field occurrence.
                    if edition == Edition::Swagger20 {
                        if value.kind() == ValueKind::Array {
                            plan_joined(name, part, &value, None, rules, out, work)?;
                            continue;
                        }
                        swagger_empty(
                            schema.expect("declared Swagger form field"),
                            value.as_str() == Some(""),
                        )?;
                    }
                    let selection = item_schemas.as_ref().map(|s| s.at(index));
                    plan_item(
                        name,
                        part,
                        &Payload::Value(value),
                        Rules {
                            schema: item.as_ref(),
                            selection: selection.as_ref(),
                            ..rules
                        },
                        out,
                        work,
                    )
                    .map_err(|error| {
                        if styled.is_some()
                            && edition == Edition::OpenApi32
                            && matches!(
                                error.reason(),
                                Some(DiagnosticReason::ArrayFormatRequired { .. })
                            )
                        {
                            located(source, Code::UnsupportedValue, FormReason::ItemPair)
                        } else {
                            error
                        }
                    })?;
                }
            }
            return Ok(());
        }
    }
    plan_one(name, part, &part.payload, rules, out, work)
}
/// A Swagger 2.0 array as one field. Without a `separator`, `value` is an item under `multi`.
fn plan_joined<'a>(
    name: &str,
    part: &ReadyPart<'_>,
    value: &Value,
    separator: Option<&'static str>,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    use crate::prepare::{LegacyPart, join_legacy, write_legacy_item};
    let schema = rules.schema.expect("declared Swagger form field");
    if part.media.is_some() {
        return Err(located(
            rules.source,
            Code::InvalidSelection,
            FormReason::PartMediaMismatch,
        ));
    }
    let mut pieces = Vec::new();
    let mut write = |part: LegacyPart<'_>| {
        let piece = match part {
            LegacyPart::Separator(separator) => Piece::Separator(separator.as_bytes()),
            LegacyPart::Item(item) => {
                work.visit()?;
                Piece::Scalar(item.clone())
            }
        };
        piece.bytes()?;
        push_piece(&mut pieces, piece, work)
    };
    match separator {
        Some(separator) => join_legacy(value, schema, separator, &mut Vec::new(), &mut write)?,
        None => write_legacy_item(value, schema, &mut Vec::new(), &mut write)?,
    }
    // Only a single empty item joins to an empty field.
    if let [Piece::Scalar(only)] = pieces.as_slice() {
        swagger_empty(schema, only.as_str() == Some(""))?;
    }
    if pieces.is_empty() {
        return Ok(());
    }
    let media = work.text("text/plain")?;
    emit(name, part, Some(media), pieces, rules.multipart, out, work)
}
fn plan_item<'a>(
    name: &str,
    part: &ReadyPart<'_>,
    payload: &Payload<'a>,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    let edition32 = rules.edition == Edition::OpenApi32;
    if edition32 && let Payload::Value(value) = payload {
        if value.kind() == ValueKind::Null
            && rules.styled.is_some_and(crate::array_format::keeps_nulls)
        {
            return Err(value
                .error(Code::UnsupportedValue)
                .reasoned(DiagnosticReason::UnsupportedStyleValue));
        }
        if rules
            .styled
            .map_or(value.kind() == ValueKind::Null, |config| {
                crate::array_format::undefined(value, config)
            })
        {
            return Ok(());
        }
    }
    if edition32
        && rules.styled.is_none()
        && let Some(selection) = rules.selection
    {
        composition::types_in_common(work.graph, selection, &mut work.facts, rules.source)?;
    }
    let first = out.len();
    plan_one(name, part, payload, rules, out, work)?;
    if edition32 && rules.styled.is_some() && (out.len() != first + 1 || out[first].name != name) {
        return Err(located(
            rules.source,
            Code::UnsupportedValue,
            FormReason::ItemPair,
        ));
    }
    Ok(())
}

fn plan_style<'a>(
    name: &str,
    part: &ReadyPart<'_>,
    value: &Value,
    config: crate::style::Config,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    use crate::style::{Atom, Escape, Event};
    let mode = Escape::Style {
        reserved: config.reserved,
        path: false,
        cookie: false,
        protected: if rules.format == Some(crate::ArrayFormat::Comma)
            && crate::array_format::needs_format(value, config)
        {
            crate::style::Protection::Comma
        } else {
            config.protected(value)
        },
    };
    let mut emitted_name = String::new();
    let mut pieces = Vec::new();
    crate::array_format::walk(
        value,
        name,
        config,
        rules.source,
        rules.format,
        work.limits.form_metadata_bytes,
        &mut |event| {
            work.visit()?;
            match event {
                Event::Check => {}
                Event::Begin(name) => {
                    add(
                        &mut work.metadata,
                        name.len(),
                        work.limits.form_metadata_bytes,
                        LimitKind::FormMetadataBytes,
                    )?;
                    emitted_name = String::with_capacity(name.len());
                    for text in name.pieces() {
                        emitted_name.push_str(text);
                    }
                }
                Event::Atom(atom) => {
                    let piece = match atom {
                        Atom::Scalar(value) => scalar_piece(value, work.limits.body_bytes)?,
                        Atom::Json(value) => Piece::Json(value.clone()),
                        Atom::Delimiter(bytes) => Piece::Delimiter(bytes),
                        Atom::Separator(bytes) => Piece::Separator(bytes),
                        Atom::Key(key) => {
                            add(
                                &mut work.key_data,
                                key.len(),
                                work.limits.body_bytes,
                                LimitKind::BodyBytes,
                            )?;
                            // Form's accepted styles emit Key only for a member of
                            // this object. Keep the logical key-byte admission above
                            // even though its immutable ownership can now be shared.
                            Piece::Key(value.member_name_owner(key).expect("form style object key"))
                        }
                    };
                    push_piece(&mut pieces, piece, work)?;
                }
                Event::End => {
                    emit_named(
                        std::mem::take(&mut emitted_name),
                        part,
                        None,
                        std::mem::take(&mut pieces),
                        rules.multipart,
                        out,
                        work,
                    )?;
                    out.last_mut().unwrap().style = Some(mode);
                }
            }
            Ok(())
        },
    )
}

fn push_piece<'a>(
    pieces: &mut Vec<Piece<'a>>,
    piece: Piece<'a>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    work.visit()?;
    // At most one stored piece per charged visit.
    // Expanded fields commonly need exactly one piece per emission.
    reserve_admitted_with_initial(pieces, work.limits.form_work, 1);
    pieces.push(piece);
    Ok(())
}

// Call only after admitting the next element. Geometric growth keeps aggregate
// allocations linear; the configured ceiling caps unused reserved slots. Never
// trust a caller iterator's size hint or reserve the entire configured maximum.
pub(crate) fn reserve_admitted<T>(values: &mut Vec<T>, maximum: usize) {
    reserve_admitted_with_initial(values, maximum, 4);
}
fn reserve_admitted_with_initial<T>(values: &mut Vec<T>, maximum: usize, initial: usize) {
    debug_assert!(values.len() < maximum);
    if values.len() == values.capacity() {
        let capacity = values
            .capacity()
            .saturating_mul(2)
            .max(initial)
            .min(maximum);
        values.reserve_exact(capacity.saturating_sub(values.len()));
    }
}
// The codings a declared Content-Transfer-Encoding header names. RFC 7578 §4.8 allows a
// form-data part no other declared header but Content-Type, so the rest are left out unread.
fn transfer_header(
    encoding: Option<&Value>,
    multipart: bool,
    work: &mut Work<'_>,
) -> Result<Option<Vec<String>>, Diagnostic> {
    let Some(headers) = encoding
        .filter(|_| multipart)
        .and_then(|e| e.get("headers"))
    else {
        return Ok(None);
    };
    let mut transfer = None;
    for (name, header) in headers
        .members()
        .ok_or_else(|| headers.error(Code::InvalidDeclaration))?
    {
        work.visit()?;
        if !name.eq_ignore_ascii_case("content-transfer-encoding") {
            continue;
        }
        let header = work
            .declarations
            .resolve(work.graph, &header, crate::graph::ReferenceKind::Header)?
            .target;
        let mut choices = Vec::new();
        if let Some(schema) = header.get("schema") {
            let roots = SchemaSelection(vec![crate::graph::key(&schema)]);
            let crate::schema_facts::composition::Reading::Nodes(nodes) =
                crate::schema_facts::composition::read(work.graph, &roots, None, &mut work.facts)?
            else {
                unreachable!()
            };
            for node in nodes {
                let schema = work.graph.value(node);
                let values = if let Some(v) = schema.get("const") {
                    vec![v]
                } else if let Some(v) = schema.get("enum") {
                    v.elements()
                        .ok_or_else(|| v.error(Code::InvalidDeclaration))?
                        .collect()
                } else {
                    continue;
                };
                for v in values {
                    choices.push(
                        work.text(
                            v.as_str()
                                .ok_or_else(|| v.error(Code::InvalidDeclaration))?,
                        )?,
                    );
                }
            }
        }
        transfer = Some(choices);
    }
    Ok(transfer)
}
fn validate_part(
    part: &ReadyPart<'_>,
    schema: Option<&Value>,
    edition: Edition,
) -> Result<(), Diagnostic> {
    if let Some(s) = schema
        && edition == Edition::Swagger20
    {
        let file = s.get("type").is_some_and(|v| v.as_str() == Some("file"));
        if file && !matches!(part.payload, Payload::Bytes(_)) {
            return Err(located(s, Code::UnsupportedValue, FormReason::ValueShape));
        }
        // Zero octets for a file field are an empty file. Any other field
        // sends them as an empty value, like an empty string.
        let empty = match &part.payload {
            Payload::Value(v) => v.as_str() == Some(""),
            Payload::Bytes(b) => !file && b.bytes().is_empty(),
            Payload::Parts(_) | Payload::Fields(_) | Payload::Items(_) => false,
        };
        swagger_empty(s, empty)?;
    }
    Ok(())
}
/// Swagger 2.0 §6.4.9 permits an empty formData value only when the field's own
/// declaration sets allowEmptyValue. The flag is read first, so a malformed one
/// refuses every value.
fn swagger_empty(declaration: &Value, empty: bool) -> Result<(), Diagnostic> {
    if !bool_field(declaration, "allowEmptyValue", false)? && empty {
        return Err(located(
            declaration,
            Code::UnsupportedValue,
            FormReason::ValueShape,
        ));
    }
    Ok(())
}
fn plan_one<'a>(
    name: &str,
    part: &ReadyPart<'_>,
    payload: &Payload<'a>,
    rules: Rules<'_>,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    let Rules {
        schema,
        selection,
        styled,
        source,
        edition,
        multipart,
        ..
    } = rules;
    work.visit()?;
    validate_part(part, schema, edition)?;
    let mut coding = None;
    if let Some(selection) = selection {
        coding = crate::form_description::effective_coding(
            work.graph,
            selection,
            &mut work.facts,
            source,
            edition == Edition::OpenApi32,
        )?
        .0;
    }
    if let Some(choices) = rules.transfer {
        if let Some(active) = &coding {
            if !choices.is_empty() && !choices.iter().any(|c| c.eq_ignore_ascii_case(active)) {
                return Err(located(
                    source,
                    Code::InvalidDeclaration,
                    FormReason::UnsupportedCoding,
                ));
            }
        } else if let [only] = choices.as_slice() {
            coding = Some(only.clone());
        }
    }
    if styled.is_none()
        && matches!(payload, Payload::Value(v) if v.kind() == ValueKind::Null)
        && part.media.is_none()
        && part.filename.is_none()
        && !rules.whole
    {
        return Ok(());
    }
    if styled.is_some() && part.media.is_some() {
        return Err(located(
            source,
            Code::InvalidSelection,
            FormReason::PartMediaMismatch,
        ));
    }
    if coding.is_none()
        && let (Some(config), Payload::Value(value)) = (styled, payload)
    {
        return plan_style(name, part, value, config, rules, out, work);
    }
    let mut content_type = if styled.is_some() {
        "text/plain".to_owned()
    } else if let Some(media) = choose_part_media(
        part.media.as_deref(),
        payload,
        rules,
        work,
        coding.is_some(),
    )? {
        media
    } else if rules.whole {
        return Err(located(
            source,
            Code::UnsupportedValue,
            FormReason::ValueShape,
        ));
    } else {
        return Ok(());
    };
    // A style serializes values; OAS gives a file no style serialization.
    if multipart && styled.is_some() && part.filename.is_some() {
        return Err(located(
            source,
            Code::InvalidSelection,
            FormReason::ValueShape,
        ));
    }
    let parsed = crate::prepare::parse_media(&content_type, false)?;
    let identity = multipart
        && coding.as_ref().is_some_and(|c| {
            ["7bit", "8bit", "binary"]
                .iter()
                .any(|v| c.eq_ignore_ascii_case(v))
        });
    let charset = parsed.parameter("charset");
    // US-ASCII text has the same bytes in UTF-8, and so has encoded text.
    let us_ascii = charset.is_some_and(|v| v == "us-ascii")
        && multipart
        && parsed.essence.starts_with("text/")
        && !parsed.is_json();
    if !us_ascii && charset.is_some_and(|v| v != "utf-8") {
        return Err(located(
            source,
            Code::UnsupportedMedia,
            FormReason::UnsupportedCoding,
        ));
    }
    if edition == Edition::OpenApi32
        && styled.is_none()
        && coding.is_none()
        && let Some(piece) = parts::nested(payload, &parsed, rules, work)?
    {
        if let Piece::Multipart { boundary, .. } = &piece {
            content_type += &work.text(&format!("; boundary={boundary}"))?;
        }
        return emit(
            name,
            part,
            Some(content_type),
            vec![piece],
            multipart,
            out,
            work,
        );
    }
    if parsed.essence.starts_with("multipart/") {
        return Err(located(
            source,
            Code::UnsupportedMedia,
            FormReason::StructuredMultipart,
        ));
    }
    let binary_media = !parsed.is_json() && !parsed.essence.starts_with("text/");
    let mut transfer = None;
    let piece = match payload {
        Payload::Parts(_) | Payload::Fields(_) | Payload::Items(_) => {
            return Err(located(
                source,
                Code::UnsupportedValue,
                FormReason::ValueShape,
            ));
        }
        Payload::Value(v) if coding.is_some() => {
            use base64::Engine;
            let coding = coding.as_deref().unwrap();
            if coding.is_empty() || !coding.bytes().all(crate::prepare::token) {
                return Err(located(
                    source,
                    Code::InvalidDeclaration,
                    FormReason::UnsupportedCoding,
                ));
            }
            let text = v
                .as_str()
                .ok_or_else(|| located(source, Code::UnsupportedValue, FormReason::ValueShape))?;
            if identity {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .map_err(|_| located(source, Code::UnsupportedValue, FormReason::ValueShape))?;
                Piece::Bytes(AdmittedBytes::Owned(Arc::new(bytes)))
            } else {
                if multipart {
                    transfer = Some(work.text(coding)?);
                }
                Piece::Scalar(v.clone())
            }
        }
        Payload::Bytes(_) if coding.is_some() && !identity => {
            return Err(located(
                source,
                Code::UnsupportedValue,
                FormReason::ValueShape,
            ));
        }
        Payload::Bytes(b) => {
            if !multipart {
                if parsed.essence == "application/octet-stream" {
                    return Err(located(
                        source,
                        Code::UnsupportedMedia,
                        FormReason::UnsupportedCoding,
                    ));
                }
                std::str::from_utf8(b.bytes())
                    .map_err(|_| located(source, Code::UnsupportedValue, FormReason::ValueShape))?;
            }
            Piece::Bytes(b.clone())
        }
        Payload::Value(v) if parsed.is_json() => Piece::Json(v.clone()),
        Payload::Value(v) if parsed.essence.starts_with("text/") => {
            let piece = scalar_piece(v, work.limits.body_bytes)?;
            // RFC 2046 §4.1.2 reads text without a charset as US-ASCII. RFC 7578 §5.1.2 has
            // form data use UTF-8 instead. RFC 7303 §9.2 and §9.4 give the XML types a charset.
            if !piece.bytes()?.is_ascii() && rules.unnamed && parsed.parameter("charset").is_none()
            {
                if !matches!(
                    parsed.essence.as_str(),
                    "text/plain" | "text/xml" | "text/xml-external-parsed-entity"
                ) {
                    return Err(located(
                        source,
                        Code::UnsupportedValue,
                        FormReason::UnsupportedCoding,
                    ));
                }
                content_type += &work.text("; charset=utf-8")?;
            }
            piece
        }
        Payload::Value(v) if binary_media && v.as_str().is_some() => {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(v.as_str().unwrap())
                .map_err(|_| located(source, Code::UnsupportedValue, FormReason::ValueShape))?;
            if multipart {
                Piece::Bytes(AdmittedBytes::Owned(Arc::new(bytes)))
            } else {
                Piece::Scalar(v.clone())
            }
        }
        Payload::Value(_) => {
            return Err(located(
                source,
                Code::UnsupportedMedia,
                FormReason::ValueShape,
            ));
        }
    };
    if us_ascii && !piece.bytes()?.is_ascii() {
        return Err(located(
            source,
            Code::UnsupportedValue,
            FormReason::UnsupportedCoding,
        ));
    }
    if styled.is_some_and(|config| config.style != crate::style::Style::Form) {
        return Err(source
            .error(Code::UnsupportedValue)
            .reasoned(DiagnosticReason::UnsupportedStyleCombination));
    }
    let media = styled.is_none().then_some(content_type);
    emit(name, part, media, vec![piece], multipart, out, work)?;
    let emission = out.last_mut().unwrap();
    if multipart
        && matches!(payload, Payload::Value(_))
        && binary_media
        && emission.filename.is_none()
        && !rules.unnamed
        && !rules.nested
    {
        emission.filename = Some(work.text("blob")?);
    }
    if transfer.is_some() {
        emission.transfer = transfer;
    }
    if let Some(config) = styled {
        out.last_mut().unwrap().style = Some(crate::style::Escape::Style {
            reserved: config.reserved,
            path: false,
            cookie: false,
            protected: crate::style::Protection::None,
        });
    }
    Ok(())
}
/// Split at unquoted commas. The media parser validates each complete entry.
fn media_entries(text: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    text.split(move |ch| {
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if !quoted && ch == ',' {
            return true;
        }
        false
    })
}
/// The part's media. None is a null value whose media no declaration decides; it
/// is sent as no part, the omission OAS 3.1.2 §4.8.15.1.1 describes for nulls.
fn choose_part_media(
    elected: Option<&str>,
    payload: &Payload<'_>,
    rules: Rules<'_>,
    work: &mut Work<'_>,
    coded: bool,
) -> Result<Option<String>, Diagnostic> {
    let Rules {
        schema,
        selection,
        encoding,
        source,
        edition,
        ..
    } = rules;
    let declared = encoding.and_then(|e| e.get("contentType"));
    let default;
    let text = if let Some(v) = &declared {
        v.as_str()
            .ok_or_else(|| v.error(Code::InvalidDeclaration))?
    } else if coded {
        // The coding decides the default, but not for a value that the types leave none.
        if edition != Edition::OpenApi32
            && let Some(selection) = selection
        {
            let (graph, facts) = (work.graph, &mut work.facts);
            crate::form_description::coded_types(graph, selection, facts, source, edition)?;
        }
        "application/octet-stream"
    } else if let Some(selection) = selection {
        let types =
            crate::form_description::default_media(work.graph, selection, &mut work.facts, source)?
                .0;
        // No declared type decides, so the value's JSON type takes OAS's row;
        // bytes have none and keep application/octet-stream.
        let Some(media) = types.or_else(|| payload.default_media()) else {
            return Ok(None);
        };
        default = media;
        default
    } else {
        let s = schema;
        if s.is_some_and(|s| {
            ["$ref", "$dynamicRef", "allOf", "anyOf", "oneOf", "if"]
                .iter()
                .any(|k| s.get(k).is_some())
        }) {
            return Err(located(
                s.unwrap(),
                Code::UnsupportedMedia,
                FormReason::UnresolvedShape,
            ));
        }
        let ty = s.and_then(|s| s.get("type"));
        let format = s.and_then(|s| s.get("format"));
        default = match ty.as_ref().and_then(Value::as_str) {
            Some("file") if edition == Edition::Swagger20 => "application/octet-stream",
            Some("string")
                if edition == Edition::OpenApi30
                    && format
                        .as_ref()
                        .is_some_and(|f| matches!(f.as_str(), Some("binary" | "byte"))) =>
            {
                "application/octet-stream"
            }
            Some("string" | "number" | "integer" | "boolean") => "text/plain",
            Some("object" | "array") => "application/json",
            None if ty.is_none() && matches!(edition, Edition::OpenApi31 | Edition::OpenApi32) => {
                "application/octet-stream"
            }
            _ => {
                return Err(located(
                    s.unwrap_or(source),
                    Code::UnsupportedMedia,
                    FormReason::UnresolvedShape,
                ));
            }
        };
        default
    };
    // Bound declaration parsing allocations before parsing/copying. This is a
    // temporary-size admission; emitted effective media is charged below.
    if text.len() > work.limits.form_metadata_bytes {
        return Err(declared
            .as_ref()
            .unwrap_or(source)
            .locate(Diagnostic::limited(
                LimitKind::FormMetadataBytes,
                work.limits.form_metadata_bytes,
                text.len(),
            )));
    }
    // Every inferred default is a single concrete media type. Only a
    // declaration or a caller election needs media-list and range matching.
    if declared.is_none() && elected.is_none() {
        work.visit()?;
        return work.text(text).map(Some);
    }
    let mut entries = Vec::new();
    for entry in media_entries(text) {
        work.visit()?;
        entries.push(entry);
    }
    let chosen = if let Some(elected) = elected {
        let selected = crate::prepare::parse_media(elected, false)?;
        let mut found = false;
        for entry in &entries {
            work.visit()?;
            let key = crate::prepare::parse_media(entry, true)?;
            found |= crate::prepare::media_matches(&key, &selected).is_some();
        }
        if !found {
            return Err(located(
                declared.as_ref().unwrap_or(source),
                Code::InvalidSelection,
                FormReason::PartMediaMismatch,
            ));
        }
        elected.trim()
    } else {
        let mut first = None;
        let mut compatible = entries.len() == 1 || !rules.multipart;
        for entry in &entries {
            let key = crate::prepare::parse_media(entry, true)?;
            let charset = key
                .parameter("charset")
                .is_none_or(|charset| charset == "utf-8");
            let codec = (
                charset,
                coded,
                !coded && key.is_json(),
                !coded && key.essence.starts_with("text/"),
            );
            compatible &= !key.essence.contains('*') && *first.get_or_insert(codec) == codec;
        }
        if !compatible {
            return Err(located(
                declared.as_ref().unwrap_or(source),
                Code::AmbiguousSelection,
                FormReason::PartMediaRequired,
            ));
        }
        entries[0].trim()
    };
    work.text(chosen).map(Some)
}
fn emit<'a>(
    name: &str,
    part: &ReadyPart<'_>,
    media: Option<String>,
    pieces: Vec<Piece<'a>>,
    multipart: bool,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    let name = work.text(name)?;
    emit_named(name, part, media, pieces, multipart, out, work)
}
fn emit_named<'a>(
    name: String,
    part: &ReadyPart<'_>,
    media: Option<String>,
    pieces: Vec<Piece<'a>>,
    multipart: bool,
    out: &mut Vec<Emission<'a>>,
    work: &mut Work<'_>,
) -> Result<(), Diagnostic> {
    // The outer field and all of its nested pairs share a single ceiling.
    add(
        &mut work.emitted,
        1,
        work.limits.form_parts,
        LimitKind::FormParts,
    )?;
    if !multipart && part.filename.is_some() {
        return Err(refusal(Code::UnsupportedValue, FormReason::ValueShape));
    }
    if let Some(filename) = &part.filename {
        add(
            &mut work.metadata,
            filename.len(),
            work.limits.form_metadata_bytes,
            LimitKind::FormMetadataBytes,
        )?;
    }
    if multipart {
        for metadata in std::iter::once(name.as_str()).chain(part.filename.as_deref()) {
            if metadata.bytes().any(|b| b < 32 || b == 127) {
                return Err(refusal(Code::InvalidHeader, FormReason::InvalidMetadata));
            }
        }
        if part.filename.as_deref().is_some_and(|name| !escaped(name)) {
            return Err(refusal(Code::InvalidHeader, FormReason::InvalidMetadata));
        }
    }
    reserve_admitted(out, work.limits.form_parts);
    out.push(Emission {
        unnamed: false,
        headers: Vec::new(),
        name,
        filename: part.filename.as_deref().map(str::to_owned),
        media,
        pieces,
        transfer: None,
        style: None,
    });
    Ok(())
}

/// Whether text can stand in a quoted string as it is: each `\` escapes a `"` or a `\`, and
/// each `"` is escaped (RFC 2045 §5.1). OAS 3.1.2 Appendix C has users "provide names and data
/// with any escaping necessary for conformance with RFC7578 already applied".
fn escaped(text: &str) -> bool {
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'"' || b == b'\\' && !matches!(bytes.next(), Some(b'"' | b'\\')) {
            return false;
        }
    }
    true
}

// Count, collision scan and final write run the same bounded byte traversal.
// No fully encoded per-part buffers or encoded URL strings are allocated.
enum Sink<'a> {
    Count,
    Scan {
        needle: &'a [u8],
        fallback: &'a [usize],
        matched: usize,
        found: bool,
    },
    Output(&'a mut Vec<u8>),
}
struct Writer<'a, 'b> {
    sink: Sink<'a>,
    count: usize,
    maximum: usize,
    cancel: &'b Cancellation,
    work: &'b mut usize,
    maximum_work: usize,
    /// Writing a form that is one value of another form, which encodes it again.
    inside_form: bool,
}
impl Writer<'_, '_> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), Diagnostic> {
        if self.inside_form {
            return crate::style::encode(bytes, crate::style::Escape::FormContent, &mut |chunk| {
                self.write(chunk)
            });
        }
        self.write(bytes)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), Diagnostic> {
        add(
            &mut self.count,
            bytes.len(),
            self.maximum,
            LimitKind::BodyBytes,
        )?;
        for chunk in bytes.chunks(4096) {
            self.cancel.check()?;
            add(self.work, 1, self.maximum_work, LimitKind::FormWork)?;
            match &mut self.sink {
                Sink::Count => {}
                Sink::Output(out) => out.extend_from_slice(chunk),
                Sink::Scan {
                    needle,
                    fallback,
                    matched,
                    found,
                } => {
                    for &b in chunk {
                        while *matched > 0 && b != needle[*matched] {
                            *matched = fallback[*matched - 1];
                        }
                        if b == needle[*matched] {
                            *matched += 1;
                            if *matched == needle.len() {
                                *found = true;
                                *matched = fallback[*matched - 1];
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn encoded(&mut self, bytes: &[u8], mode: crate::style::Escape) -> Result<(), Diagnostic> {
        crate::style::encode(bytes, mode, &mut |chunk| self.put(chunk))
    }
    fn quoted(&mut self, text: &str) -> Result<(), Diagnostic> {
        let mut start = 0;
        for (i, b) in text.bytes().enumerate() {
            if b == b'"' || b == b'\\' {
                self.put(&text.as_bytes()[start..i])?;
                self.put(b"\\")?;
                self.put(&[b])?;
                start = i + 1;
            }
        }
        self.put(&text.as_bytes()[start..])
    }
}
fn part_bytes(e: &Emission<'_>, writer: &mut Writer<'_, '_>) -> Result<(), Diagnostic> {
    if !e.unnamed {
        writer.put(b"Content-Disposition: form-data; name=\"")?;
        writer.quoted(&e.name)?;
        writer.put(b"\"")?;
        if let Some(filename) = &e.filename {
            writer.put(b"; filename=\"")?;
            writer.put(filename.as_bytes())?;
            writer.put(b"\"")?;
        }
    }
    if let Some(media) = &e.media {
        // An unnamed part starts with this field, and always has one.
        writer.put(if e.unnamed {
            b"Content-Type: "
        } else {
            b"\r\nContent-Type: "
        })?;
        writer.put(media.as_bytes())?;
    }
    if let Some(coding) = &e.transfer {
        writer.put(b"\r\nContent-Transfer-Encoding: ")?;
        writer.put(coding.as_bytes())?;
    }
    for (name, value) in &e.headers {
        writer.put(b"\r\n")?;
        writer.put(name.as_bytes())?;
        writer.put(b": ")?;
        writer.put(value.as_bytes())?;
    }
    writer.put(b"\r\n\r\n")?;
    for piece in &e.pieces {
        match piece {
            Piece::Form(pairs) => write_body(pairs, None, writer)?,
            Piece::Multipart { parts, boundary } => write_body(parts, Some(boundary), writer)?,
            _ => writer.put(piece.bytes()?)?,
        }
    }
    Ok(())
}
fn write_body(
    parts: &[Emission<'_>],
    boundary: Option<&str>,
    writer: &mut Writer<'_, '_>,
) -> Result<(), Diagnostic> {
    if let Some(boundary) = boundary {
        for part in parts {
            writer.put(b"--")?;
            writer.put(boundary.as_bytes())?;
            writer.put(b"\r\n")?;
            part_bytes(part, writer)?;
            writer.put(b"\r\n")?;
        }
        writer.put(b"--")?;
        writer.put(boundary.as_bytes())?;
        writer.put(b"--\r\n")?;
    } else {
        for (i, part) in parts.iter().enumerate() {
            if i != 0 {
                writer.put(b"&")?;
            }
            writer.encoded(
                part.name.as_bytes(),
                part.style
                    .map_or(crate::style::Escape::FormContent, |mode| mode.name()),
            )?;
            writer.put(b"=")?;
            for piece in &part.pieces {
                if let Piece::Form(pairs) = piece {
                    writer.inside_form = true;
                    write_body(pairs, None, writer)?;
                    writer.inside_form = false;
                    continue;
                }
                let mode = match (part.style, piece) {
                    (Some(_), Piece::Separator(_)) => crate::style::Escape::Literal,
                    (Some(mode), Piece::Key(_)) => mode.name(),
                    (Some(mode), Piece::Delimiter(bytes)) => mode.delimiter(bytes),
                    (Some(mode), _) => mode,
                    (None, _) => crate::style::Escape::FormContent,
                };
                writer.encoded(piece.bytes()?, mode)?;
            }
        }
    }
    Ok(())
}
// The generated boundary is nonempty and at most 70 bytes. A fixed-size KMP
// table preserves overlapping matches across every Writer call and chunk without
// a payload-sized buffer or rescanning an arbitrarily long prefix.
fn boundary_fallback(needle: &[u8]) -> [usize; 70] {
    assert!(!needle.is_empty() && needle.len() <= 70);
    let mut fallback = [0; 70];
    let mut matched = 0;
    for i in 1..needle.len() {
        while matched > 0 && needle[i] != needle[matched] {
            matched = fallback[matched - 1];
        }
        if needle[i] == needle[matched] {
            matched += 1;
        }
        fallback[i] = matched;
    }
    fallback
}

fn select_boundary(
    parts: &[Emission<'_>],
    inner: bool,
    work: &mut Work<'_>,
) -> Result<String, Diagnostic> {
    let mut chosen = None;
    for attempt in 0..work.limits.boundary_attempts {
        work.visit()?;
        let candidate = format!(
            "openapi-{}-{attempt:016x}",
            if inner { "inner" } else { "boundary" }
        );
        let fallback = boundary_fallback(candidate.as_bytes());
        let mut scan = work.writer(Sink::Scan {
            needle: candidate.as_bytes(),
            fallback: &fallback,
            matched: 0,
            found: false,
        });
        for part in parts {
            part_bytes(part, &mut scan)?;
            scan.put(b"\r\n")?;
        }
        if matches!(scan.sink, Sink::Scan { found: false, .. }) {
            chosen = Some(candidate);
            break;
        }
    }
    chosen.ok_or_else(|| {
        Diagnostic::limited(
            LimitKind::BoundaryAttempts,
            work.limits.boundary_attempts,
            work.limits.boundary_attempts.saturating_add(1),
        )
    })
}

fn finish(
    parts: Vec<Emission<'_>>,
    selected: &str,
    multipart: bool,
    work: &mut Work<'_>,
) -> Result<(Arc<[u8]>, String), Diagnostic> {
    // RFC 2046 §5.1.1 requires at least one body part.
    if multipart && parts.is_empty() {
        return Err(refusal(Code::UnsupportedValue, FormReason::EmptyMultipart)
            .contextual(DiagnosticContext::Body));
    }
    let boundary = if multipart {
        Some(select_boundary(&parts, false, work)?)
    } else {
        None
    };
    let mut count = work.writer(Sink::Count);
    write_body(&parts, boundary.as_deref(), &mut count)?;
    let length = count.count;
    work.cancel.check()?;
    let mut bytes = Vec::with_capacity(length);
    let mut writer = work.writer(Sink::Output(&mut bytes));
    write_body(&parts, boundary.as_deref(), &mut writer)?;
    // The immutable output needs only the emitted bytes. Release the encoding
    // plan before converting the Vec into an Arc (which temporarily owns both
    // byte buffers), rather than keeping every part's metadata alive at that peak.
    drop(parts);
    let media = match boundary {
        Some(b) => format!("{selected}; boundary={b}"),
        None => selected.into(),
    };
    Ok((Arc::from(bytes), media))
}

/// Use the same style applicability and default-media/coding facts as preparation.
/// No payload is inspected here and no codec support is asserted.
#[allow(clippy::too_many_arguments)]
pub(crate) fn describe_representation(
    graph: &crate::graph::Graph,
    selection: &SchemaSelection,
    legacy: Option<&Value>,
    encoding: Option<&Value>,
    source: &Value,
    edition: Edition,
    multipart: bool,
    work: &mut crate::prepare::DescriptorWork<'_>,
    facts: &mut FactWork<'_>,
) -> Result<crate::inspect::FormRepresentationDescription, Diagnostic> {
    if style(encoding, edition, multipart)?.is_some() {
        return Ok(crate::inspect::FormRepresentationDescription {
            media_types: vec![work.text(source, "text/plain")?],
            content_encoding: None,
            sources: Vec::new(),
        });
    }
    let mut sources = Vec::new();
    let mut record = |sites: Vec<crate::graph::NodeKey>,
                      work: &mut crate::prepare::DescriptorWork<'_>|
     -> Result<(), Diagnostic> {
        for node in sites {
            let value = graph.value(node);
            work.entry(&value)?;
            sources.push(value.diagnostic_position());
        }
        Ok(())
    };
    let coding = if edition == Edition::Swagger20 {
        None
    } else {
        let (coding, sites) = crate::form_description::effective_coding(
            graph,
            selection,
            facts,
            source,
            edition == Edition::OpenApi32,
        )?;
        record(sites, work)?;
        coding.map(|s| work.text(source, &s)).transpose()?
    };
    let declared = encoding.and_then(|e| e.get("contentType"));
    let default;
    let text = if let Some(declared) = &declared {
        declared
            .as_str()
            .ok_or_else(|| declared.error(Code::InvalidDeclaration))?
    } else if edition == Edition::Swagger20 {
        let schema = legacy.ok_or_else(|| source.error(Code::InvalidDeclaration))?;
        default = match schema
            .get("type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref()
        {
            Some("file") => "application/octet-stream",
            Some("string" | "number" | "integer" | "boolean") => "text/plain",
            Some("array") => "text/plain",
            _ => return Err(schema.error(Code::UnsupportedMedia)),
        };
        default
    } else {
        let (media, sites) =
            crate::form_description::default_media(graph, selection, facts, source)?;
        record(sites, work)?;
        // No declared type decides: preparation chooses by the supplied value.
        let Some(media) = media else {
            return Ok(crate::inspect::FormRepresentationDescription {
                media_types: Vec::new(),
                content_encoding: coding,
                sources,
            });
        };
        default = media;
        default
    };
    // Admit the complete declaration before scanning, parsing or copying entries.
    let text = work.text(declared.as_ref().unwrap_or(source), text)?;
    let mut entries = Vec::new();
    for _ in text.as_bytes().chunks(8192) {
        work.declaration(source)?;
    }
    for entry in media_entries(&text) {
        work.declaration(source)?;
        crate::prepare::parse_media(entry, true)?;
        entries.push(work.text(source, entry.trim())?);
    }
    Ok(crate::inspect::FormRepresentationDescription {
        media_types: entries,
        content_encoding: coding,
        sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_lowering_cancels_before_entries_and_releases_partial_owners() {
        let value = crate::exact::Value::parse(br#""x""#, Limits::default())
            .unwrap()
            .root();
        let cancel = Cancellation::default();
        cancel.cancel();
        let mut calls = 0;
        let result = FormField::exact("p", value.clone()).lower(
            &mut |argument| {
                calls += 1;
                argument
            },
            &cancel,
        );
        assert!(matches!(result, Err(e) if e.code() == Code::Cancelled));
        assert_eq!(calls, 0);

        let bytes: Arc<[u8]> = Arc::from([0, 255]);
        let parts = [
            Part::bytes(bytes.clone()),
            Part::value(value.clone()),
            Part::bytes(bytes.clone()),
        ];
        let owners = Arc::strong_count(&bytes);
        let cancel = Cancellation::default();
        let result = FormField::parts("p", &parts).lower(
            &mut |argument| {
                calls += 1;
                cancel.cancel();
                argument
            },
            &cancel,
        );
        assert!(matches!(result, Err(e) if e.code() == Code::Cancelled));
        assert_eq!(calls, 1);
        assert_eq!(Arc::strong_count(&bytes), owners);

        // Four logical part values preserve the original traversal witness:
        // cancellation after the second conversion must stop before the third.
        let parts = [
            Part::value(value.clone()),
            Part::value(value.clone()),
            Part::value(value.clone()),
            Part::value(value),
        ];
        let cancel = Cancellation::default();
        calls = 0;
        let result = FormField::parts("p", &parts).lower(
            &mut |argument| {
                calls += 1;
                if calls == 2 {
                    cancel.cancel();
                }
                argument
            },
            &cancel,
        );
        assert!(matches!(result, Err(e) if e.code() == Code::Cancelled));
        assert_eq!(calls, 2);
    }
    #[test]
    fn piece_growth_admits_before_reserving_and_releases_payload_owners() {
        let document = crate::Document::parse(
            br#"{"openapi":"3.2.1","paths":{}}"#,
            None,
            Limits::default(),
        )
        .unwrap();
        for maximum in [65, 0, 1, 2, 3, 4, 5, 8, 9] {
            let limits = Limits {
                form_work: maximum,
                ..Limits::default()
            };
            let cancel = Cancellation::default();
            let mut work = Work {
                graph: &document.0.graph,
                declarations: crate::prepare::DescriptorWork::new(&limits),
                limits: &limits,
                cancel: &cancel,
                visits: 0,
                emitted: 0,
                metadata: 0,
                key_data: 0,
                facts: FactWork::new(&limits, &cancel),
            };
            let bytes: Arc<[u8]> = Arc::from(b"payload".as_slice());
            let owner = Arc::downgrade(&bytes);
            let mut pieces = Vec::new();
            let mut reserved = 0;
            for _ in 0..maximum {
                let previous = pieces.capacity();
                push_piece(
                    &mut pieces,
                    Piece::Bytes(AdmittedBytes::Shared(bytes.clone())),
                    &mut work,
                )
                .unwrap();
                if pieces.capacity() != previous {
                    reserved += pieces.capacity();
                }
                assert!(pieces.capacity() <= maximum);
                if pieces.len() == 1 {
                    eprintln!(
                        "first piece: size={} capacity={}",
                        std::mem::size_of::<Piece<'_>>(),
                        pieces.capacity()
                    );
                    assert_eq!(pieces.capacity(), 1);
                }
                assert!(pieces.capacity() <= pieces.len().next_power_of_two());
            }
            // Cumulative requested slots remain linear across all growth steps.
            assert!(reserved <= 4 * maximum);
            let before = (pieces.len(), pieces.capacity(), Arc::strong_count(&bytes));
            let error = push_piece(
                &mut pieces,
                Piece::Bytes(AdmittedBytes::Shared(bytes.clone())),
                &mut work,
            )
            .unwrap_err();
            assert!(matches!(
                error.reason(),
                Some(DiagnosticReason::Limit {
                    kind: LimitKind::FormWork,
                    ..
                })
            ));
            assert_eq!(
                before,
                (pieces.len(), pieces.capacity(), Arc::strong_count(&bytes))
            );
            // Cancellation likewise cannot reserve or retain the rejected piece.
            work.visits = 0;
            cancel.cancel();
            assert_eq!(
                push_piece(
                    &mut pieces,
                    Piece::Bytes(AdmittedBytes::Shared(bytes.clone())),
                    &mut work
                )
                .unwrap_err()
                .code(),
                Code::Cancelled
            );
            assert_eq!(
                before,
                (pieces.len(), pieces.capacity(), Arc::strong_count(&bytes))
            );
            drop(bytes);
            assert_eq!(owner.upgrade().is_some(), maximum > 0);
            drop(pieces);
            assert!(owner.upgrade().is_none());
        }
        // Other admitted vectors retain their existing initial growth policy.
        let mut emissions: Vec<Emission<'_>> = Vec::new();
        reserve_admitted(&mut emissions, 65);
        assert_eq!(emissions.capacity(), 4);
    }

    fn collision_body(value: Value, attempts: usize) -> Result<(Arc<[u8]>, String), Diagnostic> {
        let limits = Limits {
            boundary_attempts: attempts,
            ..Limits::default()
        };
        let cancel = Cancellation::default();
        let document = crate::Document::parse(
            br#"{"openapi":"3.2.1","paths":{}}"#,
            None,
            Limits::default(),
        )
        .unwrap();
        let mut work = Work {
            graph: &document.0.graph,
            declarations: crate::prepare::DescriptorWork::new(&limits),
            limits: &limits,
            cancel: &cancel,
            visits: 0,
            emitted: 0,
            metadata: 0,
            key_data: 0,
            facts: FactWork::new(&limits, &cancel),
        };
        finish(
            vec![Emission {
                name: "x".into(),
                filename: None,
                media: Some("text/plain".into()),
                pieces: vec![Piece::Scalar(value)],
                transfer: None,
                style: None,
                unnamed: false,
                headers: Vec::new(),
            }],
            "multipart/form-data",
            true,
            &mut work,
        )
    }
    #[test]
    fn boundaries_retry_collisions_in_decoded_material_and_bound_attempts() {
        // Authored JSON has an escape; the decoded part contains the candidate.
        let exact = crate::exact::Value::parse(
            br#""\u006fpenapi-boundary-0000000000000000""#,
            Limits::default(),
        )
        .unwrap();
        assert!(!exact.root().raw().contains("openapi-boundary"));
        let (body, media) = collision_body(exact.root(), 2).unwrap();
        assert!(media.ends_with("openapi-boundary-0000000000000001"));
        assert!(
            String::from_utf8_lossy(&body)
                .contains("\r\n\r\nopenapi-boundary-0000000000000000\r\n")
        );
        let error = collision_body(exact.root(), 1).unwrap_err();
        assert!(matches!(
            error.reason(),
            Some(DiagnosticReason::Limit {
                kind: LimitKind::BoundaryAttempts,
                ..
            })
        ));
        let both = crate::exact::Value::parse(
            br#""openapi-boundary-0000000000000000 openapi-boundary-0000000000000001""#,
            Limits::default(),
        )
        .unwrap();
        assert!(collision_body(both.root(), 2).is_err());
        assert!(collision_body(both.root(), 0).is_err());
    }
    #[test]
    fn collision_scanner_tracks_candidates_across_payload_piece_and_chunk_edges() {
        let needle = b"openapi-boundary-0000000000000000";
        let fallback = boundary_fallback(needle);
        let cancellation = Cancellation::default();
        let mut work = 0;
        let mut scanner = Writer {
            sink: Sink::Scan {
                needle,
                fallback: &fallback,
                matched: 0,
                found: false,
            },
            count: 0,
            maximum: 8192,
            cancel: &cancellation,
            work: &mut work,
            maximum_work: 100,
            inside_form: false,
        };
        scanner.put(&vec![b'x'; 4090]).unwrap();
        scanner.put(&needle[..15]).unwrap();
        scanner.put(&needle[15..]).unwrap();
        assert!(matches!(scanner.sink, Sink::Scan { found: true, .. }));
    }

    fn scans(needle: &[u8], bytes: &[u8], split: usize) -> bool {
        let fallback = boundary_fallback(needle);
        let cancellation = Cancellation::default();
        let mut work = 0;
        let mut scanner = Writer {
            sink: Sink::Scan {
                needle,
                fallback: &fallback,
                matched: 0,
                found: false,
            },
            count: 0,
            maximum: usize::MAX,
            cancel: &cancellation,
            work: &mut work,
            maximum_work: usize::MAX,
            inside_form: false,
        };
        scanner.put(&bytes[..split]).unwrap();
        scanner.put(&bytes[split..]).unwrap();
        matches!(scanner.sink, Sink::Scan { found: true, .. })
    }

    #[test]
    fn boundary_overlap_is_rejected_before_emission() {
        let value = crate::exact::Value::parse(
            br#""openapi-bopenapi-boundary-0000000000000000""#,
            Limits::default(),
        )
        .unwrap();
        let (_, media) = collision_body(value.root(), 2).unwrap();
        assert!(media.ends_with("openapi-boundary-0000000000000001"));
        assert!(matches!(
            collision_body(value.root(), 1).unwrap_err().reason(),
            Some(DiagnosticReason::Limit {
                kind: LimitKind::BoundaryAttempts,
                ..
            })
        ));

        let needle = b"openapi-boundary-0000000000000000";
        // Move the overlap and full occurrence across the writer's 4096-byte
        // boundary, and split every byte around both prefixes between calls.
        for padding in 4080..4100 {
            let mut bytes = vec![b'x'; padding];
            bytes.extend_from_slice(b"openapi-b");
            bytes.extend_from_slice(needle);
            for split in padding..=bytes.len() {
                assert!(scans(needle, &bytes, split));
            }
        }
    }

    #[test]
    fn scanner_agrees_with_independent_windows_oracle_for_overlapping_patterns() {
        fn word(length: usize, bits: usize) -> Vec<u8> {
            (0..length)
                .map(|i| if bits & (1 << i) == 0 { b'a' } else { b'b' })
                .collect()
        }
        for needle_length in 1..=5 {
            for needle_bits in 0..1 << needle_length {
                let needle = word(needle_length, needle_bits);
                for length in 0..=7 {
                    for bits in 0..1 << length {
                        let bytes = word(length, bits);
                        let expected = bytes.windows(needle.len()).any(|w| w == needle);
                        for split in 0..=bytes.len() {
                            assert_eq!(scans(&needle, &bytes, split), expected);
                        }
                    }
                }
            }
        }
    }
}
